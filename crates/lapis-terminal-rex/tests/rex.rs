//! RexProvider against rex-client's fake Rex Server.
use lapis_terminal_rex::{
    ClientInfo, MuxClaimMode, MuxCreateSession, MuxDirection, MuxOwnership, MuxRect, MuxSize,
    MuxSplitSide, RexProvider,
};
use rex_client::{
    snapshot::{TAG_FINISH, encode_snapshot},
    testkit::{FakeReply, FakeRex, FakeStreamEnd, FakeStreamScript},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SESSION: &str = "session:s";

fn ticket_for(block: &str) -> (&'static str, [u8; 16]) {
    match block {
        "block:1" => ("AQEBAQEBAQEBAQEBAQEBAQ", [1; 16]),
        "block:2" => ("AgICAgICAgICAgICAgICAg", [2; 16]),
        _ => ("AwMDAwMDAwMDAwMDAwMDAw", [3; 16]),
    }
}

fn block(id: &str, owner: Option<&str>) -> Value {
    json!({"block_id": id, "label": id, "creator_name": "com.superlogical.terminal",
           "host_id": "host:a", "owner": owner})
}

fn view(revision: u64, two_panes: bool) -> Value {
    let (layout, blocks) = if two_panes {
        (
            json!({"rect": [0, 0, 1, 1], "split": {"split_id": "split:a", "direction": "vertical", "ratio": 0.25,
                "before": {"rect": [0, 0, 1, 0.25], "block_id": "block:1"},
                "after": {"rect": [0, 0.25, 1, 0.75], "block_id": "block:2"}}}),
            json!([
                block("block:1", Some("client:fake")),
                block("block:2", Some("client:other"))
            ]),
        )
    } else {
        (
            json!({"rect": [0, 0, 1, 1], "block_id": "block:1"}),
            json!([block("block:1", Some("client:fake"))]),
        )
    };
    json!({
        "revision": revision, "session_id": SESSION, "label": "work", "active_window_id": "window:w",
        "windows": [{
            "window_id": "window:w", "label": "main", "focused_block_id": "block:1",
            "layers": [
                {"layer_id": "layer:t", "kind": "tiled", "bounds": [0, 0, 1, 1], "layout": layout, "blocks": blocks},
                {"layer_id": "layer:f", "kind": "floating", "bounds": [0.5, 0.5, 0.25, 0.25], "state": "minimized",
                 "layout": {"rect": [0, 0, 1, 1], "block_id": "block:9"},
                 "blocks": [{"block_id": "block:9", "creator_name": "com.example.notes", "host_id": "host:a"}]},
                {"layer_id": "layer:empty", "kind": "tiled", "bounds": [0, 0, 1, 1], "blocks": []}
            ]
        }]
    })
}

struct Fixture {
    rex: FakeRex,
    revision: Arc<Mutex<(u64, bool)>>,
    provider: RexProvider,
}

fn script(output: &[u8], end: FakeStreamEnd, drop_after: Option<usize>) -> FakeStreamScript {
    let mut data = encode_snapshot(&[(1, b"grid"), (TAG_FINISH, b"")]);
    data.extend_from_slice(output);
    FakeStreamScript {
        token: [7; 16],
        nonce: 42,
        retention_ms: 5_000,
        data,
        chunk: 8,
        drop_after,
        end,
    }
}

fn fixture(stream: FakeStreamScript) -> Fixture {
    fixture_with_authority(stream, None)
}

fn fixture_with_authority(stream: FakeStreamScript, authority: Option<&str>) -> Fixture {
    let rex = FakeRex::new();
    let revision = Arc::new(Mutex::new((3u64, false)));
    let current = revision.clone();
    rex.on_request(move |method, payload| {
        let (revision, two) = *current.lock().unwrap();
        FakeReply::Ok(match method {
            "server.status" => json!({"pid": 1, "instance_id": "i", "host_id": "host:a",
                                      "session_count": 1, "api_revision": 18, "api_min_revision": 7}),
            "session.attach_all" => json!({"sessions": [{"session_id": SESSION, "label": "work"}]}),
            "session.attach" => json!({"client_id": "client:fake", "view": view(revision, two)}),
            "session.view" => view(revision, two),
            "session.new_split" => json!({"anchor_id": payload["anchor_id"], "block_ids": ["block:2"], "revision": revision + 1}),
            "session.own_block" | "session.disown_block" => json!({"blocks": []}),
            "data.connect" => {
                let (text, _) = ticket_for(payload["block_id"].as_str().unwrap_or(""));
                json!({"ticket": text, "expires_in_ms": 60000})
            }
            "com.superlogical.terminal.format" => json!({"content": "SCREEN"}),
            "com.superlogical.terminal.size" => json!({"columns": 172, "rows": 23, "owner": "client:app"}),
            "block.close" => json!({"block_id": payload["block_id"], "revision": revision + 1}),
            "session.new_window" => json!({"window_id": "window:new", "block_ids": ["block:3"], "revision": revision + 1}),
            "session.create" => json!({"session_id": "session:new", "initial_windows": [{"window_id": "window:n", "block_ids": ["block:n"], "revision": 1}]}),
            "session.list_clients" => json!({"clients": [{"client_id": "client:app"}, {"client_id": "client:fake"}]}),
            "session.float_block" => json!({"layer_id": "layer:new", "revision": revision + 1}),
            "session.move_block" => json!({"created_split_id": "split:m", "revision": revision + 1}),
            "session.zoom_block" => json!({"block_id": payload["block_id"], "zoomed": payload["zoom"], "revision": revision + 1}),
            "com.superlogical.terminal.write" => json!({"bytes_written": 1}),
            _ => json!({"revision": revision}),
        })
    });
    rex.register_stream([1; 16], stream);
    rex.register_stream(
        [2; 16],
        FakeStreamScript {
            token: [8; 16],
            ..script(b"two", FakeStreamEnd::Hold, None)
        },
    );
    let provider = RexProvider::with_transport(
        Arc::new(rex.transport().with_websocket_authority(authority)),
        ClientInfo::app("lapis-test", "0"),
    )
    .unwrap();
    Fixture {
        rex,
        revision,
        provider,
    }
}

fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_all(provider: &RexProvider, stream: uuid::Uuid, want: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut cursor = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while bytes.len() < want && Instant::now() < deadline {
        let output = provider
            .read(stream, cursor, Duration::from_millis(100))
            .unwrap();
        cursor = output.cursor;
        bytes.extend(output.bytes);
    }
    bytes
}

/// Waits until block:1 has published its seeded grid, so a test's event
/// cursor starts after that event.
fn seeded(provider: &RexProvider) {
    eventually("the seeded grid", || {
        provider.view(SESSION).unwrap().panes["block:1"]
            .size
            .is_some()
    });
    // Size is stored before its event is published. The seeded replay is
    // appended after that publication and the format reply, forming a barrier.
    let stream = provider.view(SESSION).unwrap().panes["block:1"]
        .stream_id
        .unwrap();
    assert!(read_all(provider, stream, b"\x1bcSCREEN".len()).starts_with(b"\x1bcSCREEN"));
}

fn methods(rex: &FakeRex) -> Vec<(String, Value)> {
    rex.requests()
}

#[test]
fn attach_maps_the_view_and_claims_in_request_mode() {
    let f = fixture(script(b"live", FakeStreamEnd::Hold, None));
    let view = f.provider.attach(SESSION).unwrap();
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["provider"], "rex");
    assert_eq!(json["sessionId"], SESSION);
    assert_eq!(json["activeWindowId"], "window:w");
    let window = &json["windows"][0];
    assert_eq!(window["focusedPaneId"], "block:1");
    assert_eq!(
        window["layers"].as_array().unwrap().len(),
        2,
        "empty layers are omitted"
    );
    assert_eq!(window["layers"][0]["bounds"], Value::Null);
    assert_eq!(
        window["layers"][0]["root"],
        json!({"type": "pane", "paneId": "block:1",
        "rect": {"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}})
    );
    assert_eq!(window["layers"][1]["floating"], true);
    assert_eq!(window["layers"][1]["minimized"], true);
    assert_eq!(window["layers"][1]["bounds"]["x"], 0.5);
    let pane = &view.panes["block:1"];
    assert_eq!(pane.ownership, MuxOwnership::Own);
    assert!(pane.stream_id.is_some() && !pane.remote);
    let notes = &json["panes"]["block:9"];
    assert_eq!(notes["kind"], "unsupported");
    assert_eq!(notes["streamId"], Value::Null);
    let claims: Vec<_> = methods(&f.rex)
        .into_iter()
        .filter(|(method, _)| method == "session.own_block")
        .collect();
    assert_eq!(claims[0].1["mode"], "request");
    assert_eq!(claims[0].1["block_ids"], json!(["block:1"]));
    // Attaching again is a no-op.
    f.provider.attach(SESSION).unwrap();
    assert_eq!(
        methods(&f.rex)
            .iter()
            .filter(|(method, _)| method == "session.attach")
            .count(),
        1
    );
}

#[test]
fn pane_output_is_seeded_with_the_formatted_screen() {
    let f = fixture(script(b"live", FakeStreamEnd::Hold, None));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    let bytes = read_all(&f.provider, stream, 12);
    assert_eq!(bytes, b"\x1bcSCREENlive");
    // A second reader keeps its own cursor.
    assert_eq!(read_all(&f.provider, stream, 12), bytes);
    let output = f.provider.read(stream, 12, Duration::ZERO).unwrap();
    assert!(output.running);
}

#[test]
fn a_pane_learns_its_grid_when_its_stream_opens() {
    let f = fixture(script(b"live", FakeStreamEnd::Hold, None));
    // The owner sized the block before this client attached, so no resize
    // message will report it.
    f.provider.attach(SESSION).unwrap();
    eventually("the block's grid", || {
        f.provider.view(SESSION).unwrap().panes["block:1"].size
            == Some(MuxSize {
                cols: 172,
                rows: 23,
            })
    });
    let size = methods(&f.rex)
        .into_iter()
        .find(|(method, _)| method == "com.superlogical.terminal.size")
        .unwrap()
        .1;
    assert_eq!(size["block_id"], "block:1");
}

#[test]
fn a_closed_block_completes_its_pane() {
    let f = fixture(script(
        b"bye",
        FakeStreamEnd::Close(4000, "closed".into()),
        None,
    ));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    eventually("completion", || {
        !f.provider
            .read(stream, 0, Duration::from_millis(50))
            .unwrap()
            .running
    });
}

#[test]
fn a_dropped_stream_resumes_with_the_exact_count() {
    let f = fixture(script(b"0123456789", FakeStreamEnd::Hold, Some(40)));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    eventually("a resume", || !f.rex.resumes().is_empty());
    assert_eq!(f.rex.resumes(), vec![40]);
    let bytes = read_all(&f.provider, stream, 18);
    assert!(bytes.ends_with(b"0123456789"), "{bytes:?}");
}

#[test]
fn writes_stay_in_order_and_must_be_utf8() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    for part in ["a", "b", "c"] {
        f.provider.write(stream, part.as_bytes()).unwrap();
    }
    eventually("writes", || {
        let text: String = methods(&f.rex)
            .iter()
            .filter(|(method, _)| method == "com.superlogical.terminal.write")
            .map(|(_, payload)| payload["args"]["data"].as_str().unwrap().to_owned())
            .collect();
        text == "abc"
    });
    assert!(f.provider.write(stream, &[0xff]).is_err());
    assert!(f.provider.resize(stream, 0, 10).is_err());
    f.provider.resize(stream, 100, 30).unwrap();
}

#[test]
fn a_newer_view_publishes_an_event_and_streams_new_panes() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    f.provider.attach(SESSION).unwrap();
    // Seeding the pane's grid publishes its own event; start after it.
    seeded(&f.provider);
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    *f.revision.lock().unwrap() = (5, true);
    f.rex
        .emit_session_event(SESSION, "session_view_changed", json!({"revision": 5}));
    let events = f.provider.events(cursor, Duration::from_secs(5));
    assert_eq!(events.events[0].revision, 5);
    assert!(events.available);
    let view = f.provider.view(SESSION).unwrap();
    assert_eq!(view.revision, 5);
    assert_eq!(view.panes["block:2"].ownership, MuxOwnership::Other);
    let stream = view.panes["block:2"].stream_id.unwrap();
    assert_eq!(read_all(&f.provider, stream, 11), b"\x1bcSCREENtwo");
    let json = serde_json::to_value(&view).unwrap();
    let root = &json["windows"][0]["layers"][0]["root"];
    assert_eq!(root["type"], "split");
    assert_eq!(root["direction"], "column");
    assert_eq!(root["ratio"], 0.25);
    assert_eq!(root["before"]["paneId"], "block:1");
    // Refresh hydrates a new pane independently from its screen stream.
    // Observe that event too before testing that an old view emits nothing.
    eventually("block:2 program event", || {
        f.provider
            .events(0, Duration::ZERO)
            .events
            .iter()
            .any(|event| event.pane_id.as_deref() == Some("block:2") && event.program.is_some())
    });
    // An older revision is ignored. Start after every event so far, including
    // the grid and program events for block:2.
    let cursor = f.provider.events(events.cursor, Duration::ZERO).cursor;
    f.rex
        .emit_session_event(SESSION, "session_view_changed", json!({"revision": 4}));
    assert!(
        f.provider
            .events(cursor, Duration::from_millis(200))
            .events
            .is_empty()
    );
}

#[test]
fn layout_commands_map_to_rex_methods() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    f.provider.attach(SESSION).unwrap();
    let pane = f
        .provider
        .split(
            SESSION,
            "block:1",
            MuxDirection::Row,
            MuxSplitSide::After,
            Some(0.4),
        )
        .unwrap();
    assert_eq!(pane, "block:2");
    f.provider
        .resize_split(SESSION, MuxDirection::Column, "block:1", "block:2", 0.6)
        .unwrap();
    f.provider.zoom_pane(SESSION, "block:1", true).unwrap();
    f.provider.focus_pane(SESSION, "block:2").unwrap();
    f.provider
        .claim_pane(SESSION, "block:2", MuxClaimMode::Take)
        .unwrap();
    f.provider
        .claim_pane(SESSION, "block:2", MuxClaimMode::Release)
        .unwrap();
    f.provider.close_pane(SESSION, "block:2").unwrap();
    assert_eq!(
        f.provider.new_window(SESSION, Some("logs")).unwrap(),
        "window:new"
    );
    assert!(
        f.provider
            .resize_split(SESSION, MuxDirection::Row, "a", "b", 1.0)
            .is_err()
    );
    assert!(f.provider.focus_pane("session:other", "block:1").is_err());
    let calls = methods(&f.rex);
    let find = |name: &str| {
        calls
            .iter()
            .find(|(method, _)| method == name)
            .unwrap_or_else(|| panic!("{name} not called"))
            .1
            .clone()
    };
    let split = find("session.new_split");
    assert_eq!(split["anchor_id"], "block:1");
    assert_eq!(split["direction"], "horizontal");
    assert_eq!(split["side"], "after");
    let resize = find("session.resize_pane");
    assert_eq!(resize["direction"], "vertical");
    assert_eq!(resize["before_block_id"], "block:1");
    assert_eq!(find("session.zoom_block")["zoom"], true);
    assert_eq!(find("block.close")["block_id"], "block:2");
    f.provider.rename_session(SESSION, "ops").unwrap();
    f.provider
        .rename_window(SESSION, "window:w", "editor")
        .unwrap();
    assert!(f.provider.rename_session("session:other", "x").is_err());
    assert!(
        calls
            .iter()
            .any(|(method, payload)| method == "session.own_block" && payload["mode"] == "take")
    );
    assert!(
        calls
            .iter()
            .any(|(method, _)| method == "session.disown_block")
    );
    let calls = methods(&f.rex);
    let label = calls
        .iter()
        .find(|(method, _)| method == "session.set_label")
        .expect("session.set_label not called");
    assert_eq!(label.1["label"], "ops");
    let window = calls
        .iter()
        .find(|(method, _)| method == "session.set_window_label")
        .expect("session.set_window_label not called");
    assert_eq!(window.1["window_id"], "window:w");
    assert_eq!(window.1["label"], "editor");
}

