//! Mirrors sessions from a local Rex Server into the provider-neutral mux
//! model the Lapis terminal plugin renders. Admission belongs to hosts.
//!
//! The API is synchronous, like `PtyService`: calls run on a provider-owned
//! Tokio runtime and the caller's thread waits for the result. Call it from
//! blocking code (for example `spawn_blocking`), not from an async task.
mod events;
mod model;
mod replay;

pub use events::{MuxEvent, MuxEvents};
pub use lapis_terminal_service::Output;
pub use model::{
    MuxClaimMode, MuxDirection, MuxLayer, MuxNode, MuxOwnership, MuxPane, MuxPaneKind, MuxRect,
    MuxSessionSummary, MuxSessionView, MuxSize, MuxSplitSide, MuxWindow, PROVIDER,
};
pub use rex_client::{ClientInfo, RexTransport, UnixTransport};

use events::EventLog;
use model::{PaneContext, map_view};
use replay::Replay;
use rex_client::{
    ControlConnection, ControlEvent, ControlOptions, ErrorCode, ReconnectToken, RexError,
    SessionView, StreamEnd, StreamEvent, TerminalStream,
    apc::RexMessage,
    methods::{
        CreateSession, InitialWindow, LayoutSpec, NewSplit, NewWindow, OwnMode, ResizePane, Side,
        SplitDirection,
    },
    ordered::OrderedWriter,
};
use std::{
    collections::HashMap,
    future::Future,
    io,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc::UnboundedReceiver, watch};
use uuid::Uuid;

const MAX_SESSIONS: usize = 8;
const MAX_WRITE: usize = 64 * 1024;
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const RESUME_WINDOW: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(5);

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn unavailable() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "Rex unavailable")
}
fn not_found() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "Rex pane unavailable")
}

/// Maps a Rex failure without carrying server text, tokens, or tickets.
fn failure(error: RexError) -> io::Error {
    use io::ErrorKind as K;
    let kind = match &error {
        RexError::Server(server) => match server.code {
            ErrorCode::NotFound | ErrorCode::SessionNotFound => K::NotFound,
            ErrorCode::BadRequest | ErrorCode::TooLarge => K::InvalidInput,
            ErrorCode::Conflict | ErrorCode::Refused => K::PermissionDenied,
            ErrorCode::Timeout => K::TimedOut,
            ErrorCode::ClientUnavailable => K::WouldBlock,
            _ => K::Other,
        },
        RexError::Timeout(_) => K::TimedOut,
        RexError::Closed { .. } => K::NotConnected,
        RexError::Io(io) => io.kind(),
        _ => K::Other,
    };
    let message = match &error {
        RexError::Server(server) => format!("Rex request failed: {}", server.code.as_str()),
        _ => "Rex request failed".into(),
    };
    io::Error::new(kind, message)
}

fn gone(error: &RexError) -> bool {
    matches!(error, RexError::Server(server)
        if matches!(server.code, ErrorCode::NotFound | ErrorCode::SessionNotFound))
}

struct Pane {
    session_id: String,
    block_id: String,
    replay: Replay,
    writer: Mutex<Option<OrderedWriter>>,
    stop: watch::Sender<bool>,
}

