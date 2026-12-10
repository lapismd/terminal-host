//! Bounded pane replay with caller-owned cursors (TH-REX-007).
use lapis_terminal_service::Output;
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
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

/// A provider-wide wake-up shared by every pane replay, so one reader can wait
/// on many panes at once (TH-REX-015).
#[derive(Default)]
pub(crate) struct Signal {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl Signal {
    fn lock(&self) -> std::sync::MutexGuard<'_, u64> {
        self.generation.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn current(&self) -> u64 {
        *self.lock()
    }

    pub fn bump(&self) {
        let mut generation = self.lock();
        *generation = generation.wrapping_add(1);
        self.changed.notify_all();
    }

    /// Waits until the generation moves past `seen` or `deadline` passes.
    pub fn wait(&self, seen: u64, deadline: Instant) {
        let timeout = deadline.saturating_duration_since(Instant::now());
        let generation = self.lock();
        let _ = self
            .changed
            .wait_timeout_while(generation, timeout, |generation| *generation == seen)
            .unwrap_or_else(|e| e.into_inner());
    }
}

#[derive(Default)]
pub(crate) struct Replay {
    state: Mutex<State>,
    changed: Condvar,
    signal: Option<Arc<Signal>>,
}

impl Replay {
    pub fn with_signal(signal: Arc<Signal>) -> Self {
        Self {
            signal: Some(signal),
            ..Self::default()
        }
    }

    /// Wakes multi-pane readers without changing this pane.
    pub fn wake(&self) {
        if let Some(signal) = &self.signal {
            signal.bump();
        }
    }

    fn notify(&self) {
        self.changed.notify_all();
        self.wake();
    }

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
        drop(state);
        self.notify();
    }

    pub fn exited(&self, code: i32) {
        self.lock().exit_code = Some(code);
        self.notify();
    }

    /// The block is gone: no more output. A block closed without a reported
    /// exit status completes with status 0.
    pub fn finish(&self) {
        let mut state = self.lock();
        state.exit_code.get_or_insert(0);
        state.done = true;
        drop(state);
        self.notify();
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
    fn appends_wake_a_shared_signal() {
        let signal = Arc::new(Signal::default());
        let replay = Arc::new(Replay::with_signal(signal.clone()));
        let seen = signal.current();
        let writer = replay.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            writer.append(b"x");
        });
        signal.wait(seen, Instant::now() + Duration::from_secs(5));
        assert_ne!(signal.current(), seen);
        assert!(started.elapsed() < Duration::from_secs(4));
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
