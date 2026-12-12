//! The provider-neutral mux model the terminal plugin renders (LPT-019),
//! and its mapping from a Rex session view (TH-REX-003, TH-REX-004).
use crate::program::{MuxPaneProgram, Programs};
use rex_client::view::{BlockInfo, Direction, LayerKind, LayoutNode, Rect, SessionView};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

pub const PROVIDER: &str = "rex";

/// A rectangle as fractions of the window.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct MuxRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<Rect> for MuxRect {
    fn from(rect: Rect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.w,
            height: rect.h,
        }
    }
}

/// `row` places children side by side; `column` stacks them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MuxDirection {
    Row,
    Column,
}

impl From<Direction> for MuxDirection {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Horizontal => Self::Row,
            Direction::Vertical => Self::Column,
        }
    }
}

/// Which side of the anchor pane a split places the new pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuxSplitSide {
    Before,
    After,
}

/// `Take` claims size control; `Release` gives it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuxClaimMode {
    Take,
    Release,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum MuxNode {
    #[serde(rename = "pane", rename_all = "camelCase")]
    Pane { pane_id: String, rect: MuxRect },
    #[serde(rename = "split", rename_all = "camelCase")]
    Split {
        split_id: String,
        direction: MuxDirection,
        ratio: f64,
        before: Box<MuxNode>,
        after: Box<MuxNode>,
        rect: MuxRect,
    },
}

impl MuxNode {
    fn from_layout(node: &LayoutNode) -> Self {
        match node {
            LayoutNode::Block { block_id, rect } => Self::Pane {
                pane_id: block_id.clone(),
                rect: (*rect).into(),
            },
            LayoutNode::Split {
                split_id,
                direction,
                ratio,
                before,
                after,
                rect,
            } => Self::Split {
                split_id: split_id
                    .clone()
                    .unwrap_or_else(|| format!("{}|{}", before.first_block(), after.first_block())),
                direction: (*direction).into(),
                ratio: *ratio,
                before: Box::new(Self::from_layout(before)),
                after: Box::new(Self::from_layout(after)),
                rect: (*rect).into(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxLayer {
    pub layer_id: String,
    pub floating: bool,
    /// Floating position as window fractions; `None` for the tiled layer.
    pub bounds: Option<MuxRect>,
    pub minimized: bool,
    pub root: MuxNode,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxWindow {
    pub window_id: String,
    pub label: String,
    pub focused_pane_id: Option<String>,
    pub zoomed_pane_id: Option<String>,
    pub layers: Vec<MuxLayer>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MuxPaneKind {
    Terminal,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum MuxOwnership {
    #[serde(rename = "self")]
    Own,
    #[serde(rename = "other")]
    Other,
    #[serde(rename = "none")]
    Unowned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MuxSize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxPane {
    pub pane_id: String,
    pub stream_id: Option<Uuid>,
    pub label: String,
    pub kind: MuxPaneKind,
    /// The block runs on another host: its files are not the server's. It
    /// still streams through the server (TH-REX-004).
    pub remote: bool,
    pub ownership: MuxOwnership,
    pub size: Option<MuxSize>,
    /// What runs in the terminal and what it reports, once known
    /// (TH-REX-017).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<MuxPaneProgram>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxSessionView {
    pub provider: &'static str,
    pub session_id: String,
    pub revision: u64,
    pub label: String,
    pub active_window_id: Option<String>,
    pub windows: Vec<MuxWindow>,
    pub panes: BTreeMap<String, MuxPane>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuxSessionSummary {
    pub session_id: String,
    pub label: String,
    pub window_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attached_clients: Option<usize>,
    /// Programs of the session's terminals, by pane ID, for session
    /// navigation without attaching (TH-REX-020).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub programs: BTreeMap<String, MuxPaneProgram>,
}

/// Options for a new session (TH-REX-014).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MuxCreateSession {
    pub label: Option<String>,
    pub cwd: Option<String>,
    /// Both or neither; applied to the new blocks.
    pub size: Option<MuxSize>,
}

/// What the mapping needs beyond the Rex view.
pub(crate) struct PaneContext<'a> {
    pub client_id: Option<&'a str>,
    pub host_id: Option<&'a str>,
    pub streams: &'a HashMap<String, Uuid>,
    pub sizes: &'a HashMap<String, MuxSize>,
    pub programs: &'a Programs,
}

impl PaneContext<'_> {
    /// Whether a block runs on a host other than this server's.
    pub fn is_remote(&self, block: &BlockInfo) -> bool {
        matches!((block.host_id.as_deref(), self.host_id), (Some(block), Some(server)) if block != server)
    }

    fn ownership(&self, block: &BlockInfo) -> MuxOwnership {
        match (block.owner.as_deref(), self.client_id) {
            (None, _) => MuxOwnership::Unowned,
            (Some(owner), Some(me)) if owner == me => MuxOwnership::Own,
            (Some(_), _) => MuxOwnership::Other,
        }
    }

    fn pane(&self, block: &BlockInfo) -> MuxPane {
        let terminal = block.is_terminal();
        MuxPane {
            pane_id: block.block_id.clone(),
            stream_id: self.streams.get(&block.block_id).copied(),
            label: block
                .label
                .clone()
                .unwrap_or_else(|| if terminal { "Terminal" } else { "Block" }.into()),
            kind: if terminal {
                MuxPaneKind::Terminal
            } else {
                MuxPaneKind::Unsupported
            },
            remote: self.is_remote(block),
            ownership: self.ownership(block),
            size: self.sizes.get(&block.block_id).copied(),
            program: terminal
                .then(|| self.programs.get(&block.block_id))
                .flatten(),
        }
    }
}

pub(crate) fn map_view(view: &SessionView, context: &PaneContext<'_>) -> MuxSessionView {
    let mut panes = BTreeMap::new();
    let windows = view
        .windows
        .iter()
        .enumerate()
        .map(|(index, window)| {
            for block in window.blocks() {
                panes.insert(block.block_id.clone(), context.pane(block));
            }
            MuxWindow {
                window_id: window.window_id.clone(),
                label: window
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("Window {}", index + 1)),
                focused_pane_id: window.focused_block_id.clone(),
                zoomed_pane_id: window.zoomed_block_id.clone(),
                layers: window
                    .layers
                    .iter()
                    .filter_map(|layer| {
                        let floating = layer.kind == LayerKind::Floating;
                        Some(MuxLayer {
                            layer_id: layer.layer_id.clone(),
                            floating,
                            bounds: floating.then(|| layer.bounds.into()),
                            minimized: layer.minimized,
                            root: MuxNode::from_layout(layer.layout.as_ref()?),
                        })
                    })
                    .collect(),
            }
        })
        .collect();
    MuxSessionView {
        provider: PROVIDER,
        session_id: view.session_id.clone(),
        revision: view.revision,
        label: view
            .label
            .clone()
            .unwrap_or_else(|| view.session_id.clone()),
        active_window_id: view.active_window_id.clone(),
        windows,
        panes,
    }
}
