//! Terminal blocks on another host (TH-REX-004). The view mirrors
//! rex-client's `fixtures/remote-block`: the server reports `host:a`, and
//! `block:2` runs as `host:b`. Rex streams such a block through the session's
//! own server, so the provider gives it a stream like a local block.
use lapis_terminal_rex::{ClientInfo, RexProvider};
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
const LOCAL_TICKET: &str = "AQEBAQEBAQEBAQEBAQEBAQ";
const REMOTE_TICKET: &str = "AgICAgICAgICAgICAgICAg";

fn block(id: &str, host: &str) -> Value {
    json!({"block_id": id, "label": id, "creator_name": "com.superlogical.terminal", "host_id": host})
}

fn view(revision: u64, remote: bool) -> Value {
    let (layout, blocks) = if remote {
        (
            json!({"rect": [0, 0, 1, 1], "split": {"split_id": "split:a", "direction": "horizontal", "ratio": 0.5,
                "before": {"rect": [0, 0, 0.5, 1], "block_id": "block:1"},
                "after": {"rect": [0.5, 0, 0.5, 1], "block_id": "block:2"}}}),
            json!([block("block:1", "host:a"), block("block:2", "host:b")]),
        )
    } else {
        (
            json!({"rect": [0, 0, 1, 1], "block_id": "block:1"}),
            json!([block("block:1", "host:a")]),
        )
    };
    json!({
        "revision": revision, "session_id": SESSION, "label": "work", "active_window_id": "window:w",
        "windows": [{
            "window_id": "window:w", "label": "main", "focused_block_id": "block:1",
            "layers": [{"layer_id": "layer:t", "kind": "tiled", "layout": layout, "blocks": blocks}]
        }]
    })
}

fn script(token: u8, output: &[u8], end: FakeStreamEnd) -> FakeStreamScript {
    let mut data = encode_snapshot(&[(1, b"grid"), (TAG_FINISH, b"")]);
    data.extend_from_slice(output);
    FakeStreamScript {
        token: [token; 16],
        nonce: 42,
        retention_ms: 5_000,
        data,
        chunk: 8,
        drop_after: None,
        end,
    }
}

struct Fixture {
    rex: FakeRex,
    /// The view's revision and whether it holds the remote block.
    state: Arc<Mutex<(u64, bool)>>,
    provider: RexProvider,
}

fn fixture(remote: FakeStreamScript) -> Fixture {
    let rex = FakeRex::new();
    let state = Arc::new(Mutex::new((3u64, true)));
    let current = state.clone();
    rex.on_request(move |method, payload| {
        let (revision, remote) = *current.lock().unwrap();
        FakeReply::Ok(match method {
            "server.status" => json!({"pid": 1, "instance_id": "i", "host_id": "host:a",
                                      "session_count": 1, "api_revision": 18, "api_min_revision": 7}),
            "session.attach" => json!({"client_id": "client:fake", "view": view(revision, remote)}),
            "session.view" => view(revision, remote),
            "session.own_block" | "session.disown_block" => json!({"blocks": []}),
            "data.connect" => {
                let ticket = if payload["block_id"] == "block:2" {
                    REMOTE_TICKET
                } else {
                    LOCAL_TICKET
                };
                json!({"ticket": ticket, "expires_in_ms": 60000})
            }
            "com.superlogical.terminal.format" => json!({"content": "SCREEN"}),
            _ => json!({"revision": revision}),
        })
    });
    rex.register_stream([1; 16], script(7, b"local", FakeStreamEnd::Hold));
    rex.register_stream([2; 16], remote);
    let provider = RexProvider::with_transport(
        Arc::new(rex.transport()),
        ClientInfo::app("lapis-test", "0"),
    )
    .unwrap();
    Fixture {
        rex,
        state,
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

fn connects_for(rex: &FakeRex, block: &str) -> usize {
    rex.requests()
        .iter()
        .filter(|(method, payload)| method == "data.connect" && payload["block_id"] == block)
        .count()
}

fn change_view(f: &Fixture, revision: u64, remote: bool) {
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    *f.state.lock().unwrap() = (revision, remote);
    f.rex.emit_session_event(
        SESSION,
        "session_view_changed",
        json!({ "revision": revision }),
    );
    let events = f.provider.events(cursor, Duration::from_secs(5));
    assert!(events.events.iter().any(|event| event.revision == revision));
}

#[test]
fn a_remote_terminal_block_streams_and_accepts_input() {
    let f = fixture(script(8, b"remote$ ", FakeStreamEnd::Hold));
    let view = f.provider.attach(SESSION).unwrap();
    let local = &view.panes["block:1"];
    let remote = &view.panes["block:2"];
    assert!(!local.remote && local.stream_id.is_some());
    assert!(remote.remote, "a block on another host stays marked remote");
    let stream = remote.stream_id.expect("a remote terminal gets a stream");
    assert_eq!(
        serde_json::to_value(&view).unwrap()["panes"]["block:2"]["kind"],
        "terminal"
    );
    assert_eq!(read_all(&f.provider, stream, 16), b"\x1bcSCREENremote$ ");
    f.provider.write(stream, b"ls\r").unwrap();
    eventually("the write", || {
        f.rex.requests().iter().any(|(method, payload)| {
            method == "com.superlogical.terminal.write" && payload["block_id"] == "block:2"
        })
    });
    let claimed = f
        .rex
        .requests()
        .into_iter()
        .find(|(method, _)| method == "session.own_block")
        .unwrap()
        .1;
    assert_eq!(claimed["block_ids"], json!(["block:1", "block:2"]));
}

#[test]
fn a_block_without_a_data_source_falls_back_to_no_stream() {
    let f = fixture(script(
        8,
        b"",
        FakeStreamEnd::Close(1008, "data provider unavailable".into()),
    ));
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    let view = f.provider.attach(SESSION).unwrap();
    let stream = view.panes["block:2"].stream_id.unwrap();
    eventually("the pane to lose its stream", || {
        f.provider.view(SESSION).unwrap().panes["block:2"]
            .stream_id
            .is_none()
    });
    let pane = &f.provider.view(SESSION).unwrap().panes["block:2"];
    assert!(pane.remote);
    assert!(pane.size.is_none());
    assert!(
        f.provider
            .events(cursor, Duration::from_secs(1))
            .events
            .iter()
            .any(|event| event.session_id == SESSION && !event.closed),
        "the change is published"
    );
    assert!(f.provider.read(stream, 0, Duration::ZERO).is_err());
    assert!(f.provider.write(stream, b"x").is_err());
    // A newer view does not retry it, and the local pane keeps streaming.
    change_view(&f, 4, true);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(connects_for(&f.rex, "block:2"), 1);
    let view = f.provider.view(SESSION).unwrap();
    assert!(view.panes["block:2"].stream_id.is_none());
    assert!(view.panes["block:1"].stream_id.is_some());
    // Once the block leaves and comes back, the provider tries again.
    change_view(&f, 5, false);
    f.rex
        .register_stream([2; 16], script(9, b"back", FakeStreamEnd::Hold));
    change_view(&f, 6, true);
    let stream = f.provider.view(SESSION).unwrap().panes["block:2"]
        .stream_id
        .expect("a returning block streams again");
    assert_eq!(read_all(&f.provider, stream, 12), b"\x1bcSCREENback");
    assert_eq!(connects_for(&f.rex, "block:2"), 2);
}