impl Pane {
    fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

struct Mirror {
    view: SessionView,
    /// Block ID to stream ID for streamed panes.
    streams: HashMap<String, Uuid>,
    sizes: HashMap<String, MuxSize>,
}

#[derive(Default)]
struct State {
    client_id: Option<String>,
    host_id: Option<String>,
    token: Option<ReconnectToken>,
    sessions: HashMap<String, Mirror>,
    panes: HashMap<Uuid, Arc<Pane>>,
}

struct Inner {
    transport: Arc<dyn RexTransport>,
    client: ClientInfo,
    control: Mutex<Option<Arc<ControlConnection>>>,
    state: Mutex<State>,
    events: EventLog,
    closed: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct RexProvider {
    inner: Arc<Inner>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl RexProvider {
    /// Connects to the Rex Server listening on an absolute Unix socket path.
    pub fn connect(socket: &Path) -> io::Result<Self> {
        if !socket.is_absolute() {
            return Err(invalid("Rex socket path must be absolute"));
        }
        Self::with_transport(
            Arc::new(UnixTransport::new(socket)),
            ClientInfo::app("Lapis", env!("CARGO_PKG_VERSION")),
        )
    }

    /// Connects through any transport; tests use `rex-client`'s fake server.
    pub fn with_transport(
        transport: Arc<dyn RexTransport>,
        client: ClientInfo,
    ) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("lapis-rex")
            .enable_all()
            .build()?;
        let inner = Arc::new(Inner {
            transport,
            client,
            control: Mutex::new(None),
            state: Mutex::new(State::default()),
            events: EventLog::default(),
            closed: AtomicBool::new(false),
        });
        let provider = Self {
            inner: inner.clone(),
            runtime: Some(runtime),
        };
        provider.run(async move {
            let (control, events) = inner.open_control(None).await.map_err(failure)?;
            let host_id = control.server_status().await.map_err(failure)?.host_id;
            lock(&inner.state).host_id = host_id;
            inner.install(control);
            tokio::spawn(inner.drive(events));
            Ok(())
        })?;
        Ok(provider)
    }

    fn run<T: Send + 'static>(
        &self,
        future: impl Future<Output = io::Result<T>> + Send + 'static,
    ) -> io::Result<T> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Rex provider is closed",
            ));
        }
        let runtime = self.runtime.as_ref().ok_or_else(unavailable)?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        runtime.spawn(async move {
            let result = tokio::time::timeout(CALL_TIMEOUT, future)
                .await
                .unwrap_or_else(|_| {
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Rex request timed out",
                    ))
                });
            let _ = tx.send(result);
        });
        rx.recv().map_err(|_| unavailable())?
    }

    fn control(&self) -> io::Result<Arc<ControlConnection>> {
        self.inner.control()
    }

    pub fn list_sessions(&self) -> io::Result<Vec<MuxSessionSummary>> {
        let control = self.control()?;
        self.run(async move {
            let sessions = control.session_list().await.map_err(failure)?;
            let mut summaries = Vec::with_capacity(sessions.len());
            for session in sessions {
                let window_count = match control.session_view(&session.session_id).await {
                    Ok(view) => view.value.windows.len(),
                    Err(_) => 0,
                };
                summaries.push(MuxSessionSummary {
                    session_id: session.session_id,
                    label: session.label,
                    window_count,
                });
            }
            Ok(summaries)
        })
    }

    /// Creates a session with one shell window.
    pub fn create_session(&self, label: Option<&str>) -> io::Result<MuxSessionSummary> {
        let control = self.control()?;
        let args = CreateSession {
            label: label.map(str::to_owned),
            initial_windows: vec![InitialWindow {
                window_label: None,
                layout: LayoutSpec::shell(),
            }],
        };
        let label = label.map(str::to_owned);
        self.run(async move {
            let created = control.session_create(&args).await.map_err(failure)?;
            Ok(MuxSessionSummary {
                label: label.unwrap_or_else(|| created.session_id.clone()),
                window_count: created.initial_windows.map_or(1, |windows| windows.len()),
                session_id: created.session_id,
            })
        })
    }

    /// Starts mirroring a session (TH-REX-005). Attaching twice is a no-op.
    pub fn attach(&self, session_id: &str) -> io::Result<MuxSessionView> {
        let inner = self.inner.clone();
        let session_id = session_id.to_owned();
        self.run(async move { inner.attach(&session_id).await })
    }

    /// Stops mirroring a session without closing anything in Rex.
    pub fn detach(&self, session_id: &str) -> io::Result<()> {
        let inner = self.inner.clone();
        let session_id = session_id.to_owned();
        self.run(async move { inner.detach(&session_id).await })
    }

    /// The latest view of a mirrored session.
    pub fn view(&self, session_id: &str) -> io::Result<MuxSessionView> {
        self.inner.mapped(session_id)
    }

    pub fn new_window(&self, session_id: &str, label: Option<&str>) -> io::Result<String> {
        let control = self.mirrored(session_id)?;
        let args = NewWindow {
            session_id: session_id.to_owned(),
            window_label: label.map(str::to_owned),
            layout: LayoutSpec::shell(),
            focus: Some(true),
        };
        self.run(async move {
            Ok(control
                .session_new_window(&args)
                .await
                .map_err(failure)?
                .window_id)
        })
    }

    pub fn close_window(&self, session_id: &str, window_id: &str) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, window_id) = (session_id.to_owned(), window_id.to_owned());
        self.run(async move {
            control
                .session_close_window(&session_id, &window_id)
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    /// Splits a pane with a new shell and returns the new pane's ID.
    pub fn split(
        &self,
        session_id: &str,
        anchor_pane_id: &str,
        direction: MuxDirection,
        side: MuxSplitSide,
        ratio: Option<f64>,
    ) -> io::Result<String> {
        if ratio.is_some_and(|ratio| !(ratio > 0.0 && ratio < 1.0)) {
            return Err(invalid("Split ratio must be between 0 and 1"));
        }
        let control = self.mirrored(session_id)?;
        let args = NewSplit {
            session_id: session_id.to_owned(),
            anchor_id: Some(anchor_pane_id.to_owned()),
            direction: split_direction(direction),
            side: match side {
                MuxSplitSide::Before => Side::Before,
                MuxSplitSide::After => Side::After,
            },
            ratio,
            layout: LayoutSpec::shell(),
            focus: true,
        };
        self.run(async move {
            control
                .session_new_split(&args)
                .await
                .map_err(failure)?
                .block_ids
                .and_then(|ids| ids.into_iter().next())
                .ok_or_else(|| io::Error::other("Rex split returned no pane"))
        })
    }

    pub fn close_pane(&self, session_id: &str, pane_id: &str) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, pane_id) = (session_id.to_owned(), pane_id.to_owned());
        self.run(async move {
            control
                .block_close(&session_id, &pane_id)
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    /// Resizes the innermost split between two panes; Rex resolves it.
    pub fn resize_split(
        &self,
        session_id: &str,
        direction: MuxDirection,
        before_pane_id: &str,
        after_pane_id: &str,
        ratio: f64,
    ) -> io::Result<()> {
        if !(ratio > 0.0 && ratio < 1.0) {
            return Err(invalid("Split ratio must be between 0 and 1"));
        }
        let control = self.mirrored(session_id)?;
        let args = ResizePane {
            session_id: session_id.to_owned(),
            direction: split_direction(direction),
            before_block_id: before_pane_id.to_owned(),
            after_block_id: after_pane_id.to_owned(),
            ratio,
        };
        self.run(async move {
            control.session_resize_pane(&args).await.map_err(failure)?;
            Ok(())
        })
    }

    pub fn focus_pane(&self, session_id: &str, pane_id: &str) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, pane_id) = (session_id.to_owned(), pane_id.to_owned());
        self.run(async move {
            control
                .session_focus_block(&session_id, &pane_id)
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    pub fn zoom_pane(&self, session_id: &str, pane_id: &str, zoomed: bool) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, pane_id) = (session_id.to_owned(), pane_id.to_owned());
        self.run(async move {
            control
                .session_zoom_block(&session_id, &pane_id, Some(zoomed))
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    pub fn claim_pane(
        &self,
        session_id: &str,
        pane_id: &str,
        mode: MuxClaimMode,
    ) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let session_id = session_id.to_owned();
        let blocks = vec![pane_id.to_owned()];
        self.run(async move {
            match mode {
                MuxClaimMode::Take => control
                    .session_own_block(&session_id, &blocks, OwnMode::Take)
                    .await
                    .map(drop),
                MuxClaimMode::Release => control
                    .session_disown_block(&session_id, &blocks)
                    .await
                    .map(drop),
            }
            .map_err(failure)
        })
    }

    /// Queues UTF-8 input for a pane; writes to one pane stay in order.
    pub fn write(&self, stream_id: Uuid, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > MAX_WRITE {
            return Err(invalid("Terminal write is too large"));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid("Rex input must be UTF-8"))?;
        let pane = self.inner.pane(stream_id)?;
        let writer = lock(&pane.writer);
        writer
            .as_ref()
            .ok_or_else(unavailable)?
            .write(text)
            .map_err(failure)
    }

    /// Requests a pane size. Rex applies it only for the block's owner, or
    /// when nobody owns it.
    pub fn resize(&self, stream_id: Uuid, cols: u16, rows: u16) -> io::Result<()> {
        if !(1..=500).contains(&cols) || !(1..=500).contains(&rows) {
            return Err(invalid("Invalid terminal size"));
        }
        let pane = self.inner.pane(stream_id)?;
        let control = self.control()?;
        self.run(async move {
            control
                .terminal_resize(&pane.session_id, &pane.block_id, cols, rows)
                .await
                .map_err(failure)
        })
    }

    pub fn read(&self, stream_id: Uuid, cursor: u64, timeout: Duration) -> io::Result<Output> {
        self.inner.pane(stream_id)?.replay.read(cursor, timeout)
    }

    /// View events after `cursor`, waiting up to `timeout` for one.
    pub fn events(&self, cursor: u64, timeout: Duration) -> MuxEvents {
        self.inner.events.read(cursor, timeout)
    }

    /// Detaches every session and stops all streams. Idempotent.
    pub fn close(&self) -> io::Result<()> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let inner = self.inner.clone();
        let result = self.run(async move {
            let sessions: Vec<String> = lock(&inner.state).sessions.keys().cloned().collect();
            for session_id in sessions {
                let _ = inner.detach(&session_id).await;
            }
            Ok(())
        });
        self.inner.closed.store(true, Ordering::Release);
        *lock(&self.inner.control) = None;
        self.inner.events.set_available(false);
        result
    }

    fn mirrored(&self, session_id: &str) -> io::Result<Arc<ControlConnection>> {
        if !lock(&self.inner.state).sessions.contains_key(session_id) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Rex session is not attached",
            ));
        }
        self.control()
    }
}

