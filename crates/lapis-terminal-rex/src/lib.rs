//! Mirrors sessions from a Rex Server into the provider-neutral mux model the
//! Lapis terminal plugin renders. The server is local, or on another machine
//! behind the local end of an SSH forward. A host can also inject an authenticated
//! tailnet transport. Admission belongs to hosts.
//!
//! The API is synchronous, like `PtyService`: calls run on a provider-owned
//! Tokio runtime and the caller's thread waits for the result. Call it from
//! blocking code (for example `spawn_blocking`), not from an async task.
mod events;
#[cfg(test)]
mod lock_tests;
mod model;
mod program;
mod replay;

pub use events::{MuxEvent, MuxEvents};
pub use lapis_terminal_service::Output;
pub use model::{
    MuxClaimMode, MuxCreateSession, MuxDirection, MuxLayer, MuxNode, MuxOwnership, MuxPane,
    MuxPaneKind, MuxRect, MuxSessionSummary, MuxSessionView, MuxSize, MuxSplitSide, MuxWindow,
    PROVIDER,
};
pub use program::{
    MuxBlockedKind, MuxExit, MuxPaneProgram, MuxProcess, MuxProcessOwner, MuxProgramState,
    MuxStatusRecord,
};
pub use rex_client::{ClientInfo, RexTransport, SocketPolicy, UnixTransport};

use events::EventLog;
use lapis_terminal_service::{EnvInherit, ShellCommand};
use model::{PaneContext, map_view};
use program::{Hydration, Programs};
use replay::{Replay, Signal};
use rex_client::{
    ControlConnection, ControlEvent, ControlOptions, ErrorCode, ReconnectToken, RexError,
    SessionView, StreamEnd, StreamEvent, TerminalStream,
    apc::RexMessage,
    methods::{
        CreateSession, EventScope, InitialWindow, LayerState, LayoutSpec, MoveBlock, NewSplit,
        NewWindow, OwnMode, ResizePane, Side, SplitDirection,
    },
    ordered::OrderedWriter,
    view::{LayerKind, Rect},
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io,
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Semaphore, mpsc::UnboundedReceiver, watch};
use uuid::Uuid;

const MAX_SESSIONS: usize = 8;
const MAX_WRITE: usize = 64 * 1024;
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const RESUME_WINDOW: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(5);
/// Terminals whose program is read at once while hydrating (TH-REX-018).
const HYDRATE_CONCURRENCY: usize = 4;
/// Where a floated pane goes when the host gives no bounds (TH-REX-013).
const DEFAULT_FLOAT: MuxRect = MuxRect {
    x: 0.15,
    y: 0.15,
    width: 0.7,
    height: 0.7,
};

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
/// Only the overrides explicitly supplied by the host cross the Rex boundary.
/// A caller requesting an empty or filtered environment must use a local PTY.
fn shell_layout(cwd: Option<&str>, shell: Option<&ShellCommand>) -> io::Result<LayoutSpec> {
    let Some(shell) = shell else {
        return Ok(cwd.map_or_else(LayoutSpec::shell, LayoutSpec::shell_in));
    };
    if !shell.program.is_absolute() || shell.inherit != EnvInherit::All {
        return Err(invalid("Unsupported Rex shell policy"));
    }
    fn text(value: &std::ffi::OsStr) -> io::Result<&str> {
        value
            .to_str()
            .ok_or_else(|| invalid("Rex shell settings must be UTF-8"))
    }
    let args = shell
        .args
        .iter()
        .map(|arg| text(arg))
        .collect::<io::Result<Vec<_>>>()?;
    let env = shell
        .env
        .iter()
        .map(|(name, value)| Ok((text(name)?, text(value)?)))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(LayoutSpec::shell_with(
        cwd,
        text(shell.program.as_os_str())?,
        &args,
        &env,
    ))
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

/// Streams one multi-pane read may name (TH-REX-015).
pub const MAX_STREAM_READS: usize = 64;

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
        // A reader waiting on this pane learns it is gone.
        self.replay.wake();
    }
}

