//! What runs in each terminal and what it reports (TH-REX-017..TH-REX-020, TH-REX-022).
//!
//! Rex is the source of truth: the foreground process comes from its
//! `process` method and `process_changed` event, and status from OSC 7501
//! records (`program_status`, `program_status_changed` and `_removed`). This
//! module keeps one [`MuxPaneProgram`] per terminal block, applies events and
//! hydration results in `seq` order, and never infers anything from output.
//! Resolving an application or an icon belongs to the plugin.
use rex_client::methods::{
    ProcessInfo, ProcessOwner, ProgramExit, ProgramStatusRecord, TerminalProcess, TerminalTitle,
};
use rex_client::protocol::TerminalEvent;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

/// Blocks tracked at once; events for further blocks are ignored.
pub const MAX_TRACKED: usize = 1024;
const MAX_MESSAGE: usize = 2048;
const MAX_TITLE: usize = 256;
const MAX_NAME: usize = 256;
const MAX_APP: usize = 32;

/// A process as Rex describes it, without its user, working directory, or
/// arguments beyond `argv0`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxProcess {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoked_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argv0: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
}

impl From<&ProcessInfo> for MuxProcess {
    fn from(process: &ProcessInfo) -> Self {
        let field = |value: &Option<String>| value.as_deref().map(|v| plain(v, MAX_NAME));
        Self {
            name: plain(&process.name, MAX_NAME),
            path: field(&process.path),
            invoked_path: field(&process.invoked_path),
            argv0: field(&process.argv0),
            script: field(&process.script),
        }
    }
}

/// What a program says it is doing. Rex's unknown states read as `idle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MuxProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

/// What a blocked program waits for. Rex's unknown kinds read as absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MuxBlockedKind {
    Permission,
    Question,
    Auth,
}

/// One OSC 7501 record. `title` and `message` are untrusted plain text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxStatusRecord {
    /// `""` for the root record; `/` separates a parent from a child.
    pub id: String,
    pub state: MuxProgramState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MuxBlockedKind>,
    /// Percent, 0..=100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// `app`, or the nearest parent's, as Rex resolved it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub updated_at: String,
    /// The foreground process when the report arrived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<MuxProcessOwner>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxProcessOwner {
    pub pid: i64,
    pub name: String,
}

impl From<&ProcessOwner> for MuxProcessOwner {
    fn from(owner: &ProcessOwner) -> Self {
        Self {
            pid: owner.pid,
            name: plain(&owner.name, MAX_NAME),
        }
    }
}

impl MuxStatusRecord {
    fn from_rex(id: &str, record: &ProgramStatusRecord) -> Self {
        let state = match record.state.as_str() {
            "working" => MuxProgramState::Working,
            "done" => MuxProgramState::Done,
            "blocked" => MuxProgramState::Blocked,
            "error" => MuxProgramState::Error,
            _ => MuxProgramState::Idle,
        };
        let kind = match (state, record.kind.as_deref()) {
            (MuxProgramState::Blocked, Some("permission")) => Some(MuxBlockedKind::Permission),
            (MuxProgramState::Blocked, Some("question")) => Some(MuxBlockedKind::Question),
            (MuxProgramState::Blocked, Some("auth")) => Some(MuxBlockedKind::Auth),
            _ => None,
        };
        let progress = matches!(state, MuxProgramState::Working | MuxProgramState::Blocked)
            .then_some(record.progress)
            .flatten()
            .map(|progress| progress.min(100) as u8);
        let text = |value: &Option<String>, max| {
            value
                .as_deref()
                .map(|v| plain(v, max))
                .filter(|v| !v.is_empty())
        };
        Self {
            id: plain(id, 128),
            state,
            kind,
            progress,
            app: text(&record.app, MAX_APP),
            effective_app: text(&record.effective_app, MAX_APP),
            title: text(&record.title, MAX_TITLE),
            message: text(&record.msg, MAX_MESSAGE),
            updated_at: plain(&record.updated_at, 64),
            owner: record.owner.as_ref().map(Into::into),
        }
    }
}