impl Drop for RexProvider {
    fn drop(&mut self) {
        let _ = self.close();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn split_direction(direction: MuxDirection) -> SplitDirection {
    match direction {
        MuxDirection::Row => SplitDirection::Horizontal,
        MuxDirection::Column => SplitDirection::Vertical,
    }
}

impl Inner {
    fn control(&self) -> io::Result<Arc<ControlConnection>> {
        lock(&self.control).clone().ok_or_else(unavailable)
    }

    fn pane(&self, stream_id: Uuid) -> io::Result<Arc<Pane>> {
        lock(&self.state)
            .panes
            .get(&stream_id)
            .cloned()
            .ok_or_else(not_found)
    }

    fn mapped(&self, session_id: &str) -> io::Result<MuxSessionView> {
        let state = lock(&self.state);
        let mirror = state.sessions.get(session_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Rex session is not attached")
        })?;
        Ok(map_view(
            &mirror.view,
            &PaneContext {
                client_id: state.client_id.as_deref(),
                host_id: state.host_id.as_deref(),
                streams: &mirror.streams,
                sizes: &mirror.sizes,
            },
        ))
    }

    async fn open_control(
        &self,
        token: Option<ReconnectToken>,
    ) -> Result<(ControlConnection, UnboundedReceiver<ControlEvent>), RexError> {
        let mut options = ControlOptions::new(self.client.clone());
        options.reconnect_token = token;
        ControlConnection::connect(self.transport.as_ref(), options).await
    }

    /// Makes a connection current and rebinds every pane's writer to it.
    fn install(self: &Arc<Self>, control: ControlConnection) -> Arc<ControlConnection> {
        let control = Arc::new(control);
        let mut state = lock(&self.state);
        state.token = control.reconnect_token().cloned();
        if let Some(client_id) = control.info().client_id.clone() {
            state.client_id = Some(client_id);
        }
        for pane in state.panes.values() {
            *lock(&pane.writer) = Some(writer(&control, pane));
        }
        drop(state);
        *lock(&self.control) = Some(control.clone());
        self.events.set_available(true);
        control
    }

    async fn drive(self: Arc<Self>, mut events: UnboundedReceiver<ControlEvent>) {
        loop {
            while let Some(event) = events.recv().await {
                match event {
                    ControlEvent::Event { payload, .. } => {
                        let Some((session_id, event)) = payload.session_event() else {
                            continue;
                        };
                        let session_id = session_id.to_owned();
                        if let Some(revision) = event.view_revision() {
                            let stale = lock(&self.state)
                                .sessions
                                .get(&session_id)
                                .is_some_and(|mirror| mirror.view.is_older_than(revision));
                            if stale {
                                let _ = self.refresh(&session_id, false).await;
                            }
                        } else if matches!(
                            event.kind.as_str(),
                            "session_destroyed" | "session_closed"
                        ) {
                            self.forget(&session_id, true);
                        }
                    }
                    ControlEvent::Closed(_) => break,
                }
            }
            *lock(&self.control) = None;
            self.events.set_available(false);
            match self.reconnect().await {
                Some(next) => events = next,
                None => return,
            }
        }
    }

    /// Reconnects with the reconnect token, then re-attaches and re-reads
    /// every mirrored session (TH-REX-010).
    async fn reconnect(self: &Arc<Self>) -> Option<UnboundedReceiver<ControlEvent>> {
        let dropped = Instant::now();
        let mut delay = Duration::from_millis(100);
        loop {
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            let token = if dropped.elapsed() < RESUME_WINDOW {
                lock(&self.state).token.clone()
            } else {
                None
            };
            match self.open_control(token).await {
                Ok((control, events)) => {
                    let resumed = control.info().resumed;
                    let control = self.install(control);
                    let sessions: Vec<String> =
                        lock(&self.state).sessions.keys().cloned().collect();
                    for session_id in sessions {
                        if !resumed && let Err(error) = control.session_attach(&session_id).await {
                            if gone(&error) {
                                self.forget(&session_id, true);
                            }
                            continue;
                        }
                        let _ = self.refresh(&session_id, true).await;
                    }
                    return Some(events);
                }
                Err(_) => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(MAX_BACKOFF);
                }
            }
        }
    }