#[test]
fn detach_releases_blocks_without_closing_them() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    f.provider.detach(SESSION).unwrap();
    let calls = methods(&f.rex);
    assert!(calls.iter().any(|(method, _)| method == "session.detach"));
    assert!(
        calls
            .iter()
            .any(|(method, _)| method == "session.disown_block")
    );
    assert!(
        !calls
            .iter()
            .any(|(method, _)| method == "block.close" || method == "session.close_window")
    );
    assert!(f.provider.read(stream, 0, Duration::ZERO).is_err());
    assert!(f.provider.view(SESSION).is_err());
}

#[test]
fn a_control_drop_reconnects_and_resyncs() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    f.provider.attach(SESSION).unwrap();
    seeded(&f.provider);
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    f.rex.drop_controls();
    eventually("a second hello", || f.rex.hellos().len() >= 2);
    let hello = &f.rex.hellos()[1];
    assert_eq!(hello["reconnect_token"], "fake-reconnect-token");
    let events = f.provider.events(cursor, Duration::from_secs(5));
    assert_eq!(events.events[0].session_id, SESSION);
    assert!(f.provider.view(SESSION).is_ok());
    eventually("availability", || {
        f.provider.events(0, Duration::ZERO).available
    });
}

#[test]
fn a_destroyed_session_publishes_a_closed_event() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    seeded(&f.provider);
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    f.rex
        .emit_session_event(SESSION, "session_destroyed", json!({}));
    let events = f.provider.events(cursor, Duration::from_secs(5));
    assert!(events.events[0].closed);
    assert!(f.provider.view(SESSION).is_err());
    assert!(f.provider.read(stream, 0, Duration::ZERO).is_err());
}

