mod operations;
mod shared_resize;
mod validation;
pub use operations::{Batch, Change, Operation, PlacementTarget, SplitLayout};
mod closure_history;
mod placement_history;
pub use closure_history::{PanelClosure, TerminalCloseReceipt};
pub use placement_history::PlacementRootChange;
mod worktree_colors;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, error::Error, fmt};
pub use worktree_colors::{PRIMARY_WORKTREE_COLOR, WORKTREE_COLORS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentError {
    InvalidId,
    InvalidDocument(&'static str),
    InvalidOperation(&'static str),
    /// The edit names a panel, stack, split, canvas, relation, window or
    /// worktree that no longer exists (legacy `gone`).
    Gone(&'static str),
    GuardRejected,
    TerminalCloseExpired,
}
impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId => f.write_str("invalid stable identifier"),
            Self::InvalidDocument(reason) | Self::InvalidOperation(reason) | Self::Gone(reason) => {
                f.write_str(reason)
            }
            Self::GuardRejected => f.write_str("document change rejected by a resource guard"),
            Self::TerminalCloseExpired => f.write_str("retained terminal close expired"),
        }
    }
}
impl Error for DocumentError {}

macro_rules! ids {
    ($($name:ident),+ $(,)?) => {$ (
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);
        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, DocumentError> {
                Self::try_from(value.into())
            }
            pub fn as_str(&self) -> &str { &self.0 }
        }
        impl TryFrom<String> for $name {
            type Error = DocumentError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                if value.is_empty() || value == "." || value == ".." || value.len() > 128 || !value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)) {
                    return Err(DocumentError::InvalidId);
                }
                Ok(Self(value))
            }
        }
        impl From<$name> for String { fn from(value: $name) -> Self { value.0 } }
    )+};
}
ids!(
    PanelId, WindowId, CanvasId, NodeId, DockId, RelationId, WorktreeId, ClientId, EpochId
);
impl WindowId {
    pub fn main() -> Self {
        Self("main".into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PanelKind {
    Terminal,
    Editor,
    Browser,
    Review,
    Canvas,
    Surface,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    pub kind: PanelKind,
    pub title: String,
    pub canvas: Option<CanvasId>,
    pub worktree: Option<WorktreeId>,
    pub fields: BTreeMap<String, Value>,
}

impl Panel {
    /// Older custom captions carry no author. Preserve them across automatic edits.
    pub fn allows_automatic_terminal_title(&self) -> bool {
        self.kind == PanelKind::Terminal
            && match self.fields.get(crate::panels::TERMINAL_TITLE_OVERRIDE) {
                Some(value) => value.as_bool() == Some(false),
                None => {
                    self.title.is_empty() || self.title == crate::TERMINAL_DEFINITION.default_title
                }
            }
    }

    fn set_title(&mut self, title: &str, overridden: bool) {
        self.title.clear();
        self.title.push_str(title);
        if self.kind == PanelKind::Terminal {
            self.fields.insert(
                crate::panels::TERMINAL_TITLE_OVERRIDE.into(),
                Value::Bool(overridden),
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Dock {
    Stack {
        id: DockId,
        panels: Vec<PanelId>,
    },
    Split {
        id: DockId,
        axis: Axis,
        ratios: Vec<f64>,
        children: Vec<Dock>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub dock: Option<Dock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasRectChange {
    pub node: NodeId,
    pub expected: Rect,
    pub replacement: Rect,
    pub minimum: crate::PanelSize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResizeAnchors {
    pub right: bool,
    pub bottom: bool,
}

impl Rect {
    pub fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width > 0.0
            && self.height > 0.0
            && self.width.is_finite()
            && self.height.is_finite()
            && (self.x + self.width).is_finite()
            && (self.y + self.height).is_finite()
    }

    /// Replaces each field that still matches the observed rectangle.
    pub fn replace_matching(mut self, expected: Self, replacement: Self) -> Self {
        if !expected.is_valid() || !replacement.is_valid() {
            return self;
        }
        for (position, extent, expected_position, expected_extent, new_position, new_extent) in [
            (
                &mut self.x,
                &mut self.width,
                expected.x,
                expected.width,
                replacement.x,
                replacement.width,
            ),
            (
                &mut self.y,
                &mut self.height,
                expected.y,
                expected.height,
                replacement.y,
                replacement.height,
            ),
        ] {
            let next_position = if *position == expected_position {
                new_position
            } else {
                *position
            };
            let next_extent = if *extent == expected_extent {
                new_extent
            } else {
                *extent
            };
            if (next_position + next_extent).is_finite() {
                *position = next_position;
                *extent = next_extent;
            }
        }
        self
    }

    pub fn resize_matching(
        self,
        expected: Self,
        mut replacement: Self,
        anchors: ResizeAnchors,
    ) -> Self {
        if anchors.right && (self.x != expected.x || self.width != expected.width) {
            replacement.x = expected.x;
            replacement.width = expected.width;
        }
        if anchors.bottom && (self.y != expected.y || self.height != expected.height) {
            replacement.y = expected.y;
            replacement.height = expected.height;
        }
        self.replace_matching(expected, replacement)
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasNode {
    pub rect: Rect,
    pub dock: Dock,
    /// Creation index on its canvas, assigned by the document when the node
    /// is created. Older documents without it read 0; ties order by node ID.
    #[serde(default)]
    pub creation: u64,
}
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Canvas {
    pub nodes: BTreeMap<NodeId, CanvasNode>,
}

impl Canvas {
    /// The nodes from oldest to newest (creation index, then node ID).
    pub fn nodes_by_creation(&self) -> Vec<(&NodeId, &CanvasNode)> {
        let mut nodes: Vec<_> = self.nodes.iter().collect();
        nodes.sort_by_key(|(id, node)| (node.creation, *id));
        nodes
    }

    /// The creation index for the next node on this canvas.
    pub fn next_creation(&self) -> u64 {
        self.nodes
            .values()
            .map(|node| node.creation)
            .max()
            .map_or(1, |newest| newest + 1)
    }

    pub fn arrangement_is_current(
        &self,
        panels: &BTreeMap<PanelId, Panel>,
        entire_canvas: bool,
        changes: &[CanvasRectChange],
    ) -> bool {
        !changes.is_empty()
            && (!entire_canvas
                || (changes.len() == self.nodes.len()
                    && changes
                        .iter()
                        .map(|change| &change.node)
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == changes.len()))
            && changes.iter().all(|change| {
                self.nodes.get(&change.node).is_some_and(|node| {
                    node.rect == change.expected
                        && crate::node_minimum(panels, &node.dock) == change.minimum
                })
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RelationKind {
    Use,
    Context,
    Verify,
    Trigger,
}
pub const MAX_RELATION_LABEL_BYTES: usize = 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Top,
    Right,
    Bottom,
    Left,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Relation {
    pub from: PanelId,
    pub to: PanelId,
    pub kind: RelationKind,
    pub label: Option<String>,
    pub from_side: Option<Side>,
    pub to_side: Option<Side>,
    pub waypoint: Option<Point>,
}

impl Relation {
    /// The relation as stored: a custom label loses surrounding whitespace,
    /// and a blank one is refused (`None` is the default wording).
    pub fn normalized(&self) -> Result<Self, DocumentError> {
        let mut relation = self.clone();
        if let Some(label) = &mut relation.label {
            let trimmed = label.trim();
            if trimmed.is_empty() {
                return Err(DocumentError::InvalidOperation("relation label is blank"));
            }
            if trimmed.len() != label.len() {
                *label = trimmed.to_owned();
            }
        }
        Ok(relation)
    }
}

impl PanelKind {
    /// Whether panels of this kind can be either end of a relation.
    pub fn takes_part_in_relations(self) -> bool {
        matches!(
            self,
            Self::Terminal | Self::Editor | Self::Browser | Self::Review
        )
    }
}

impl Document {
    /// The relation already connecting the two panels in either direction;
    /// choosing the same pair again edits it instead of adding another.
    pub fn relation_between(&self, a: &PanelId, b: &PanelId) -> Option<(&RelationId, &Relation)> {
        self.relations.iter().find(|(_, relation)| {
            (&relation.from == a && &relation.to == b) || (&relation.from == b && &relation.to == a)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeStatus {
    Creating,
    Ready,
    Removing,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Worktree {
    /// Runtime-machine path; the repository service validates native semantics.
    pub path: String,
    pub color: String,
    pub label: Option<String>,
    pub pr_number: Option<u32>,
    pub status: WorktreeStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub panels: BTreeMap<PanelId, Panel>,
    pub windows: BTreeMap<WindowId, Window>,
    pub canvases: BTreeMap<CanvasId, Canvas>,
    pub relations: BTreeMap<RelationId, Relation>,
    pub worktrees: BTreeMap<WorktreeId, Worktree>,
}
impl Default for Document {
    fn default() -> Self {
        Self {
            panels: BTreeMap::new(),
            windows: BTreeMap::from([(WindowId::main(), Window { dock: None })]),
            canvases: BTreeMap::new(),
            relations: BTreeMap::new(),
            worktrees: BTreeMap::new(),
        }
    }
}

/// Derived location, never persisted alongside placement trees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    Window {
        window: WindowId,
        stack: DockId,
        index: usize,
    },
    Canvas {
        canvas: CanvasId,
        node: NodeId,
        stack: DockId,
        index: usize,
    },
}

#[cfg(test)]
mod creation_tests {
    use super::*;

    fn panel(kind: PanelKind, canvas: Option<CanvasId>) -> Panel {
        Panel {
            kind,
            title: String::new(),
            canvas,
            worktree: None,
            fields: BTreeMap::new(),
        }
    }

    #[test]
    fn nodes_order_by_creation_index_not_by_identifier() {
        let canvas = CanvasId::new("canvas").unwrap();
        let mut operations = vec![Operation::CreatePanel {
            id: PanelId::new("canvas-panel").unwrap(),
            panel: panel(PanelKind::Canvas, Some(canvas.clone())),
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("root").unwrap(),
            },
        }];
        for (index, id) in ["z", "m", "a"].into_iter().enumerate() {
            operations.push(Operation::CreatePanel {
                id: PanelId::new(id).unwrap(),
                panel: panel(PanelKind::Surface, None),
                target: PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: NodeId::new(id).unwrap(),
                    stack: DockId::new(id).unwrap(),
                    rect: Rect {
                        x: index as f64 * 300.0,
                        y: 0.0,
                        width: 200.0,
                        height: 100.0,
                    },
                },
            });
        }
        let mut document = Document::default();
        document
            .apply_batch(
                &Batch {
                    operations,
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
        let canvas = &document.canvases[&canvas];
        let ordered: Vec<_> = canvas
            .nodes_by_creation()
            .into_iter()
            .map(|(id, node)| (id.as_str(), node.creation))
            .collect();
        assert_eq!(ordered, [("z", 1), ("m", 2), ("a", 3)]);
        assert_eq!(canvas.next_creation(), 4);
    }

    #[test]
    fn a_stored_node_without_an_index_reads_zero_and_orders_by_identifier() {
        let canvas: Canvas = serde_json::from_value(serde_json::json!({
            "nodes": {
                "b": {"rect": {"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0},
                      "dock": {"kind": "stack", "id": "b", "panels": ["b"]}},
                "a": {"rect": {"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0},
                      "dock": {"kind": "stack", "id": "a", "panels": ["a"]}, "creation": 0}
            }
        }))
        .unwrap();
        let ordered: Vec<_> = canvas
            .nodes_by_creation()
            .into_iter()
            .map(|(id, node)| (id.as_str(), node.creation))
            .collect();
        assert_eq!(ordered, [("a", 0), ("b", 0)]);
        assert_eq!(canvas.next_creation(), 1);
    }
}
