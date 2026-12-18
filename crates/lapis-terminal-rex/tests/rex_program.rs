//! Terminal programs and OSC 7501 status (TH-REX-017..TH-REX-020) against
//! rex-client's fake Rex Server.
use lapis_terminal_rex::{
    ClientInfo, MuxBlockedKind, MuxEvent, MuxPaneProgram, MuxProgramState, RexProvider,
};
use rex_client::testkit::{FakeReply, FakeRex, session_event};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SESSION: &str = "session:s";
const OTHER: &str = "session:o";

fn view(session: &str, blocks: &[&str]) -> Value {
    let layout = match blocks {
        [one] => json!({"rect": [0, 0, 1, 1], "block_id": one}),
        [one, two] => json!({"rect": [0, 0, 1, 1], "split": {"split_id": "split:a",
            "direction": "horizontal", "ratio": 0.5,
            "before": {"rect": [0, 0, 0.5, 1], "block_id": one},
            "after": {"rect": [0.5, 0, 0.5, 1], "block_id": two}}}),
        _ => unreachable!(),
    };
    let infos: Vec<Value> = blocks
        .iter()
        .map(|id| json!({"block_id": id, "label": "shell", "creator_name": "com.superlogical.terminal", "host_id": "host:a"}))
        .collect();
    json!({
        "revision": 3, "session_id": session, "label": "work", "active_window_id": "window:w",
        "windows": [{"window_id": "window:w", "label": "main", "focused_block_id": blocks[0],
            "layers": [{"layer_id": "layer:t", "kind": "tiled", "bounds": [0, 0, 1, 1],
                "layout": layout, "blocks": infos}]}]
    })
}

fn process(name: &str, script: Option<&str>) -> Value {
    let mut foreground =
        json!({"pid": 20, "user_id": 501, "name": name, "path": format!("/usr/bin/{name}")});
    if let Some(script) = script {
        foreground["script"] = json!(script);
    }
    json!({"last_exit": null, "child": {"pid": 1, "user_id": 0, "name": "login"},
           "foreground": foreground,
           "ancestors": [{"pid": 10, "user_id": 501, "name": "zsh", "argv0": "-zsh", "cwd": "/private/home/my project/"}], "home": "/h"})
}

fn record(state: &str, kind: Option<&str>, msg: &str) -> Value {
    let mut record = json!({"state": state, "app": "claude-code", "effective_app": "claude-code",
        "msg": msg, "updated_at": "2026-12-12T00:00:00Z", "owner": {"pid": 20, "name": "node"}});
    if let Some(kind) = kind {
        record["kind"] = json!(kind);
    }
    record
}

fn block_event(session: &str, block: &str, name: &str, payload: Value) -> Value {
    session_event(
        session,
        "block_event",
        json!({"block_id": block, "creator_name": "com.superlogical.terminal", "name": name, "payload": payload}),
    )
}

type Handler = Box<dyn FnMut(&str, &Value) -> Option<FakeReply> + Send>;

struct Fixture {
    rex: FakeRex,
    provider: RexProvider,
}

/// `extra` may answer a request first; otherwise `session:s` holds
/// `block:1` running node with a Claude Code script and `block:2` running
/// vim, and `session:o` holds `block:3`.
fn fixture(extra: Option<Handler>) -> Fixture {
    let rex = FakeRex::new();
    let extra = Arc::new(Mutex::new(extra));
    rex.on_request(move |method, payload| {
        if let Some(handler) = extra.lock().unwrap().as_mut()
            && let Some(reply) = handler(method, payload)
        {
            return reply;
        }
        let session = payload["session_id"].as_str().unwrap_or(SESSION);
        let block = payload["block_id"].as_str().unwrap_or("");
        let views = |session: &str| {
            if session == OTHER {
                view(OTHER, &["block:3"])
            } else {
                view(SESSION, &["block:1", "block:2"])
            }
        };
        FakeReply::Ok(match (method, payload["method"].as_str()) {
            ("server.status", _) => json!({"pid": 1, "instance_id": "i", "host_id": "host:a",
                "session_count": 2, "api_revision": 18, "api_min_revision": 7}),
            ("session.attach_all", _) => json!({"sessions": [
                {"session_id": SESSION, "label": "work"}, {"session_id": OTHER, "label": "other"}]}),
            ("session.attach", _) => json!({"client_id": "client:fake", "view": views(session)}),
            ("session.view", _) => views(session),
            ("session.list_clients", _) => json!({"clients": []}),
            ("data.connect", _) => json!({"ticket": "AQEBAQEBAQEBAQEBAQEBAQ", "expires_in_ms": 60000}),
            ("com.superlogical.terminal.format", _) => json!({"content": ""}),
            ("com.superlogical.terminal.size", _) => json!({"columns": 80, "rows": 24}),
            ("block.method", Some("process")) => match block {
                "block:1" => process("node", Some("/opt/lib/node_modules/@anthropic-ai/claude-code/cli.js")),
                "block:2" => process("nvim", None),
                _ => process("zsh", None),
            },
            ("block.method", Some("program_status")) => match block {
                "block:1" => json!({"records": [record("blocked", Some("permission"), "Allow Bash(ls)?")]}),
                _ => json!({"records": []}),
            },
            ("block.method", Some("title")) => json!({"title": format!("title {block}")}),
            _ => json!({"blocks": [], "revision": 3}),
        })
    });
    let provider = RexProvider::with_transport(
        Arc::new(rex.transport()),
        ClientInfo::app("lapis-test", "0"),
    )
    .unwrap();
    Fixture { rex, provider }
}

fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The newest program event for `pane` after `cursor`.
fn program_event(provider: &RexProvider, cursor: u64, pane: &str) -> Option<MuxEvent> {
    provider
        .events(cursor, Duration::ZERO)
        .events
        .into_iter()
        .rev()
        .find(|event| event.pane_id.as_deref() == Some(pane))
}

fn latest(provider: &RexProvider, cursor: u64, pane: &str) -> Option<MuxPaneProgram> {
    program_event(provider, cursor, pane).and_then(|event| event.program.map(|p| *p))
}

fn method_calls(rex: &FakeRex, method: &str) -> usize {
    rex.requests()
        .iter()
        .filter(|(name, payload)| name == "block.method" && payload["method"] == method)
        .count()
}

#[test]
fn attaching_hydrates_each_terminal_independently() {
    let f = fixture(None);
    let view = f.provider.attach(SESSION).unwrap();
    let claude = view.panes["block:1"].program.as_ref().unwrap();
    let foreground = claude.foreground.as_ref().unwrap();
    assert_eq!(foreground.name, "node");
    assert!(
        foreground
            .script
            .as_deref()
            .unwrap()
            .contains("claude-code")
    );
    assert_eq!(claude.ancestors[0].argv0.as_deref(), Some("-zsh"));
    assert_eq!(claude.title.as_deref(), Some("title block:1"));
    assert_eq!(claude.statuses[0].state, MuxProgramState::Blocked);
    assert_eq!(claude.statuses[0].kind, Some(MuxBlockedKind::Permission));
    assert_eq!(
        claude.statuses[0].message.as_deref(),
        Some("Allow Bash(ls)?")
    );
    let vim = view.panes["block:2"].program.as_ref().unwrap();
    assert_eq!(vim.foreground.as_ref().unwrap().name, "nvim");
    assert!(vim.statuses.is_empty());
    // camelCase on the wire, absent fields left out.
    let json = serde_json::to_value(&view.panes["block:1"]).unwrap();
    assert_eq!(
        json["program"]["statuses"][0]["effectiveApp"],
        "claude-code"
    );
    assert_eq!(json["program"]["foreground"]["path"], "/usr/bin/node");
    assert!(json["program"]["foreground"].get("cwd").is_none());
    assert!(json["program"].get("exit").is_none());
    assert_eq!(json["program"]["shellName"], "zsh");
    assert_eq!(json["program"]["directoryName"], "/private/home/my project");
    assert!(json["program"]["ancestors"][0].get("cwd").is_none());
    // Each block is read once on this connection.
    f.provider.view(SESSION).unwrap();
    assert_eq!(method_calls(&f.rex, "process"), 2);
}

