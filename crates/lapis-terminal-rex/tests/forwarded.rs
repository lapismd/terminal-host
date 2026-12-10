//! RexProvider against fake Rex Servers reached through a forwarded Unix
//! socket, as `ssh -L local.sock:remote.sock` provides (TH-REX-001,
//! TH-REX-004, TH-REX-016).
use lapis_terminal_rex::RexProvider;
use rex_client::{
    snapshot::{TAG_FINISH, encode_snapshot},
    testkit::{FakeReply, FakeRex, FakeStreamEnd, FakeStreamScript, UnixForward},
};
use serde_json::json;
use std::{
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    time::{Duration, Instant},
};

const SESSION: &str = "session:s";

/// A fake Rex Server whose blocks run on `host`, except `block:far`, which
/// runs on a third machine.
fn fake(host: &'static str) -> FakeRex {
    let rex = FakeRex::new();
    let view = move || {
        json!({
            "revision": 3, "session_id": SESSION, "label": "work", "active_window_id": "window:w",
            "windows": [{"window_id": "window:w", "label": "main", "focused_block_id": "block:1",
                "layers": [{"layer_id": "layer:t", "kind": "tiled", "bounds": [0, 0, 1, 1],
                    "layout": {"rect": [0, 0, 1, 1], "split": {"split_id": "split:a", "direction": "horizontal", "ratio": 0.5,
                        "before": {"rect": [0, 0, 0.5, 1], "block_id": "block:1"},
                        "after": {"rect": [0.5, 0, 0.5, 1], "block_id": "block:far"}}},
                    "blocks": [
                        {"block_id": "block:1", "creator_name": "com.superlogical.terminal", "host_id": host, "owner": "client:fake"},
                        {"block_id": "block:far", "creator_name": "com.superlogical.terminal", "host_id": "host:far"}
                    ]}]}]
        })
    };
    rex.on_request(move |method, payload| {
        FakeReply::Ok(match method {
            "server.status" => json!({"pid": 1, "instance_id": host, "host_id": host,
                                      "session_count": 1, "api_revision": 18, "api_min_revision": 7}),
            "session.attach" => json!({"client_id": "client:fake", "view": view()}),
            "session.view" => view(),
            "session.own_block" | "session.disown_block" => json!({"blocks": []}),
            // Each block gets its own single-use ticket; `block:far` streams
            // through this server like any other terminal block.
            "data.connect" => {
                let ticket = if payload["block_id"] == "block:far" {
                    "AgICAgICAgICAgICAgICAg"
                } else {
                    "AQEBAQEBAQEBAQEBAQEBAQ"
                };
                json!({"ticket": ticket, "expires_in_ms": 60000})
            }
            "com.superlogical.terminal.format" => json!({"content": "SCREEN"}),
            _ => json!({"revision": 3}),
        })
    });
    for (ticket, token, output) in [
        ([1; 16], 7, &b"remote output"[..]),
        ([2; 16], 8, b"far output"),
    ] {
        let mut data = encode_snapshot(&[(1, b"grid"), (TAG_FINISH, b"")]);
        data.extend_from_slice(output);
        rex.register_stream(
            ticket,
            FakeStreamScript {
                token: [token; 16],
                nonce: 42,
                retention_ms: 5_000,
                data,
                chunk: 8,
                drop_after: None,
                end: FakeStreamEnd::Hold,
            },
        );
    }
    rex
}

/// Two fake machines behind one forwarded socket in a private directory.
struct Fixture {
    runtime: tokio::runtime::Runtime,
    dir: PathBuf,
    a: FakeRex,
    forward: Option<UnixForward>,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("th-fwd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let a = fake("host:a");
        let b = fake("host:b");
        runtime.block_on(async {
            a.serve_unix(&dir.join("a.sock")).await.unwrap();
            b.serve_unix(&dir.join("b.sock")).await.unwrap();
        });
        let mut fixture = Self {
            runtime,
            dir,
            a,
            forward: None,
        };
        fixture.forward_to("a.sock");
        fixture
    }