#[test]
fn list_and_create_sessions() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let sessions = f.provider.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    let listed = methods(&f.rex);
    let scope = listed
        .iter()
        .find(|(method, _)| method == "session.attach_all")
        .expect("listing reaches sessions through session.attach_all");
    // Every session's block events, for program status (TH-REX-017).
    assert_eq!(scope.1["event_scope"], "all");
    assert!(
        !listed.iter().any(|(method, _)| method == "session.attach"),
        "listing joins no session"
    );
    assert_eq!(sessions[0].window_count, 1);
    let mut json = serde_json::to_value(&sessions[0]).unwrap();
    // The terminal's program was read for session navigation (TH-REX-020).
    let programs = json.as_object_mut().unwrap().remove("programs").unwrap();
    assert_eq!(programs["block:1"]["processKnown"], true);
    assert_eq!(
        json,
        json!({"sessionId": SESSION, "label": "work", "windowCount": 1, "attachedClients": 2})
    );
    let created = f
        .provider
        .create_session(&MuxCreateSession {
            label: Some("new".into()),
            cwd: Some("/work".into()),
            size: Some(MuxSize {
                cols: 120,
                rows: 40,
            }),
        })
        .unwrap();
    assert_eq!(
        (created.session_id.as_str(), created.window_count),
        ("session:new", 1)
    );
    let calls = methods(&f.rex);
    let find = |name: &str| {
        calls
            .iter()
            .find(|(method, _)| method == name)
            .unwrap_or_else(|| panic!("{name} not called"))
            .1
            .clone()
    };
    let create = find("session.create");
    assert_eq!(create["label"], "new");
    assert_eq!(
        create["initial_windows"][0]["layout"]["block"]["options"],
        json!({"cwd": "/work"})
    );
    // Rex rejects terminal methods on a session the connection has not attached.
    let order: Vec<&str> = calls
        .iter()
        .map(|(method, _)| method.as_str())
        .filter(|method| {
            [
                "session.create",
                "session.attach",
                "com.superlogical.terminal.resize",
                "session.detach",
            ]
            .contains(method)
        })
        .collect();
    assert_eq!(
        order,
        [
            "session.create",
            "session.attach",
            "com.superlogical.terminal.resize",
            "session.detach"
        ]
    );
    assert_eq!(find("session.attach")["session_id"], "session:new");
    assert_eq!(find("session.detach")["session_id"], "session:new");
    let resize = find("com.superlogical.terminal.resize");
    assert_eq!(
        (resize["session_id"].clone(), resize["block_id"].clone()),
        (json!("session:new"), json!("block:n"))
    );
    assert_eq!(resize["args"], json!({"columns": 120, "rows": 40}));

    let before = methods(&f.rex).len();
    let bad = MuxCreateSession {
        size: Some(MuxSize { cols: 0, rows: 40 }),
        ..MuxCreateSession::default()
    };
    assert!(f.provider.create_session(&bad).is_err());
    assert_eq!(methods(&f.rex).len(), before, "a bad size sends nothing");
}