#[test]
fn status_events_update_one_terminal_without_a_view_refetch() {
    let f = fixture(None);
    f.provider.attach(SESSION).unwrap();
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    let views = || {
        f.rex
            .requests()
            .iter()
            .filter(|(m, _)| m == "session.view")
            .count()
    };
    let before = views();
    f.rex.emit_event(block_event(SESSION, "block:1", "program_status_changed",
        json!({"id": "", "record": record("blocked", Some("question"), "<b>Pick</b>"), "reason": "report"})));
    eventually("a question", || {
        latest(&f.provider, cursor, "block:1")
            .is_some_and(|p| p.statuses[0].kind == Some(MuxBlockedKind::Question))
    });
    let event = program_event(&f.provider, cursor, "block:1").unwrap();
    assert_eq!((event.session_id.as_str(), event.revision), (SESSION, 3));
    let program = event.program.unwrap();
    assert_eq!(program.statuses[0].message.as_deref(), Some("<b>Pick</b>"));
    assert!(program_event(&f.provider, cursor, "block:2").is_none());
    assert_eq!(views(), before);

    f.rex.emit_event(block_event(
        SESSION,
        "block:1",
        "program_status_removed",
        json!({"ids": [""], "reason": "prompt"}),
    ));
    f.rex.emit_event(block_event(SESSION, "block:1", "process_changed",
        json!({"generation": 2, "foreground": {"pid": 10, "user_id": 501, "name": "zsh"}, "ancestors": []})));
    eventually("the shell back", || {
        latest(&f.provider, cursor, "block:1")
            .is_some_and(|p| p.statuses.is_empty() && p.foreground.as_ref().unwrap().name == "zsh")
    });
    let held = f.provider.view(SESSION).unwrap();
    assert!(
        held.panes["block:1"]
            .program
            .as_ref()
            .unwrap()
            .statuses
            .is_empty()
    );

    f.rex.emit_event(block_event(
        SESSION,
        "block:1",
        "child_exited",
        json!({"exit_code": 2, "error": "exit status 2"}),
    ));
    eventually("an exit", || {
        latest(&f.provider, cursor, "block:1")
            .is_some_and(|p| p.exit.is_some_and(|e| e.exit_code == 2))
    });
}

#[test]
fn a_late_result_does_not_overwrite_a_newer_event() {
    // The status read answers with the old blocked record, but a newer
    // "done" report is delivered first with a seq the reply doesn't cover.
    let f = fixture(Some(Box::new(|method, payload| {
        (method == "block.method" && payload["method"] == "program_status" && payload["block_id"] == "block:1")
            .then(|| FakeReply::WithEvents {
                before: vec![],
                after: vec![block_event(SESSION, "block:1", "program_status_changed",
                    json!({"id": "", "record": record("done", None, "Finished"), "reason": "report"}))],
                reply: Box::new(FakeReply::Ok(json!({"records": [record("working", None, "old")]}))),
            })
    })));
    f.provider.attach(SESSION).unwrap();
    eventually("done wins", || {
        f.provider.view(SESSION).unwrap().panes["block:1"]
            .program
            .as_ref()
            .is_some_and(|p| p.statuses.len() == 1 && p.statuses[0].state == MuxProgramState::Done)
    });
}

#[test]
fn background_sessions_report_without_attaching_or_a_renderer() {
    let f = fixture(None);
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    f.rex.emit_event(block_event(
        OTHER,
        "block:3",
        "program_status_changed",
        json!({"id": "", "record": record("working", None, "Thinking"), "reason": "report"}),
    ));
    eventually("a background report", || {
        latest(&f.provider, cursor, "block:3").is_some()
    });
    let event = program_event(&f.provider, cursor, "block:3").unwrap();
    assert_eq!((event.session_id.as_str(), event.revision), (OTHER, 0));

    let sessions = f.provider.list_sessions().unwrap();
    let other = sessions.iter().find(|s| s.session_id == OTHER).unwrap();
    let program = &other.programs["block:3"];
    assert_eq!(program.foreground.as_ref().unwrap().name, "zsh");
    // Hydration read the server's (empty) records after the event, so the
    // server's answer is the truth.
    assert!(program.statuses.is_empty());
    let work = sessions.iter().find(|s| s.session_id == SESSION).unwrap();
    assert_eq!(
        work.programs["block:1"].statuses[0].state,
        MuxProgramState::Blocked
    );
    assert!(
        !f.rex
            .requests()
            .iter()
            .any(|(m, _)| m == "session.attach" || m == "data.connect"),
        "listing attaches nothing and opens no stream"
    );
}

#[test]
fn an_older_rex_without_program_methods_stays_usable() {
    let f = fixture(Some(Box::new(|method, _| {
        (method == "block.method").then(|| FakeReply::error("method_not_found", 404))
    })));
    let view = f.provider.attach(SESSION).unwrap();
    let program = view.panes["block:1"].program.as_ref().unwrap();
    assert!(program.status_unsupported);
    assert!(!program.process_known);
    assert!(program.foreground.is_none());
    assert!(view.panes["block:2"].stream_id.is_some());
    // Asked once per method on this connection, not once per block.
    f.provider.list_sessions().unwrap();
    assert!(
        method_calls(&f.rex, "program_status") <= 2,
        "{}",
        method_calls(&f.rex, "program_status")
    );
}