    fn local(&self) -> PathBuf {
        self.dir.join("local.sock")
    }

    /// Starts (or restarts) the forward to one machine's socket.
    fn forward_to(&mut self, target: &str) {
        if let Some(forward) = self.forward.take() {
            forward.close();
        }
        let (local, target) = (self.local(), self.dir.join(target));
        let _guard = self.runtime.enter();
        self.forward = Some(
            self.runtime
                .block_on(UnixForward::start(&local, &target))
                .unwrap(),
        );
    }

    fn drop_forward(&mut self) {
        if let Some(forward) = self.forward.take() {
            forward.close();
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.drop_forward();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_forwarded_rex_streams_its_own_blocks_and_marks_third_hosts_remote() {
    let f = Fixture::new("stream");
    let provider = RexProvider::connect_forwarded(&f.local()).unwrap();
    assert_eq!(provider.host_id().as_deref(), Some("host:a"));
    let view = provider.attach(SESSION).unwrap();
    let local = &view.panes["block:1"];
    assert!(!local.remote);
    let stream = local
        .stream_id
        .expect("a block on the forwarded machine streams");
    let far = &view.panes["block:far"];
    assert!(far.remote, "a block on a third machine is marked remote");
    assert!(
        far.stream_id.is_some(),
        "a remote block streams through the forwarded server"
    );
    eventually("output through the forward", || {
        let output = provider.read(stream, 0, Duration::from_millis(50)).unwrap();
        String::from_utf8_lossy(&output.bytes).contains("remote output")
    });
    provider.close().unwrap();
}

#[test]
fn a_forwarded_socket_reachable_by_others_is_refused() {
    let f = Fixture::new("mode");
    std::fs::set_permissions(f.local(), std::fs::Permissions::from_mode(0o666)).unwrap();
    let error = RexProvider::connect_forwarded(&f.local())
        .err()
        .expect("a shared socket is refused");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
    assert!(f.a.hellos().is_empty(), "nothing reached Rex");
    let relative = RexProvider::connect_forwarded(std::path::Path::new("local.sock"))
        .err()
        .expect("a relative path is refused");
    assert_eq!(relative.kind(), ErrorKind::InvalidInput);
}

#[test]
fn a_restarted_forward_to_the_same_machine_resumes_the_mirror() {
    let mut f = Fixture::new("resume");
    let provider = RexProvider::connect_forwarded(&f.local()).unwrap();
    provider.attach(SESSION).unwrap();
    let cursor = provider.events(0, Duration::ZERO).cursor;
    f.drop_forward();
    eventually("the provider to notice", || {
        !provider.events(0, Duration::ZERO).available
    });
    f.forward_to("a.sock");
    eventually("a second hello", || f.a.hellos().len() >= 2);
    let events = provider.events(cursor, Duration::from_secs(10));
    assert_eq!(events.events[0].session_id, SESSION);
    assert!(!events.events[0].closed);
    assert!(provider.view(SESSION).is_ok());
    assert_eq!(provider.host_id().as_deref(), Some("host:a"));
    provider.close().unwrap();
}

#[test]
fn a_forward_re_pointed_at_another_machine_closes_every_mirror() {
    let mut f = Fixture::new("move");
    let provider = RexProvider::connect_forwarded(&f.local()).unwrap();
    let stream = provider.attach(SESSION).unwrap().panes["block:1"]
        .stream_id
        .unwrap();
    let cursor = provider.events(0, Duration::ZERO).cursor;
    f.forward_to("b.sock");
    let events = provider.events(cursor, Duration::from_secs(10));
    assert_eq!(events.events[0].session_id, SESSION);
    assert!(
        events.events[0].closed,
        "sessions on host:a are not re-attached on host:b"
    );
    assert!(provider.view(SESSION).is_err());
    assert!(provider.read(stream, 0, Duration::ZERO).is_err());
    assert_eq!(provider.host_id().as_deref(), Some("host:b"));
    provider.close().unwrap();
}
