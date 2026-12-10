//! RexProvider against rex-client's fake Rex Server.
use lapis_terminal_rex::{
    ClientInfo, MuxClaimMode, MuxDirection, MuxOwnership, MuxSplitSide, RexProvider,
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
    let rex = FakeRex::new();
    let revision = Arc::new(Mutex::new((3u64, false)));
    let current = revision.clone();
    rex.on_request(move |method, payload| {
        let (revision, two) = *current.lock().unwrap();
        FakeReply::Ok(match method {
            "server.status" => json!({"pid": 1, "instance_id": "i", "host_id": "host:a",
                                      "session_count": 1, "api_revision": 18, "api_min_revision": 7}),
            "session.list" => json!({"sessions": [{"session_id": SESSION, "label": "work"}]}),
            "session.attach" => json!({"client_id": "client:fake", "view": view(revision, two)}),
            "session.view" => view(revision, two),
            "session.new_split" => json!({"anchor_id": payload["anchor_id"], "block_ids": ["block:2"], "revision": revision + 1}),
            "session.own_block" | "session.disown_block" => json!({"blocks": []}),
            "data.connect" => {
                let (text, _) = ticket_for(payload["block_id"].as_str().unwrap_or(""));
                json!({"ticket": text, "expires_in_ms": 60000})
            }
            "com.superlogical.terminal.format" => json!({"content": "SCREEN"}),
            "block.close" => json!({"block_id": payload["block_id"], "revision": revision + 1}),
            "session.new_window" => json!({"window_id": "window:new", "block_ids": ["block:3"], "revision": revision + 1}),
            "session.create" => json!({"session_id": "session:new", "initial_windows": [{"window_id": "window:n", "revision": 1}]}),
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
        Arc::new(rex.transport()),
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
    // An older revision is ignored.
    let cursor = events.cursor;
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
    assert_eq!(sessions[0].window_count, 1);
    let json = serde_json::to_value(&sessions[0]).unwrap();
    assert_eq!(
        json,
        json!({"sessionId": SESSION, "label": "work", "windowCount": 1})
    );
    let created = f.provider.create_session(Some("new")).unwrap();
    assert_eq!(
        (created.session_id.as_str(), created.window_count),
        ("session:new", 1)
    );
    let create = methods(&f.rex)
        .into_iter()
        .find(|(method, _)| method == "session.create")
        .unwrap()
        .1;
    assert_eq!(create["label"], "new");
    assert!(create["initial_windows"][0]["layout"]["block"].is_object());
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