#[test]
fn floating_and_move_commands_map_to_rex_methods() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let view = f.provider.attach(SESSION).unwrap();
    // SnapshotComplete starts asynchronous size/format requests. Wait for the
    // complete seeded screen before asserting that a command sends no RPCs.
    let stream = view.panes["block:1"].stream_id.unwrap();
    assert_eq!(
        read_all(&f.provider, stream, b"\x1bcSCREEN".len()),
        b"\x1bcSCREEN"
    );
    let rect = |x, y, width, height| MuxRect {
        x,
        y,
        width,
        height,
    };
    f.provider
        .float_pane(SESSION, "block:1", true, Some(rect(0.1, 0.2, 0.5, 0.4)))
        .unwrap();
    // Docking an already tiled pane changes nothing.
    let before = methods(&f.rex);
    f.provider
        .float_pane(SESSION, "block:1", false, None)
        .unwrap();
    assert_eq!(methods(&f.rex), before);
    f.provider
        .float_pane(SESSION, "block:9", false, None)
        .unwrap();
    f.provider
        .move_pane(
            SESSION,
            "block:9",
            "block:1",
            MuxDirection::Column,
            MuxSplitSide::Before,
        )
        .unwrap();
    f.provider
        .move_layer(SESSION, "layer:f", rect(0.0, 0.5, 0.5, 0.5))
        .unwrap();
    f.provider
        .minimize_layer(SESSION, "layer:f", false)
        .unwrap();

    let calls = methods(&f.rex);
    let all = |name: &str| -> Vec<Value> {
        calls
            .iter()
            .filter(|(method, _)| method == name)
            .map(|(_, payload)| payload.clone())
            .collect()
    };
    let floats = all("session.float_block");
    assert_eq!(floats.len(), 1);
    assert_eq!(floats[0]["block_id"], "block:1");
    assert_eq!(floats[0]["bounds"], json!([0.1, 0.2, 0.5, 0.4]));
    let moves = all("session.move_block");
    assert_eq!(
        moves,
        vec![
            json!({"session_id": SESSION, "block_id": "block:9", "anchor_block_id": "block:1",
                   "direction": "horizontal", "side": "after"}),
            json!({"session_id": SESSION, "block_id": "block:9", "anchor_block_id": "block:1",
                   "direction": "vertical", "side": "before"}),
        ]
    );
    assert_eq!(
        all("session.resize_layer")[0],
        json!({"session_id": SESSION, "layer_id": "layer:f", "bounds": [0.0, 0.5, 0.5, 0.5]})
    );
    assert_eq!(
        all("session.set_layer_state")[0],
        json!({"session_id": SESSION, "layer_id": "layer:f", "state": "normal"})
    );

    // Default float bounds.
    f.provider
        .float_pane(SESSION, "block:1", true, None)
        .unwrap();
    assert_eq!(
        all_after(&f.rex, "session.float_block").last().unwrap()["bounds"],
        json!([0.15, 0.15, 0.7, 0.7])
    );

    // Rejected before any call.
    let before = methods(&f.rex);
    assert!(
        f.provider
            .move_layer(SESSION, "layer:f", rect(0.6, 0.0, 0.5, 0.5))
            .is_err()
    );
    assert!(
        f.provider
            .float_pane(SESSION, "block:1", true, Some(rect(0.0, 0.0, 0.0, 0.5)))
            .is_err()
    );
    assert!(
        f.provider
            .move_pane(
                SESSION,
                "block:1",
                "block:1",
                MuxDirection::Row,
                MuxSplitSide::After
            )
            .is_err()
    );
    assert!(
        f.provider
            .float_pane(SESSION, "block:missing", false, None)
            .is_err()
    );
    assert!(
        f.provider
            .minimize_layer("session:other", "layer:f", true)
            .is_err()
    );
    assert_eq!(methods(&f.rex), before);
}