    async fn attach(self: &Arc<Self>, session_id: &str) -> io::Result<MuxSessionView> {
        if lock(&self.state).sessions.contains_key(session_id) {
            return self.mapped(session_id);
        }
        if lock(&self.state).sessions.len() >= MAX_SESSIONS {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Rex session limit reached",
            ));
        }
        let control = self.control()?;
        let attached = control
            .session_attach(session_id)
            .await
            .map_err(failure)?
            .value;
        {
            let mut state = lock(&self.state);
            if !attached.client_id.is_empty() {
                state.client_id = Some(attached.client_id);
            }
            state.sessions.insert(
                session_id.to_owned(),
                Mirror {
                    view: attached.view.clone(),
                    streams: HashMap::new(),
                    sizes: HashMap::new(),
                },
            );
        }
        let blocks = self.sync_panes(session_id, &control);
        if !blocks.is_empty() {
            let _ = control
                .session_own_block(session_id, &blocks, OwnMode::Request)
                .await;
        }
        // Events that arrived before the mirror existed were ignored.
        let _ = self.refresh(session_id, false).await;
        self.mapped(session_id)
    }

    async fn detach(self: &Arc<Self>, session_id: &str) -> io::Result<()> {
        let blocks = self.forget(session_id, false);
        let control = self.control()?;
        if !blocks.is_empty() {
            let _ = control.session_disown_block(session_id, &blocks).await;
        }
        control.session_detach(session_id).await.map_err(failure)
    }

    /// Re-reads a view. Without `force` it keeps only a newer revision.
    async fn refresh(self: &Arc<Self>, session_id: &str, force: bool) -> io::Result<()> {
        let control = self.control()?;
        let view = match control.session_view(session_id).await {
            Ok(reply) => reply.value,
            Err(error) => {
                if gone(&error) {
                    self.forget(session_id, true);
                }
                return Err(failure(error));
            }
        };
        let revision = view.revision;
        {
            let mut state = lock(&self.state);
            let Some(mirror) = state.sessions.get_mut(session_id) else {
                return Ok(());
            };
            if !force && !mirror.view.is_older_than(revision) {
                return Ok(());
            }
            mirror.view = view;
        }
        let blocks = self.sync_panes(session_id, &control);
        if !blocks.is_empty() {
            let _ = control
                .session_own_block(session_id, &blocks, OwnMode::Request)
                .await;
        }
        self.publish(session_id, revision, false);
        Ok(())
    }

    fn publish(&self, session_id: &str, revision: u64, closed: bool) {
        self.events.publish(MuxEvent {
            session_id: session_id.to_owned(),
            revision,
            closed,
        });
    }

    /// Opens streams for new local terminal blocks and stops streams whose
    /// block left the view. Returns the newly streamed block IDs.
    fn sync_panes(
        self: &Arc<Self>,
        session_id: &str,
        control: &Arc<ControlConnection>,
    ) -> Vec<String> {
        let mut state = lock(&self.state);
        let State {
            sessions,
            panes,
            host_id,
            client_id,
            ..
        } = &mut *state;
        let Some(mirror) = sessions.get_mut(session_id) else {
            return Vec::new();
        };
        let (no_streams, no_sizes) = (HashMap::new(), HashMap::new());
        let context = PaneContext {
            client_id: client_id.as_deref(),
            host_id: host_id.as_deref(),
            streams: &no_streams,
            sizes: &no_sizes,
        };
        let wanted: Vec<String> = mirror
            .view
            .windows
            .iter()
            .flat_map(|window| window.blocks())
            .filter(|block| block.is_terminal() && !context.is_remote(block))
            .map(|block| block.block_id.clone())
            .collect();
        mirror.streams.retain(|block_id, stream_id| {
            let keep = wanted.contains(block_id);
            if !keep && let Some(pane) = panes.remove(stream_id) {
                pane.stop();
            }
            keep
        });
        mirror.sizes.retain(|block_id, _| wanted.contains(block_id));
        let mut added = Vec::new();
        for block_id in wanted {
            if mirror.streams.contains_key(&block_id) {
                continue;
            }
            let (stop, stopped) = watch::channel(false);
            let pane = Arc::new(Pane {
                session_id: session_id.to_owned(),
                block_id: block_id.clone(),
                replay: Replay::default(),
                writer: Mutex::new(None),
                stop,
            });
            *lock(&pane.writer) = Some(writer(control, &pane));
            let stream_id = Uuid::new_v4();
            tokio::spawn(self.clone().stream(pane.clone(), stopped));
            mirror.streams.insert(block_id.clone(), stream_id);
            panes.insert(stream_id, pane);
            added.push(block_id);
        }
        added
    }

    /// Drops a mirror and its streams. Returns the blocks it streamed.
    fn forget(&self, session_id: &str, closed: bool) -> Vec<String> {
        let mut state = lock(&self.state);
        let Some(mirror) = state.sessions.remove(session_id) else {
            return Vec::new();
        };
        let mut blocks = Vec::new();
        for (block_id, stream_id) in mirror.streams {
            if let Some(pane) = state.panes.remove(&stream_id) {
                pane.stop();
                if closed {
                    pane.replay.finish();
                }
            }
            blocks.push(block_id);
        }
        drop(state);
        if closed {
            self.publish(session_id, mirror.view.revision, true);
        }
        blocks
    }

    fn size_changed(&self, pane: &Pane, size: MuxSize) {
        let revision = {
            let mut state = lock(&self.state);
            let Some(mirror) = state.sessions.get_mut(&pane.session_id) else {
                return;
            };
            if mirror.sizes.insert(pane.block_id.clone(), size) == Some(size) {
                return;
            }
            mirror.view.revision
        };
        self.publish(&pane.session_id, revision, false);
    }

    /// Streams one pane until it is stopped or its block closes
    /// (TH-REX-007, TH-REX-008).
    async fn stream(self: Arc<Self>, pane: Arc<Pane>, mut stop: watch::Receiver<bool>) {
        let mut delay = Duration::from_millis(100);
        'connect: while !*stop.borrow() {
            let opened = async {
                let control = self.control().map_err(|_| None)?;
                let ticket = control
                    .data_connect_terminal(&pane.session_id, &pane.block_id)
                    .await
                    .map_err(Some)?;
                TerminalStream::open(self.transport.clone(), &ticket.ticket)
                    .await
                    .map_err(Some)
            }
            .await;
            let mut stream = match opened {
                Ok(stream) => stream,
                Err(Some(error)) if gone(&error) => break,
                Err(_) => {
                    tokio::select! {
                        _ = stop.changed() => {}
                        _ = tokio::time::sleep(delay) => {}
                    }
                    delay = (delay * 2).min(MAX_BACKOFF);
                    continue;
                }
            };
            delay = Duration::from_millis(100);
            loop {
                let next = tokio::select! {
                    _ = stop.changed() => {
                        stream.close().await;
                        return;
                    }
                    next = stream.next() => next,
                };
                match next {
                    Ok(events) => {
                        for event in events {
                            match event {
                                StreamEvent::SnapshotComplete => self.seed(&pane).await,
                                StreamEvent::Output(bytes) => pane.replay.append(&bytes),
                                StreamEvent::Message(RexMessage::Resize { cols, rows, .. }) => {
                                    self.size_changed(&pane, MuxSize { cols, rows })
                                }
                                StreamEvent::Message(RexMessage::ChildExited { exit_code }) => {
                                    pane.replay.exited(exit_code)
                                }
                                StreamEvent::Message(_) => {}
                            }
                        }
                    }
                    Err(StreamEnd::BlockClosed | StreamEnd::Ended) => break 'connect,
                    Err(end) if end.resumable() => {
                        if !resume(&mut stream, &mut stop).await {
                            continue 'connect;
                        }
                    }
                    Err(_) => continue 'connect,
                }
            }
        }
        if !*stop.borrow() {
            pane.replay.finish();
        }
    }

    /// Replaces the snapshot with a reset and the formatted screen.
    async fn seed(&self, pane: &Pane) {
        let Ok(control) = self.control() else {
            return;
        };
        if let Ok(screen) = control
            .terminal_format_vt(&pane.session_id, &pane.block_id)
            .await
        {
            let mut seed = b"\x1bc".to_vec();
            seed.extend_from_slice(screen.as_bytes());
            pane.replay.append(&seed);
        }
    }
}

/// Retries RESUME until the stream's retention runs out. A rejection means
/// the server no longer has the stream.
async fn resume(stream: &mut TerminalStream, stop: &mut watch::Receiver<bool>) -> bool {
    let deadline = Instant::now() + stream.retention().min(RESUME_WINDOW);
    while Instant::now() < deadline && !*stop.borrow() {
        match stream.resume().await {
            Ok(()) => return true,
            Err(RexError::Rejected(_)) => return false,
            Err(_) => {
                tokio::select! {
                    _ = stop.changed() => return false,
                    _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                }
            }
        }
    }
    false
}

fn writer(control: &Arc<ControlConnection>, pane: &Pane) -> OrderedWriter {
    OrderedWriter::spawn(
        control.clone(),
        pane.session_id.clone(),
        pane.block_id.clone(),
        |_| {},
    )
    .0
}
