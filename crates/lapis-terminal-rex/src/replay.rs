//! Bounded pane replay with caller-owned cursors (TH-REX-007).
use lapis_terminal_service::Output;
use std::{
    collections::VecDeque,
    io,
    sync::{Condvar, Mutex},
    time::Duration,
};

pub const MAX_OUTPUT: usize = 256 * 1024;
pub const MAX_READ: usize = 32 * 1024;

#[derive(Default)]
struct State {
    base: u64,
    next: u64,
    bytes: VecDeque<u8>,
    exit_code: Option<i32>,
    done: bool,
}

#[derive(Default)]
pub(crate) struct Replay {
    state: Mutex<State>,
    changed: Condvar,
}

impl Replay {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn append(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut state = self.lock();
        state.bytes.extend(bytes);
        state.next += bytes.len() as u64;
        let excess = state.bytes.len().saturating_sub(MAX_OUTPUT);
        state.bytes.drain(..excess);
        state.base += excess as u64;
        self.changed.notify_all();
    }

    pub fn exited(&self, code: i32) {
        self.lock().exit_code = Some(code);
        self.changed.notify_all();
    }

    /// The block is gone: no more output. A block closed without a reported
    /// exit status completes with status 0.
    pub fn finish(&self) {
        let mut state = self.lock();
        state.exit_code.get_or_insert(0);
        state.done = true;
        self.changed.notify_all();
    }

    pub fn read(&self, cursor: u64, timeout: Duration) -> io::Result<Output> {
        let state = self.lock();
        if cursor > state.next {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid terminal cursor",
            ));
        }
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |s| s.next == cursor && !s.done)
            .unwrap_or_else(|e| e.into_inner());
        let start = cursor.max(state.base);
        let bytes: Vec<u8> = state
            .bytes
            .iter()
            .skip((start - state.base) as usize)
            .take(MAX_READ)
            .copied()
            .collect();
        Ok(Output {
            cursor: start + bytes.len() as u64,
            bytes,
            truncated: cursor < state.base,
            running: !state.done,
            exit_code: state.exit_code,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_bounded_window_and_reports_truncation() {
        let replay = Replay::default();
        replay.append(&vec![b'a'; MAX_OUTPUT]);
        replay.append(b"tail");
        let first = replay.read(0, Duration::ZERO).unwrap();
        assert!(first.truncated);
        assert_eq!(first.bytes.len(), MAX_READ);
        assert_eq!(first.cursor, 4 + MAX_READ as u64);
        assert!(replay.read(u64::MAX, Duration::ZERO).is_err());
    }

    #[test]
    fn completion_needs_finish() {
        let replay = Replay::default();
        replay.append(b"x");
        replay.exited(3);
        let output = replay.read(1, Duration::ZERO).unwrap();
        assert!(output.running);
        assert_eq!(output.exit_code, Some(3));
        replay.finish();
        let output = replay.read(1, Duration::from_secs(5)).unwrap();
        assert!(!output.running);
        assert_eq!(output.exit_code, Some(3));
    }
}