fn all_after(rex: &FakeRex, name: &str) -> Vec<Value> {
    methods(rex)
        .into_iter()
        .filter(|(method, _)| method == name)
        .map(|(_, payload)| payload)
        .collect()
}

#[test]
fn close_detaches_everything_and_fences_calls() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    f.provider.attach(SESSION).unwrap();
    f.provider.close().unwrap();
    assert!(
        methods(&f.rex)
            .iter()
            .any(|(method, _)| method == "session.detach")
    );
    assert!(f.provider.attach(SESSION).is_err());
    assert!(!f.provider.events(0, Duration::ZERO).available);
    f.provider.close().unwrap();
}

#[test]
fn one_read_waits_on_many_panes() {
    let f = fixture(script(b"live", FakeStreamEnd::Hold, None));
    *f.revision.lock().unwrap() = (3, true);
    let view = f.provider.attach(SESSION).unwrap();
    let one = view.panes["block:1"].stream_id.unwrap();
    let two = view.panes["block:2"].stream_id.unwrap();
    let mut cursors = vec![(one, 0u64), (two, 0u64)];
    let mut seen: std::collections::HashMap<uuid::Uuid, Vec<u8>> = Default::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    while (seen.get(&one).map_or(0, Vec::len) < 12 || seen.get(&two).map_or(0, Vec::len) < 11)
        && Instant::now() < deadline
    {
        for (stream, output) in f
            .provider
            .read_streams(&cursors, Duration::from_millis(200))
            .unwrap()
        {
            let output = output.expect("both panes stream");
            seen.entry(stream).or_default().extend(&output.bytes);
            for entry in &mut cursors {
                if entry.0 == stream {
                    entry.1 = output.cursor;
                }
            }
        }
    }
    assert_eq!(seen[&one], b"\x1bcSCREENlive");
    assert_eq!(seen[&two], b"\x1bcSCREENtwo");

    // Nothing new: the read waits out its timeout and reports nothing.
    let started = Instant::now();
    assert!(
        f.provider
            .read_streams(&cursors, Duration::from_millis(150))
            .unwrap()
            .is_empty()
    );
    assert!(started.elapsed() >= Duration::from_millis(140));

    // An unknown stream answers at once as gone.
    let unknown = uuid::Uuid::new_v4();
    let read = f
        .provider
        .read_streams(&[(unknown, 0)], Duration::from_secs(5))
        .unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].0, unknown);
    assert!(read[0].1.is_none());

    // Detaching wakes a waiting reader, which learns both panes are gone.
    let waiting = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let started = Instant::now();
            let read = f
                .provider
                .read_streams(&cursors, Duration::from_secs(5))
                .unwrap();
            (read, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(50));
        f.provider.detach(SESSION).unwrap();
        reader.join().unwrap()
    });
    assert!(waiting.1 < Duration::from_secs(4));
    assert!(waiting.0.iter().all(|(_, output)| output.is_none()));
    assert_eq!(waiting.0.len(), 2);

    let many: Vec<_> = (0..65).map(|_| (uuid::Uuid::new_v4(), 0)).collect();
    assert!(f.provider.read_streams(&many, Duration::ZERO).is_err());
}

