//! Detect both sides of the attach/refresh deadlock without depending on
//! thread scheduling or waiting for a deadlocked runtime to time out.
use super::*;
use rex_client::testkit::{FakeReply, FakeRex};
use serde_json::json;
use std::cell::RefCell;

#[derive(Default)]
struct Probe {
    inner: Option<Arc<Inner>>,
    nested: Vec<&'static str>,
}

thread_local! {
    static PROBE: RefCell<Probe> = RefCell::default();
}

pub(super) fn probe<T>(mutex: &Mutex<T>) {
    PROBE.with_borrow_mut(|probe| {
        let Some(inner) = &probe.inner else { return };
        let address = std::ptr::from_ref(mutex).cast::<()>();
        if address == std::ptr::from_ref(&inner.state).cast() && inner.programs.try_lock().is_err()
        {
            probe.nested.push("programs -> state");
        }
        if address == std::ptr::from_ref(&inner.programs).cast() && inner.state.try_lock().is_err()
        {
            probe.nested.push("state -> programs");
        }
    });
}

#[test]
fn attach_and_refresh_never_nest_mirror_and_program_locks() {
    // No streams or background events. The probed thread is the sole mirror
    // and program reader, so try_lock only fails on a nested acquisition.
    let rex = FakeRex::new();
    rex.on_request(|method, _| {
        let view = |revision: u64| json!({"revision": revision, "session_id": "session:s", "windows": []});
        FakeReply::Ok(match method {
            "server.status" => json!({"pid":1,"instance_id":"i","session_count":1,"api_revision":18,"api_min_revision":7}),
            "session.attach_all" => json!({"sessions":[]}),
            "session.attach" => json!({"client_id":"client:test","view":view(1)}),
            "session.view" => view(2),
            "session.detach" => json!({}),
            _ => panic!("unexpected method {method}"),
        })
    });
    let provider =
        RexProvider::with_transport(Arc::new(rex.transport()), ClientInfo::app("test", "0"))
            .unwrap();
    let inner = &provider.inner;
    PROBE.with_borrow_mut(|probe| probe.inner = Some(inner.clone()));
    let runtime = provider.runtime.as_ref().unwrap();
    assert_eq!(
        runtime
            .block_on(inner.attach("session:s"))
            .unwrap()
            .revision,
        2
    );
    assert_eq!(
        runtime
            .block_on(inner.attach("session:s"))
            .unwrap()
            .revision,
        2
    );
    assert_eq!(provider.view("session:s").unwrap().revision, 2);
    let probe = PROBE.take();
    assert_eq!(probe.nested, Vec::<&str>::new());
}