#[test]
fn a_reconnect_reads_every_program_again() {
    let f = fixture(None);
    f.provider.attach(SESSION).unwrap();
    assert_eq!(method_calls(&f.rex, "program_status"), 2);
    f.rex.drop_controls();
    eventually("a second hello", || f.rex.hellos().len() >= 2);
    eventually("re-hydration", || {
        method_calls(&f.rex, "program_status") >= 4
    });
    let scopes: Vec<Value> = f
        .rex
        .requests()
        .into_iter()
        .filter(|(m, _)| m == "session.attach_all")
        .map(|(_, payload)| payload["event_scope"].clone())
        .collect();
    assert!(
        scopes.len() >= 2 && scopes.iter().all(|s| s == "all"),
        "{scopes:?}"
    );
    eventually("the program back", || {
        f.provider.view(SESSION).unwrap().panes["block:1"]
            .program
            .as_ref()
            .is_some_and(|p| p.statuses.len() == 1)
    });
}

#[test]
fn shell_names_survive_program_events_and_reconnect() {
    let f = fixture(Some(Box::new(|method, payload| {
        (method == "block.method" && payload["method"] == "process").then(|| {
            FakeReply::Ok(json!({
                "child": {"pid": 1, "name": "/bin/bash", "cwd": "/private/alice/work/Notes",
                    "argv0": "do not display"},
                "home": "/private/alice",
                "foreground": {"pid": 2, "name": "htop", "cwd": "/different/folder"}
            }))
        })
    })));
    let view = f.provider.attach(SESSION).unwrap();
    let check = |program: &MuxPaneProgram| {
        let wire = serde_json::to_value(program).unwrap();
        assert_eq!(wire["shellName"], "bash");
        assert_eq!(wire["directoryName"], "~/work/Notes");
        assert!(!wire.to_string().contains("/private/alice"));
        assert!(!wire.to_string().contains("do not display"));
    };
    check(view.panes["block:1"].program.as_ref().unwrap());
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    f.rex.emit_event(block_event(
        SESSION,
        "block:1",
        "process_changed",
        json!({"generation": 2, "foreground": {"pid": 1, "name": "bash", "cwd": "/new/place"}}),
    ));
    eventually("shell event", || {
        latest(&f.provider, cursor, "block:1")
            .is_some_and(|p| p.foreground.is_some_and(|fg| fg.name == "bash"))
    });
    let event = program_event(&f.provider, cursor, "block:1").unwrap();
    assert_eq!(event.revision, view.revision);
    check(&event.program.unwrap());
    check(&latest(&f.provider, cursor, "block:1").unwrap());
    let sessions = f.provider.list_sessions().unwrap();
    check(
        &sessions
            .iter()
            .find(|s| s.session_id == SESSION)
            .unwrap()
            .programs["block:1"],
    );
    let calls = method_calls(&f.rex, "process");
    f.rex.drop_controls();
    eventually("hydrated after reconnect", || {
        method_calls(&f.rex, "process") > calls
    });
    check(
        f.provider.view(SESSION).unwrap().panes["block:1"]
            .program
            .as_ref()
            .unwrap(),
    );
}

#[test]
fn attach_returns_the_hydrated_program_after_an_early_shell_event() {
    let f = fixture(Some(Box::new(|method, payload| {
        (method == "block.method" && payload["method"] == "process").then(|| {
            FakeReply::Ok(json!({
                "home": "/Users/remote",
                "child": {"pid": 1, "name": "zsh"},
                "foreground": {"pid": 2, "name": "htop"}
            }))
        })
    })));
    let cursor = f.provider.events(0, Duration::ZERO).cursor;
    f.rex.emit_event(block_event(
        SESSION, "block:1", "process_changed",
        json!({"generation": 1, "foreground": {"pid": 1, "name": "zsh", "cwd": "/Users/remote/.codex/work"}}),
    ));
    eventually("early shell event", || {
        latest(&f.provider, cursor, "block:1").is_some()
    });
    let early = latest(&f.provider, cursor, "block:1").unwrap();
    assert_eq!(
        early.directory_name.as_deref(),
        Some("/Users/remote/.codex/work")
    );
    let view = f.provider.attach(SESSION).unwrap();
    let program = view.panes["block:1"].program.as_ref().unwrap();
    assert!(program.version > early.version);
    assert_eq!(program.directory_name.as_deref(), Some("~/.codex/work"));
    assert_eq!(program.foreground.as_ref().unwrap().name, "htop");
    assert_eq!(
        latest(&f.provider, cursor, "block:1").as_ref(),
        Some(program)
    );
    assert_eq!(
        f.provider.attach(SESSION).unwrap().panes["block:1"]
            .program
            .as_ref(),
        Some(program)
    );
}