#[test]
fn transfer_reconciles_both_mirrors_and_reopens_the_pane_stream() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let mut moved = false;
    f.rex.on_request(move |method, args| {
        let session = args["session_id"].as_str().unwrap_or("");
        let mut snapshot = view(if moved { 4 } else { 3 }, false);
        snapshot["session_id"] = json!(session);
        if (session == SESSION) == moved {
            snapshot["windows"] = json!([]);
            snapshot["active_window_id"] = Value::Null;
        }
        FakeReply::Ok(match method {
            "session.attach" => json!({"client_id":"client:fake","view":snapshot}),
            "session.view" => snapshot,
            "session.move_window" => json!({"revision":3}),
            "session.transfer_window" => {
                assert_eq!(args["to_session_id"], "session:dest");
                assert_eq!(args["window_id"], "window:w");
                moved = true;
                json!({"revision":4,"to_revision":4})
            }
            "data.connect" => json!({"ticket":ticket_for("block:1").0,"expires_in_ms":60000}),
            "session.own_block" => json!({"blocks":[]}),
            _ => json!({}),
        })
    });
    let source = f.provider.attach(SESSION).unwrap();
    let old = source.panes["block:1"].stream_id.unwrap();
    f.provider
        .move_window(SESSION, "window:w", SESSION, None)
        .unwrap();
    assert!(
        f.provider
            .move_window(SESSION, "window:w", "session:dest", None)
            .is_err()
    );
    f.provider.attach("session:dest").unwrap();
    f.provider
        .move_window(SESSION, "window:w", "session:dest", None)
        .unwrap();
    assert!(f.provider.view(SESSION).unwrap().windows.is_empty());
    let dest = f.provider.view("session:dest").unwrap();
    assert_eq!(dest.windows[0].window_id, "window:w");
    assert_ne!(dest.panes["block:1"].stream_id.unwrap(), old);
    assert!(f.provider.read(old, 0, Duration::ZERO).is_err());
}