struct Mirror {
    view: SessionView,
    /// Block ID to stream ID for streamed panes.
    streams: HashMap<String, Uuid>,
    sizes: HashMap<String, MuxSize>,
    /// Terminal blocks whose data stream Rex reported unavailable (close
    /// 1008). They keep no stream until they leave the view (TH-REX-004).
    unavailable: HashSet<String>,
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
    /// Wakes multi-pane output readers (TH-REX-015).
    output: Arc<Signal>,
    closed: AtomicBool,
    /// What runs in each terminal (TH-REX-017). Never hold this lock and
    /// `state` together. Attach and refresh can run on different workers.
    programs: Mutex<Programs>,
    /// Which program methods this server has; reset on reconnect.
    supports: Mutex<Supports>,
    hydrating: Arc<Semaphore>,
}

/// Program methods the connected server answered without
/// `MethodNotFound`. An older Rex is asked once per connection.
#[derive(Clone, Copy)]
struct Supports {
    process: bool,
    status: bool,
    title: bool,
}

impl Default for Supports {
    fn default() -> Self {
        Self {
            process: true,
            status: true,
            title: true,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    #[cfg(test)]
    lock_tests::probe(mutex);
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

    /// Connects to a Rex Server on another machine through the local end of
    /// an SSH forward (`ssh -L socket:remote.sock`). The socket and its
    /// directory must be private to this process's effective user; that is
    /// checked before every connect, reconnects included (TH-REX-001).
    pub fn connect_forwarded(socket: &Path) -> io::Result<Self> {
        if !socket.is_absolute() {
            return Err(invalid("Rex socket path must be absolute"));
        }
        // SAFETY: geteuid has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        Self::with_transport(
            Arc::new(UnixTransport::new(socket).with_policy(SocketPolicy::OwnedBy(uid))),
            ClientInfo::app("Lapis", env!("CARGO_PKG_VERSION")),
        )
    }

    /// The `host_id` the connected Rex Server reported, if any. Blocks on
    /// another host are remote relative to it (TH-REX-004).
    pub fn host_id(&self) -> Option<String> {
        lock(&self.inner.state).host_id.clone()
    }

    /// Whether the connected Rex supports both window reordering and transfer.
    pub fn supports_window_moves(&self) -> bool {
        lock(&self.inner.control).as_ref().is_some_and(|control| {
            control.info().api_revision >= rex_client::WINDOW_TRANSFER_REVISION
        })
    }

    /// Use the same admitted transport for control, pane streams and reconnects.
    /// The caller authenticates remote peers and supplies the TLS hostname
    /// through the transport. Tests use the Rex Client in-memory server.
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
            output: Arc::new(Signal::default()),
            closed: AtomicBool::new(false),
            programs: Mutex::new(Programs::default()),
            supports: Mutex::new(Supports::default()),
            hydrating: Arc::new(Semaphore::new(HYDRATE_CONCURRENCY)),
        });
        let provider = Self {
            inner: inner.clone(),
            runtime: Some(runtime),
        };
        provider.run(async move {
            let (control, events) = inner.open_control(None).await.map_err(failure)?;
            let host_id = control.server_status().await.map_err(failure)?.host_id;
            lock(&inner.state).host_id = host_id;
            let control = inner.install(control);
            follow_all(&control).await;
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
        let inner = self.inner.clone();
        self.run(async move {
            // Rex rejects session.view and session.list_clients on sessions this
            // connection has not attached; attach_all reaches every session
            // without joining it, so other clients see no new client.
            let sessions = control
                .session_attach_all_scoped(EventScope::All)
                .await
                .map_err(failure)?;
            let mut summaries = Vec::with_capacity(sessions.len());
            for session in sessions {
                let (window_count, terminals) =
                    match control.session_view(&session.session_id).await {
                        Ok(view) => (view.value.windows.len(), terminal_blocks(&view.value)),
                        Err(_) => (0, Vec::new()),
                    };
                // Status for session navigation without attaching
                // (TH-REX-020); each block is read once, then events keep it.
                inner.hydrate(&session.session_id, terminals.clone()).await;
                let programs = {
                    let programs = lock(&inner.programs);
                    terminals
                        .iter()
                        .filter_map(|block_id| Some((block_id.clone(), programs.get(block_id)?)))
                        .collect()
                };
                let attached_clients = control
                    .session_list_clients(&session.session_id)
                    .await
                    .ok()
                    .map(|clients| clients.len());
                summaries.push(MuxSessionSummary {
                    session_id: session.session_id,
                    label: session.label,
                    window_count,
                    attached_clients,
                    programs,
                });
            }
            Ok(summaries)
        })
    }

    /// Creates a session with one shell window (TH-REX-014).
    pub fn create_session(&self, options: &MuxCreateSession) -> io::Result<MuxSessionSummary> {
        self.create_session_with_shell(options, None)
    }

    /// Use a shell admitted by the local host for this session's first window.
    pub fn create_session_with_shell(
        &self,
        options: &MuxCreateSession,
        shell: Option<&ShellCommand>,
    ) -> io::Result<MuxSessionSummary> {
        if let Some(size) = options.size {
            check_size(size.cols, size.rows)?;
        }
        let control = self.control()?;
        let layout = shell_layout(options.cwd.as_deref(), shell)?;
        let args = CreateSession {
            label: options.label.clone(),
            initial_windows: vec![InitialWindow {
                window_label: None,
                layout,
            }],
        };
        let label = options.label.clone();
        let size = options.size;
        self.run(async move {
            let created = control.session_create(&args).await.map_err(failure)?;
            let windows = created.initial_windows.unwrap_or_default();
            if let Some(size) = size {
                // Terminal methods need a connection attached to the session;
                // the new session is not attached, so attach only to size it.
                control
                    .session_attach(&created.session_id)
                    .await
                    .map_err(failure)?;
                let mut resized = Ok(());
                let blocks = windows
                    .iter()
                    .flat_map(|window| window.block_ids.iter().flatten());
                for block_id in blocks {
                    resized = control
                        .terminal_resize(&created.session_id, block_id, size.cols, size.rows)
                        .await
                        .map_err(failure);
                    if resized.is_err() {
                        break;
                    }
                }
                let detached = control
                    .session_detach(&created.session_id)
                    .await
                    .map_err(failure);
                resized.and(detached)?;
            }
            Ok(MuxSessionSummary {
                label: label.unwrap_or_else(|| created.session_id.clone()),
                window_count: windows.len().max(1),
                attached_clients: Some(0),
                programs: Default::default(),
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
        self.new_window_with_shell(session_id, label, None)
    }

    /// Use a shell admitted by the local host for this window.
    pub fn new_window_with_shell(
        &self,
        session_id: &str,
        label: Option<&str>,
        shell: Option<&ShellCommand>,
    ) -> io::Result<String> {
        let control = self.mirrored(session_id)?;
        let args = NewWindow {
            session_id: session_id.to_owned(),
            window_label: label.map(str::to_owned),
            layout: shell_layout(None, shell)?,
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

    /// Renames a mirrored session. An empty label restores Rex's default.
    pub fn rename_session(&self, session_id: &str, label: &str) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, label) = (session_id.to_owned(), label.to_owned());
        self.run(async move {
            control
                .session_set_label(&session_id, &label)
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    /// Renames a window of a mirrored session. An empty label restores Rex's
    /// default.
    pub fn rename_window(&self, session_id: &str, window_id: &str, label: &str) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, window_id, label) = (
            session_id.to_owned(),
            window_id.to_owned(),
            label.to_owned(),
        );
        self.run(async move {
            control
                .session_set_window_label(&session_id, &window_id, &label)
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    /// Move a window before an anchor or to the end. Both sessions must be mirrored.
    pub fn move_window(
        &self,
        session_id: &str,
        window_id: &str,
        destination: &str,
        before: Option<&str>,
    ) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        self.mirrored(destination)?;
        let inner = self.inner.clone();
        let source = session_id.to_owned();
        let destination = destination.to_owned();
        let window = window_id.to_owned();
        let before = before.map(str::to_owned);
        self.run(async move {
            if source == destination {
                control
                    .session_move_window(&source, &window, before.as_deref())
                    .await
                    .map_err(failure)?;
                inner.refresh(&source, false).await
            } else {
                control
                    .session_transfer_window(
                        &source,
                        &window,
                        &destination,
                        before.as_deref(),
                        true,
                    )
                    .await
                    .map_err(failure)?;
                // Both mirrors must refresh even if a client detached one meanwhile.
                let source_refresh = inner.refresh(&source, false).await;
                let destination_refresh = inner.refresh(&destination, false).await;
                source_refresh.and(destination_refresh)
            }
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
        self.split_with_shell(session_id, anchor_pane_id, direction, side, ratio, None)
    }

    /// Use a shell admitted by the local host for this split.
    pub fn split_with_shell(
        &self,
        session_id: &str,
        anchor_pane_id: &str,
        direction: MuxDirection,
        side: MuxSplitSide,
        ratio: Option<f64>,
        shell: Option<&ShellCommand>,
    ) -> io::Result<String> {
        if ratio.is_some_and(|ratio| !(ratio > 0.0 && ratio < 1.0)) {
            return Err(invalid("Split ratio must be between 0 and 1"));
        }
        let control = self.mirrored(session_id)?;
        let args = NewSplit {
            session_id: session_id.to_owned(),
            anchor_id: Some(anchor_pane_id.to_owned()),
            direction: split_direction(direction),
            side: split_side(side),
            ratio,
            layout: shell_layout(None, shell)?,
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

    /// Moves a tiled pane into a new floating layer, or docks a floating
    /// pane back into the tiled layout (TH-REX-013).
    pub fn float_pane(
        &self,
        session_id: &str,
        pane_id: &str,
        floating: bool,
        bounds: Option<MuxRect>,
    ) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let session = session_id.to_owned();
        let pane = pane_id.to_owned();
        if floating {
            let rect = window_rect(bounds.unwrap_or(DEFAULT_FLOAT))?;
            return self.run(async move {
                control
                    .session_float_block(&session, &pane, rect)
                    .await
                    .map_err(failure)?;
                Ok(())
            });
        }
        let Some(anchor) = self.inner.dock_anchor(session_id, pane_id)? else {
            return Ok(());
        };
        let args = MoveBlock {
            session_id: session,
            block_id: pane,
            anchor_block_id: anchor,
            direction: Some(SplitDirection::Horizontal),
            side: Some(Side::After),
            ratio: None,
        };
        self.run(async move {
            control.session_move_block(&args).await.map_err(failure)?;
            Ok(())
        })
    }

    /// Moves a pane beside another, splitting the target (TH-REX-013).
    pub fn move_pane(
        &self,
        session_id: &str,
        pane_id: &str,
        target_pane_id: &str,
        direction: MuxDirection,
        side: MuxSplitSide,
    ) -> io::Result<()> {
        if pane_id == target_pane_id {
            return Err(invalid("A pane cannot move beside itself"));
        }
        let control = self.mirrored(session_id)?;
        let args = MoveBlock {
            session_id: session_id.to_owned(),
            block_id: pane_id.to_owned(),
            anchor_block_id: target_pane_id.to_owned(),
            direction: Some(split_direction(direction)),
            side: Some(split_side(side)),
            ratio: None,
        };
        self.run(async move {
            control.session_move_block(&args).await.map_err(failure)?;
            Ok(())
        })
    }

    /// Moves or resizes a floating layer.
    pub fn move_layer(&self, session_id: &str, layer_id: &str, bounds: MuxRect) -> io::Result<()> {
        let rect = window_rect(bounds)?;
        let control = self.mirrored(session_id)?;
        let (session_id, layer_id) = (session_id.to_owned(), layer_id.to_owned());
        self.run(async move {
            control
                .session_resize_layer(&session_id, &layer_id, rect)
                .await
                .map_err(failure)?;
            Ok(())
        })
    }

    /// Minimizes a floating layer to a chip, or restores it.
    pub fn minimize_layer(
        &self,
        session_id: &str,
        layer_id: &str,
        minimized: bool,
    ) -> io::Result<()> {
        let control = self.mirrored(session_id)?;
        let (session_id, layer_id) = (session_id.to_owned(), layer_id.to_owned());
        let state = if minimized {
            LayerState::Minimized
        } else {
            LayerState::Normal
        };
        self.run(async move {
            control
                .session_set_layer_state(&session_id, &layer_id, state, false)
                .await
                .map_err(failure)?;
            Ok(())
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
        check_size(cols, rows)?;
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

    /// Reads several panes at once, waiting up to `timeout` until any of them
    /// has output, exits, or is gone (TH-REX-015). Each entry answers one
    /// requested stream: `None` when the provider no longer streams it. Only
    /// streams with news are returned, unless the wait times out, which
    /// returns an empty list.
    pub fn read_streams(
        &self,
        cursors: &[(Uuid, u64)],
        timeout: Duration,
    ) -> io::Result<Vec<(Uuid, Option<Output>)>> {
        if cursors.len() > MAX_STREAM_READS {
            return Err(invalid("Too many Rex streams in one read"));
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let seen = self.inner.output.current();
            let mut ready = Vec::new();
            for &(stream_id, cursor) in cursors {
                let Ok(pane) = self.inner.pane(stream_id) else {
                    ready.push((stream_id, None));
                    continue;
                };
                let output = pane.replay.read(cursor, Duration::ZERO)?;
                if !output.bytes.is_empty() || output.truncated || !output.running {
                    ready.push((stream_id, Some(output)));
                }
            }
            if !ready.is_empty() || std::time::Instant::now() >= deadline {
                return Ok(ready);
            }
            self.inner.output.wait(seen, deadline);
        }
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

fn split_side(side: MuxSplitSide) -> Side {
    match side {
        MuxSplitSide::Before => Side::Before,
        MuxSplitSide::After => Side::After,
    }
}

fn check_size(cols: u16, rows: u16) -> io::Result<()> {
    if (1..=500).contains(&cols) && (1..=500).contains(&rows) {
        Ok(())
    } else {
        Err(invalid("Invalid terminal size"))
    }
}

/// Window-fraction bounds that fit inside the window.
fn window_rect(bounds: MuxRect) -> io::Result<Rect> {
    let MuxRect {
        x,
        y,
        width,
        height,
    } = bounds;
    let fits = [x, y, width, height].iter().all(|value| value.is_finite())
        && x >= 0.0
        && y >= 0.0
        && width > 0.0
        && height > 0.0
        && x + width <= 1.0 + f64::EPSILON
        && y + height <= 1.0 + f64::EPSILON;
    if !fits {
        return Err(invalid("Layer bounds must fit inside the window"));
    }
    Ok(Rect {
        x,
        y,
        w: width,
        h: height,
    })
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

    /// The tiled pane a floating pane docks beside, or `None` when the pane
    /// is already tiled.
    fn dock_anchor(&self, session_id: &str, pane_id: &str) -> io::Result<Option<String>> {
        let state = lock(&self.state);
        let mirror = state.sessions.get(session_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Rex session is not attached")
        })?;
        let in_layer = |layer: &&rex_client::view::Layer| {
            layer.blocks.iter().any(|block| block.block_id == pane_id)
                || layer
                    .layout
                    .as_ref()
                    .is_some_and(|layout| layout.block_ids().contains(&pane_id))
        };
        let (window, layer) = mirror
            .view
            .windows
            .iter()
            .find_map(|window| {
                window
                    .layers
                    .iter()
                    .find(in_layer)
                    .map(|layer| (window, layer))
            })
            .ok_or_else(not_found)?;
        if layer.kind == LayerKind::Tiled {
            return Ok(None);
        }
        let tiled: Vec<&str> = window
            .layers
            .iter()
            .filter(|layer| layer.kind == LayerKind::Tiled)
            .filter_map(|layer| layer.layout.as_ref())
            .flat_map(|layout| layout.block_ids())
            .collect();
        let anchor = window
            .focused_block_id
            .as_deref()
            .filter(|focused| tiled.contains(focused))
            .or_else(|| tiled.first().copied())
            .ok_or_else(|| invalid("The window has no tiled pane to dock beside"))?;
        Ok(Some(anchor.to_owned()))
    }

    fn mapped(&self, session_id: &str) -> io::Result<MuxSessionView> {
        let mut view = self.layout_snapshot(session_id)?;
        self.populate_programs(&mut view);
        Ok(view)
    }

    fn populate_programs(&self, view: &mut MuxSessionView) {
        let programs = lock(&self.programs);
        for (pane_id, pane) in &mut view.panes {
            if matches!(pane.kind, MuxPaneKind::Terminal) {
                pane.program = programs.get(pane_id);
            }
        }
    }

    fn layout_snapshot(&self, session_id: &str) -> io::Result<MuxSessionView> {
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
                    ControlEvent::Event { seq, payload } => {
                        let Some((session_id, event)) = payload.session_event() else {
                            continue;
                        };
                        let session_id = session_id.to_owned();
                        if let Some(block) = event.block_event() {
                            if let Some(terminal) = block.terminal_event() {
                                self.program_event(&session_id, &block.block_id, seq, terminal);
                            }
                        } else if event.kind == "block_closed" {
                            if let Some(block_id) = event.field("block_id") {
                                lock(&self.programs).remove_block(block_id);
                            }
                        } else if let Some(revision) = event.view_revision() {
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
                            lock(&self.programs).remove_session(&session_id);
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
                    // A forward can come back pointing at another machine;
                    // its sessions are not ours to re-attach (TH-REX-016).
                    let host_id = match control.server_status().await {
                        Ok(status) => status.host_id,
                        Err(_) => {
                            control.close().await;
                            tokio::time::sleep(delay).await;
                            delay = (delay * 2).min(MAX_BACKOFF);
                            continue;
                        }
                    };
                    let moved = {
                        let mut state = lock(&self.state);
                        let moved = state.host_id != host_id;
                        state.host_id = host_id;
                        moved
                    };
                    let resumed = control.info().resumed;
                    // A new connection restarts `seq`; read every program
                    // again rather than trust older results (TH-REX-018).
                    lock(&self.programs).reset_sequence();
                    *lock(&self.supports) = Supports::default();
                    let control = self.install(control);
                    follow_all(&control).await;
                    if moved {
                        let sessions: Vec<String> =
                            lock(&self.state).sessions.keys().cloned().collect();
                        for session_id in sessions {
                            self.forget(&session_id, true);
                        }
                        return Some(events);
                    }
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
                        let terminals = self.mirrored_terminals(&session_id);
                        tokio::spawn({
                            let inner = self.clone();
                            async move { inner.hydrate(&session_id, terminals).await }
                        });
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
                    unavailable: HashSet::new(),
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
        // The view is taken before hydrating so its streams are the ones the
        // attach opened; programs read meanwhile are added to it.
        let mut view = self.layout_snapshot(session_id)?;
        let terminals = self.mirrored_terminals(session_id);
        self.hydrate(session_id, terminals).await;
        self.populate_programs(&mut view);
        Ok(view)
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
        let terminals = self.mirrored_terminals(session_id);
        let fresh: Vec<String> = {
            let programs = lock(&self.programs);
            terminals
                .into_iter()
                .filter(|block_id| !programs.is_hydrated(block_id))
                .collect()
        };
        if !fresh.is_empty() {
            let inner = self.clone();
            let session_id = session_id.to_owned();
            tokio::spawn(async move { inner.hydrate(&session_id, fresh).await });
        }
        Ok(())
    }

    fn publish(&self, session_id: &str, revision: u64, closed: bool) {
        self.events.publish(MuxEvent {
            session_id: session_id.to_owned(),
            revision,
            closed,
            pane_id: None,
            program: None,
        });
    }

    /// Publishes one terminal's new program with the session's current
    /// layout revision, or 0 for a session this provider does not mirror.
    fn publish_program(&self, session_id: &str, block_id: &str, program: MuxPaneProgram) {
        let revision = lock(&self.state)
            .sessions
            .get(session_id)
            .map_or(0, |mirror| mirror.view.revision);
        self.events.publish(MuxEvent {
            session_id: session_id.to_owned(),
            revision,
            closed: false,
            pane_id: Some(block_id.to_owned()),
            program: Some(Box::new(program)),
        });
    }

    fn program_event(
        &self,
        session_id: &str,
        block_id: &str,
        seq: u64,
        event: rex_client::protocol::TerminalEvent,
    ) {
        let changed = lock(&self.programs).apply_event(session_id, block_id, seq, event);
        if let Some(program) = changed {
            self.publish_program(session_id, block_id, program);
        }
    }

    /// Terminal blocks in a mirrored session's view.
    fn mirrored_terminals(&self, session_id: &str) -> Vec<String> {
        lock(&self.state)
            .sessions
            .get(session_id)
            .map(|mirror| terminal_blocks(&mirror.view))
            .unwrap_or_default()
    }

    /// Reads the process, status records and title of every block not yet
    /// read on this connection, a few at a time (TH-REX-018). Results older
    /// than an applied event are dropped by `Programs`.
    async fn hydrate(self: &Arc<Self>, session_id: &str, blocks: Vec<String>) {
        let Ok(control) = self.control() else {
            return;
        };
        let mut tasks = tokio::task::JoinSet::new();
        for block_id in blocks {
            if lock(&self.programs).is_hydrated(&block_id) {
                continue;
            }
            let inner = self.clone();
            let control = control.clone();
            let session_id = session_id.to_owned();
            tasks.spawn(async move {
                let Ok(_permit) = inner.hydrating.clone().acquire_owned().await else {
                    return;
                };
                let hydration = inner.read_program(&control, &session_id, &block_id).await;
                let changed =
                    lock(&inner.programs).apply_hydration(&session_id, &block_id, hydration);
                if let Some(program) = changed {
                    inner.publish_program(&session_id, &block_id, program);
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    }

    async fn read_program(
        &self,
        control: &ControlConnection,
        session_id: &str,
        block_id: &str,
    ) -> Hydration {
        let supports = *lock(&self.supports);
        let (process, statuses, title) = tokio::join!(
            async {
                if supports.process {
                    Some(control.terminal_process(session_id, block_id).await)
                } else {
                    None
                }
            },
            async {
                if supports.status {
                    Some(control.terminal_program_status(session_id, block_id).await)
                } else {
                    None
                }
            },
            async {
                if supports.title {
                    Some(control.terminal_title(session_id, block_id).await)
                } else {
                    None
                }
            },
        );
        let (no_process, no_status, no_title) =
            (missing(&process), missing(&statuses), missing(&title));
        if no_process || no_status || no_title {
            let mut supports = lock(&self.supports);
            supports.process &= !no_process;
            supports.status &= !no_status;
            supports.title &= !no_title;
        }
        Hydration {
            status_unsupported: !supports.status || no_status,
            process: ok(process),
            statuses: ok(statuses),
            title: ok(title),
        }
    }

    /// Opens streams for new terminal blocks, local or remote, and stops
    /// streams whose block left the view. Returns the newly streamed block
    /// IDs.
    fn sync_panes(
        self: &Arc<Self>,
        session_id: &str,
        control: &Arc<ControlConnection>,
    ) -> Vec<String> {
        let mut state = lock(&self.state);
        let State {
            sessions, panes, ..
        } = &mut *state;
        let Some(mirror) = sessions.get_mut(session_id) else {
            return Vec::new();
        };
        let terminals: Vec<String> = mirror
            .view
            .windows
            .iter()
            .flat_map(|window| window.blocks())
            .filter(|block| block.is_terminal())
            .map(|block| block.block_id.clone())
            .collect();
        mirror
            .unavailable
            .retain(|block_id| terminals.contains(block_id));
        let wanted: Vec<String> = terminals
            .into_iter()
            .filter(|block_id| !mirror.unavailable.contains(block_id))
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
                replay: Replay::with_signal(self.output.clone()),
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

    /// Rex has no data source for this block's terminal: stop streaming it
    /// and publish the pane without a stream, so the plugin shows its
    /// placeholder (TH-REX-004).
    fn stream_unavailable(&self, pane: &Pane) {
        let revision = {
            let mut state = lock(&self.state);
            let State {
                sessions, panes, ..
            } = &mut *state;
            let Some(mirror) = sessions.get_mut(&pane.session_id) else {
                return;
            };
            mirror.unavailable.insert(pane.block_id.clone());
            mirror.sizes.remove(&pane.block_id);
            if let Some(stream_id) = mirror.streams.remove(&pane.block_id)
                && let Some(removed) = panes.remove(&stream_id)
            {
                removed.stop();
            }
            mirror.view.revision
        };
        self.publish(&pane.session_id, revision, false);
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
                    Err(StreamEnd::Unavailable { .. }) => {
                        self.stream_unavailable(&pane);
                        return;
                    }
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

    /// Replaces the snapshot with a reset and the formatted screen, and
    /// records the block's current grid, which resize messages report only
    /// when it changes.
    async fn seed(&self, pane: &Pane) {
        let Ok(control) = self.control() else {
            return;
        };
        if let Ok(size) = control
            .terminal_size(&pane.session_id, &pane.block_id)
            .await
            && size.columns > 0
            && size.rows > 0
        {
            self.size_changed(
                pane,
                MuxSize {
                    cols: size.columns,
                    rows: size.rows,
                },
            );
        }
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

/// Follows every session's block events, so program status reaches the
/// provider for terminals no renderer shows (TH-REX-017). A server that
/// refuses the `all` scope keeps the session scope.
async fn follow_all(control: &ControlConnection) {
    if control
        .session_attach_all_scoped(EventScope::All)
        .await
        .is_err()
    {
        let _ = control.session_attach_all().await;
    }
}

/// Whether a program call failed because the server lacks the method.
fn missing<T>(result: &Option<Result<T, RexError>>) -> bool {
    matches!(result, Some(Err(RexError::Server(error))) if error.code == ErrorCode::MethodNotFound)
}

fn ok<T>(result: Option<Result<rex_client::Reply<T>, RexError>>) -> Option<(u64, T)> {
    result
        .and_then(Result::ok)
        .map(|reply| (reply.seq, reply.value))
}

fn terminal_blocks(view: &SessionView) -> Vec<String> {
    view.windows
        .iter()
        .flat_map(|window| window.blocks())
        .filter(|block| block.is_terminal())
        .map(|block| block.block_id.clone())
        .collect()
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
