//! A bounded cursor log of mux view events (TH-REX-012).
use crate::program::MuxPaneProgram;
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::Duration,
};

pub const MAX_EVENTS: usize = 256;

/// Tells the plugin a session's view changed or ended, or, with `pane_id`
/// and `program`, that one terminal's program changed (TH-REX-019). A
/// program event carries the whole new snapshot and needs no view refetch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxEvent {
    pub session_id: String,
    pub revision: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<Box<MuxPaneProgram>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxEvents {
    pub cursor: u64,
    pub events: Vec<MuxEvent>,
    pub truncated: bool,
    /// Whether the provider currently holds a Rex control connection.
    pub available: bool,
}

#[derive(Default)]
struct State {
    base: u64,
    events: VecDeque<MuxEvent>,
    available: bool,
}

#[derive(Default)]
pub(crate) struct EventLog {
    state: Mutex<State>,
    changed: Condvar,
}

impl EventLog {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn publish(&self, event: MuxEvent) {
        let mut state = self.lock();
        state.events.push_back(event);
        if state.events.len() > MAX_EVENTS {
            state.events.pop_front();
            state.base += 1;
        }
        self.changed.notify_all();
    }

    pub fn set_available(&self, available: bool) {
        self.lock().available = available;
        self.changed.notify_all();
    }

    pub fn read(&self, cursor: u64, timeout: Duration) -> MuxEvents {
        let state = self.lock();
        let end = |s: &State| s.base + s.events.len() as u64;
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |s| cursor == end(s))
            .unwrap_or_else(|e| e.into_inner());
        let next = end(&state);
        let cursor = cursor.min(next);
        let start = cursor.max(state.base);
        MuxEvents {
            cursor: next,
            events: state
                .events
                .iter()
                .skip((start - state.base) as usize)
                .cloned()
                .collect(),
            truncated: cursor < state.base,
            available: state.available,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(revision: u64) -> MuxEvent {
        MuxEvent {
            session_id: "session:s".into(),
            revision,
            closed: false,
            pane_id: None,
            program: None,
        }
    }

    #[test]
    fn reads_from_a_cursor_and_reports_truncation() {
        let log = EventLog::default();
        for revision in 0..(MAX_EVENTS as u64 + 2) {
            log.publish(event(revision));
        }
        let read = log.read(0, Duration::ZERO);
        assert!(read.truncated);
        assert_eq!(read.events.len(), MAX_EVENTS);
        assert_eq!(read.events[0].revision, 2);
        let later = log.read(read.cursor, Duration::from_millis(10));
        assert!(later.events.is_empty() && !later.truncated);
        assert_eq!(later.cursor, read.cursor);
    }

    #[test]
    fn closed_is_omitted_unless_set() {
        let json = serde_json::to_value(event(4)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"sessionId": "session:s", "revision": 4})
        );
    }
}