#[test]
fn window_move_capability_follows_the_control_revision() {
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    assert!(f.provider.supports_window_moves());
    f.rex.set_welcome(rex_client::testkit::FakeWelcome {
        api_revision: 18,
        ..Default::default()
    });
    f.rex.drop_controls();
    eventually("revision 18 welcome", || {
        f.rex.hellos().len() >= 2 && !f.provider.supports_window_moves()
    });
}

#[test]
fn admitted_shell_applies_only_to_the_requested_layout() {
    use lapis_terminal_service::{EnvInherit, ShellCommand};
    let f = fixture(script(b"", FakeStreamEnd::Hold, None));
    let mut shell = ShellCommand::login_interactive(std::path::Path::new("/bin/bash"));
    shell.env.push(("COLORTERM".into(), "truecolor".into()));
    let options = MuxCreateSession {
        label: None,
        cwd: Some("/work dir".into()),
        size: None,
    };
    f.provider
        .create_session_with_shell(&options, Some(&shell))
        .unwrap();
    f.provider.attach(SESSION).unwrap();
    f.provider
        .new_window_with_shell(SESSION, None, Some(&shell))
        .unwrap();
    f.provider
        .split_with_shell(
            SESSION,
            "block:1",
            MuxDirection::Row,
            MuxSplitSide::After,
            None,
            Some(&shell),
        )
        .unwrap();
    f.provider.new_window(SESSION, None).unwrap();
    shell.inherit = EnvInherit::Only(vec![]);
    assert!(
        f.provider
            .new_window_with_shell(SESSION, None, Some(&shell))
            .is_err()
    );
    let calls = methods(&f.rex);
    let layouts: Vec<_> = calls
        .iter()
        .filter_map(|(name, args)| match name.as_str() {
            "session.create" => Some(&args["initial_windows"][0]["layout"]["block"]),
            "session.new_window" | "session.new_split" => Some(&args["layout"]["block"]),
            _ => None,
        })
        .collect();
    assert_eq!(layouts.len(), 4);
    let mut expected = json!({"shell":"/bin/bash","args":["-il"],"env":{"COLORTERM":"truecolor"}});
    assert_eq!(layouts[1]["options"], expected);
    assert_eq!(layouts[2]["options"], expected);
    expected["cwd"] = "/work dir".into();
    assert_eq!(layouts[0]["options"], expected);
    assert!(layouts[3].get("options").is_none());
}

#[test]
fn control_and_pane_use_the_same_admitted_authority() {
    let host = "machine.test.ts.net";
    let f = fixture_with_authority(script(b"live", FakeStreamEnd::Hold, None), Some(host));
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:1"].stream_id.unwrap();
    assert_eq!(read_all(&f.provider, stream, 12), b"\x1bcSCREENlive");
    let upgrades = f.rex.upgrades();
    for path in [rex_client::CONTROL_PATH, rex_client::DATA_PATH] {
        assert!(upgrades.contains(&(path.to_owned(), host.to_owned())));
    }
    assert!(upgrades.iter().all(|(_, authority)| authority == host));
}