/// How the terminal's program exited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxExit {
    pub exit_code: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl From<&ProgramExit> for MuxExit {
    fn from(exit: &ProgramExit) -> Self {
        Self {
            exit_code: exit.exit_code,
            error: exit.error.as_deref().map(|e| plain(e, MAX_TITLE)),
        }
    }
}

/// Everything known about what runs in one terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxPaneProgram {
    /// Increases with every change across the provider's lifetime and across
    /// restarts. A consumer keeps the highest version it has seen.
    pub version: u64,
    /// First shell observed in this block, independent of the foreground command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_name: Option<String>,
    /// First directory observed for that shell, relative to its Rex home when possible.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<MuxProcess>,
    /// The foreground process's ancestors, nearest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ancestors: Vec<MuxProcess>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Records by ID: root first, each parent before its children.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<MuxStatusRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit: Option<MuxExit>,
    /// The server answered the process method or sent a process event.
    pub process_known: bool,
    /// The server lacks the `program_status` method.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub status_unsupported: bool,
}

/// Drops control characters and caps the length, so program text is safe to
/// show as one line of plain text.
fn plain(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn safe_label(value: &str) -> bool {
    !value.chars().any(|c| {
        c.is_control()
            || matches!(c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn shell_basename(value: &str) -> Option<String> {
    let name = value
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?;
    if !safe_label(name) {
        return None;
    }
    let name = name.trim();
    if matches!(name, "" | "." | "..") || (name.len() == 2 && name.ends_with(':')) {
        return None;
    }
    Some(name.chars().take(MAX_NAME).collect())
}

fn safe_path(value: &str) -> Option<&str> {
    if !value.starts_with('/') || value.len() > 4096 || !safe_label(value) {
        return None;
    }
    if value.split('/').any(|part| matches!(part, "." | "..")) {
        return None;
    }
    let path = value.trim_end_matches('/');
    Some(if path.is_empty() { "/" } else { path })
}

// Only the terminal's own Rex host knows its home. The local service may
// run as another user or on another machine.
fn display_path(path: &str, home: Option<&str>) -> String {
    if let Some(home) = home {
        if path == home {
            return "~".into();
        }
        if let Some(rest) = path.strip_prefix(home.trim_end_matches('/'))
            && rest.starts_with('/')
        {
            return format!("~{rest}");
        }
    }
    path.to_owned()
}

// The child may be login on macOS. Events omit the child and report the
// nearest ancestor first. Never substitute an arbitrary foreground command.
fn shell_name(process: &ProcessInfo) -> Option<String> {
    let name = shell_basename(&process.name)?;
    let name = name.strip_prefix('-').unwrap_or(&name);
    match name {
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ash" | "ksh" | "mksh" | "csh" | "tcsh"
        | "nu" | "elvish" | "pwsh" | "xonsh" | "yash" | "osh" => Some(name.to_owned()),
        _ => None,
    }
}

#[derive(Default)]
struct Entry {
    shell_name: Option<String>,
    shell_pid: Option<i64>,
    opening_directory: Option<String>,
    home: Option<String>,
    session_id: String,
    foreground: Option<MuxProcess>,
    ancestors: Vec<MuxProcess>,
    title: Option<String>,
    statuses: BTreeMap<String, MuxStatusRecord>,
    exit: Option<MuxExit>,
    process_known: bool,
    status_unsupported: bool,
    /// Highest control `seq` applied for each fact; a result or event at or
    /// below it is older than what is held.
    process_seq: u64,
    status_seq: u64,
    title_seq: u64,
    hydrated: bool,
    version: u64,
}

impl Entry {
    fn observe_shell(
        &mut self,
        child: Option<&ProcessInfo>,
        foreground: Option<&ProcessInfo>,
        ancestors: &[ProcessInfo],
    ) -> bool {
        if self.opening_directory.is_some() {
            return false;
        }
        let mut changed = false;
        for process in child
            .into_iter()
            .chain(ancestors.iter().rev())
            .chain(foreground)
        {
            let Some(name) = shell_name(process) else {
                continue;
            };
            if let Some(known) = &self.shell_name {
                if *known != name || self.shell_pid != Some(process.pid) {
                    continue;
                }
            } else {
                self.shell_name = Some(name);
                self.shell_pid = Some(process.pid);
                changed = true;
            }
            if let Some(directory) = process.cwd.as_deref().and_then(safe_path) {
                self.opening_directory = Some(directory.to_owned());
                return true;
            }
        }
        changed
    }

    fn snapshot(&self) -> MuxPaneProgram {
        MuxPaneProgram {
            version: self.version,
            shell_name: self.shell_name.clone(),
            directory_name: self
                .opening_directory
                .as_deref()
                .map(|path| display_path(path, self.home.as_deref())),
            foreground: self.foreground.clone(),
            ancestors: self.ancestors.clone(),
            title: self.title.clone(),
            statuses: self.statuses.values().cloned().collect(),
            exit: self.exit.clone(),
            process_known: self.process_known,
            status_unsupported: self.status_unsupported,
        }
    }
}

/// One block's hydration results; `None` where a call failed or the server
/// lacks the method.
pub(crate) struct Hydration {
    pub process: Option<(u64, TerminalProcess)>,
    pub statuses: Option<(u64, Vec<ProgramStatusRecord>)>,
    pub title: Option<(u64, TerminalTitle)>,
    pub status_unsupported: bool,
}

/// Every tracked terminal's program, keyed by block ID. Block IDs are unique
/// server-wide, so a block that moves between sessions keeps its entry.
pub(crate) struct Programs {
    entries: HashMap<String, Entry>,
    next_version: u64,
}

impl Default for Programs {
    fn default() -> Self {
        // Versions start at the wall clock so they keep increasing after the
        // host restarts and a consumer still holds older ones.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(1);
        Self {
            entries: HashMap::new(),
            next_version: now,
        }
    }
}

impl Programs {
    pub fn get(&self, block_id: &str) -> Option<MuxPaneProgram> {
        self.entries.get(block_id).map(Entry::snapshot)
    }

    pub fn is_hydrated(&self, block_id: &str) -> bool {
        self.entries
            .get(block_id)
            .is_some_and(|entry| entry.hydrated)
    }

    fn entry(&mut self, session_id: &str, block_id: &str) -> Option<&mut Entry> {
        if !self.entries.contains_key(block_id) && self.entries.len() >= MAX_TRACKED {
            return None;
        }
        let entry = self.entries.entry(block_id.to_owned()).or_default();
        if entry.session_id != session_id {
            entry.session_id = session_id.to_owned();
        }
        Some(entry)
    }

    fn bump(&mut self, block_id: &str) -> Option<MuxPaneProgram> {
        self.next_version += 1;
        let version = self.next_version;
        let entry = self.entries.get_mut(block_id)?;
        entry.version = version;
        Some(entry.snapshot())
    }

    /// Applies a terminal event delivered with `seq`. Returns the new
    /// snapshot when anything changed.
    pub fn apply_event(
        &mut self,
        session_id: &str,
        block_id: &str,
        seq: u64,
        event: TerminalEvent,
    ) -> Option<MuxPaneProgram> {
        let entry = self.entry(session_id, block_id)?;
        let changed = match event {
            TerminalEvent::ProcessChanged {
                foreground,
                ancestors,
                ..
            } => {
                if seq <= entry.process_seq {
                    return None;
                }
                entry.process_seq = seq;
                let shell_changed = entry.observe_shell(None, foreground.as_ref(), &ancestors);
                let foreground = foreground.as_ref().map(MuxProcess::from);
                let ancestors: Vec<MuxProcess> = ancestors.iter().map(Into::into).collect();
                let changed = shell_changed
                    || !entry.process_known
                    || entry.foreground != foreground
                    || entry.ancestors != ancestors;
                entry.process_known = true;
                if foreground.is_some() {
                    // A new foreground process means the program runs again.
                    entry.exit = None;
                }
                entry.foreground = foreground;
                entry.ancestors = ancestors;
                changed
            }
            TerminalEvent::ChildExited(exit) => {
                if seq <= entry.process_seq {
                    return None;
                }
                entry.process_seq = seq;
                entry.exit = Some((&exit).into());
                true
            }
            TerminalEvent::ProgramStatusChanged { id, record, .. } => {
                if seq <= entry.status_seq {
                    return None;
                }
                entry.status_seq = seq;
                let record = MuxStatusRecord::from_rex(&id, &record);
                entry.statuses.insert(record.id.clone(), record);
                true
            }
            TerminalEvent::ProgramStatusRemoved { ids, .. } => {
                if seq <= entry.status_seq {
                    return None;
                }
                entry.status_seq = seq;
                // Rex lists every removed record, descendants included.
                let before = entry.statuses.len();
                for id in ids {
                    entry.statuses.remove(&plain(&id, 128));
                }
                entry.statuses.len() != before
            }
            TerminalEvent::TitleChanged(title) => {
                if seq <= entry.title_seq {
                    return None;
                }
                entry.title_seq = seq;
                let title = Some(plain(&title.title, MAX_TITLE)).filter(|t| !t.is_empty());
                let changed = entry.title != title;
                entry.title = title;
                changed
            }
        };
        if changed { self.bump(block_id) } else { None }
    }

    /// Applies hydration results; each part only when its response `seq` is
    /// not older than an event already applied for that fact.
    pub fn apply_hydration(
        &mut self,
        session_id: &str,
        block_id: &str,
        hydration: Hydration,
    ) -> Option<MuxPaneProgram> {
        let entry = self.entry(session_id, block_id)?;
        let before = entry.snapshot();
        entry.hydrated = true;
        entry.status_unsupported = hydration.status_unsupported;
        // Only the process method carries home. A newer process_changed
        // supersedes the foreground snapshot but cannot supersede this fact.
        if entry.home.is_none()
            && let Some((_, process)) = &hydration.process
        {
            entry.home = process
                .home
                .as_deref()
                .and_then(safe_path)
                .map(str::to_owned);
        }
        if let Some((seq, process)) = hydration.process
            && seq >= entry.process_seq
        {
            entry.process_seq = seq;
            entry.process_known = true;
            entry.observe_shell(
                process.child.as_ref(),
                process.foreground.as_ref(),
                &process.ancestors,
            );
            entry.foreground = process.foreground.as_ref().map(Into::into);
            entry.ancestors = process.ancestors.iter().map(Into::into).collect();
            entry.exit = process.last_exit.as_ref().map(Into::into);
        }
        if let Some((seq, records)) = hydration.statuses
            && seq >= entry.status_seq
        {
            entry.status_seq = seq;
            entry.statuses = records
                .iter()
                .map(|record| {
                    let record =
                        MuxStatusRecord::from_rex(record.id.as_deref().unwrap_or(""), record);
                    (record.id.clone(), record)
                })
                .collect();
        }
        if let Some((seq, title)) = hydration.title
            && seq >= entry.title_seq
        {
            entry.title_seq = seq;
            entry.title = Some(plain(&title.title, MAX_TITLE)).filter(|t| !t.is_empty());
        }
        let after = entry.snapshot();
        let same = MuxPaneProgram {
            version: before.version,
            ..after
        } == before;
        if same && before.version != 0 {
            None
        } else {
            self.bump(block_id)
        }
    }

    /// Forgets `seq`s after a new control connection, whose `seq`s restart,
    /// and marks every block for hydration again.
    pub fn reset_sequence(&mut self) {
        for entry in self.entries.values_mut() {
            entry.process_seq = 0;
            entry.status_seq = 0;
            entry.title_seq = 0;
            entry.hydrated = false;
        }
    }

    pub fn remove_block(&mut self, block_id: &str) -> bool {
        self.entries.remove(block_id).is_some()
    }

    pub fn remove_session(&mut self, session_id: &str) {
        self.entries
            .retain(|_, entry| entry.session_id != session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_client::methods::ProgramStatusRecord;

    #[test]
    fn shell_basename_rejects_unsafe_components() {
        for value in [
            "",
            ".",
            "/..",
            "/",
            "C:\\",
            "/unsafe\nname",
            "/\u{202e}name",
            "/\u{200f}",
        ] {
            assert_eq!(shell_basename(value), None, "{value:?}");
        }
        assert_eq!(
            shell_basename("C:\\Users\\alice\\Notes\\").as_deref(),
            Some("Notes")
        );
        assert_eq!(
            shell_basename(&"ø".repeat(300)).unwrap().chars().count(),
            MAX_NAME
        );
    }

    #[test]
    fn paths_only_abbreviate_the_rex_home_at_a_directory_boundary() {
        let home = Some("/home/user");
        assert_eq!(display_path("/home/user", home), "~");
        assert_eq!(display_path("/home/user/work", home), "~/work");
        assert_eq!(display_path("/home/user2/work", home), "/home/user2/work");
        assert_eq!(display_path("/home/user/work", None), "/home/user/work");
        assert_eq!(display_path("/work", Some("/")), "~/work");
        assert_eq!(safe_path("/"), Some("/"));
        assert_eq!(safe_path("/a/b/"), Some("/a/b"));
        for path in ["", "../foo", "/home/../work", "/bad\npath", "/\u{202e}/foo"] {
            assert_eq!(safe_path(path), None);
        }
        assert_eq!(safe_path(&format!("/{}", "a".repeat(4096))), None);
    }

    #[test]
    fn sparse_process_events_fill_only_missing_shell_metadata() {
        let mut programs = Programs::default();
        let event = |name: &str, cwd: Option<&str>| TerminalEvent::ProcessChanged {
            generation: 1,
            foreground: Some(
                serde_json::from_value(serde_json::json!({
                    "pid": 1, "name": name, "cwd": cwd
                }))
                .unwrap(),
            ),
            ancestors: vec![],
        };
        let first = programs
            .apply_event("s", "b", 1, event("htop", Some("/no")))
            .unwrap();
        let wire = serde_json::to_value(first).unwrap();
        assert!(wire.get("shellName").is_none());
        assert!(wire.get("directoryName").is_none());
        let shell = programs
            .apply_event("s", "b", 2, event("fish", None))
            .unwrap();
        assert_eq!(shell.shell_name.as_deref(), Some("fish"));
        assert_eq!(shell.directory_name, None);
        assert!(
            programs
                .apply_event("s", "b", 1, event("fish", Some("/stale")))
                .is_none()
        );
        let ready = programs
            .apply_event("s", "b", 3, event("fish", Some("/private/launch")))
            .unwrap();
        assert!(ready.version > shell.version);
        assert_eq!(ready.directory_name.as_deref(), Some("/private/launch"));
        assert!(
            programs
                .apply_event("s", "b", 4, event("fish", Some("/later")))
                .is_none()
        );
        assert_eq!(programs.get("b").unwrap(), ready);
    }

    #[test]
    fn older_process_reply_can_supply_home_without_replacing_foreground() {
        let mut programs = Programs::default();
        let event = TerminalEvent::ProcessChanged {
            generation: 1,
            foreground: Some(
                serde_json::from_value(serde_json::json!({
                    "pid": 4, "name": "zsh", "cwd": "/home/me/work"
                }))
                .unwrap(),
            ),
            ancestors: vec![],
        };
        let first = programs.apply_event("s", "b", 5, event).unwrap();
        assert_eq!(first.directory_name.as_deref(), Some("/home/me/work"));
        let hydration = || Hydration {
            process: Some((
                4,
                serde_json::from_value(serde_json::json!({
                    "home": "/home/me",
                    "foreground": {"pid": 5, "name": "htop", "cwd": "/elsewhere"}
                }))
                .unwrap(),
            )),
            statuses: None,
            title: None,
            status_unsupported: false,
        };
        let updated = programs.apply_hydration("s", "b", hydration()).unwrap();
        assert!(updated.version > first.version);
        assert_eq!(updated.directory_name.as_deref(), Some("~/work"));
        assert_eq!(updated.foreground, first.foreground);
        assert!(programs.apply_hydration("s", "b", hydration()).is_none());
    }

    fn record(state: &str) -> ProgramStatusRecord {
        ProgramStatusRecord {
            id: None,
            state: state.into(),
            kind: Some("permission".into()),
            progress: Some(250),
            app: Some("claude-code".into()),
            effective_app: Some("claude-code".into()),
            title: None,
            msg: Some("line\u{1b}[31m one\nnext".into()),
            updated_at: "2026-12-12T00:00:00Z".into(),
            owner: None,
        }
    }

    #[test]
    fn records_are_normalised_and_program_text_is_plain() {
        let blocked = MuxStatusRecord::from_rex("", &record("blocked"));
        assert_eq!(blocked.kind, Some(MuxBlockedKind::Permission));
        assert_eq!(blocked.progress, Some(100));
        assert_eq!(blocked.message.as_deref(), Some("line[31m onenext"));
        let done = MuxStatusRecord::from_rex("", &record("done"));
        assert_eq!((done.kind, done.progress), (None, None));
        let future = MuxStatusRecord::from_rex("", &record("snoozing"));
        assert_eq!(future.state, MuxProgramState::Idle);
    }

    #[test]
    fn an_older_hydration_result_does_not_replace_a_newer_event() {
        let mut programs = Programs::default();
        let changed = programs.apply_event(
            "session:s",
            "block:1",
            10,
            TerminalEvent::ProgramStatusChanged {
                id: String::new(),
                record: record("blocked"),
                reason: "report".into(),
            },
        );
        assert!(changed.is_some());
        let stale = Hydration {
            process: None,
            statuses: Some((9, vec![])),
            title: None,
            status_unsupported: false,
        };
        programs.apply_hydration("session:s", "block:1", stale);
        assert_eq!(programs.get("block:1").unwrap().statuses.len(), 1);
        // An event the result already covers is skipped.
        let fresh = Hydration {
            process: None,
            statuses: Some((12, vec![])),
            title: None,
            status_unsupported: false,
        };
        programs.apply_hydration("session:s", "block:1", fresh);
        assert!(programs.get("block:1").unwrap().statuses.is_empty());
        assert!(
            programs
                .apply_event(
                    "session:s",
                    "block:1",
                    11,
                    TerminalEvent::ProgramStatusRemoved {
                        ids: vec![String::new()],
                        reason: "clear".into()
                    }
                )
                .is_none()
        );
    }

    #[test]
    fn versions_increase_and_unchanged_titles_publish_nothing() {
        let mut programs = Programs::default();
        let title = |text: &str| {
            TerminalEvent::TitleChanged(TerminalTitle {
                title: text.into(),
                owner: None,
            })
        };
        let first = programs
            .apply_event("session:s", "block:1", 1, title("zsh"))
            .unwrap();
        assert!(
            programs
                .apply_event("session:s", "block:1", 2, title("zsh"))
                .is_none()
        );
        let second = programs
            .apply_event("session:s", "block:1", 3, title("vim"))
            .unwrap();
        assert!(second.version > first.version);
    }

    #[test]
    fn closed_blocks_and_sessions_are_forgotten() {
        let mut programs = Programs::default();
        let title = || {
            TerminalEvent::TitleChanged(TerminalTitle {
                title: "zsh".into(),
                owner: None,
            })
        };
        programs.apply_event("session:s", "block:1", 1, title());
        programs.apply_event("session:s", "block:2", 2, title());
        programs.apply_event("session:o", "block:3", 3, title());
        assert!(programs.remove_block("block:1"));
        programs.remove_session("session:s");
        assert!(programs.get("block:2").is_none());
        assert!(programs.get("block:3").is_some());
        // A block that moves keeps its entry under its new session.
        programs.apply_event("session:n", "block:3", 4, title());
        programs.remove_session("session:o");
        assert!(programs.get("block:3").is_some());
    }
}
