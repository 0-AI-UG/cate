use super::{operations::without_panels, *};
use std::collections::BTreeSet;

const MAX_MOVED_PANELS: usize = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PlacementRootChange {
    Window {
        window: WindowId,
        expected: Option<Dock>,
        replacement: Option<Dock>,
    },
    Canvas {
        canvas: CanvasId,
        node: NodeId,
        expected: Option<CanvasNode>,
        replacement: Option<CanvasNode>,
    },
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Root {
    Window(WindowId),
    Canvas(CanvasId, NodeId),
}

impl From<&Placement> for Root {
    fn from(placement: &Placement) -> Self {
        match placement {
            Placement::Window { window, .. } => Self::Window(window.clone()),
            Placement::Canvas { canvas, node, .. } => Self::Canvas(canvas.clone(), node.clone()),
        }
    }
}

impl PlacementRootChange {
    pub(super) fn capture(root: Root, before: &Document, after: &Document) -> Self {
        match root {
            Root::Window(window) => Self::Window {
                expected: after.window_dock(&window).cloned(),
                replacement: before.window_dock(&window).cloned(),
                window,
            },
            Root::Canvas(canvas, node) => Self::Canvas {
                expected: after.canvas_node(&canvas, &node).cloned(),
                replacement: before.canvas_node(&canvas, &node).cloned(),
                canvas,
                node,
            },
        }
    }

    pub(super) fn reversed(mut self) -> Self {
        match &mut self {
            Self::Window {
                expected,
                replacement,
                ..
            } => std::mem::swap(expected, replacement),
            Self::Canvas {
                expected,
                replacement,
                ..
            } => std::mem::swap(expected, replacement),
        }
        self
    }

    pub(super) fn root(&self) -> Root {
        match self {
            Self::Window { window, .. } => Root::Window(window.clone()),
            Self::Canvas { canvas, node, .. } => Root::Canvas(canvas.clone(), node.clone()),
        }
    }

    pub(super) fn docks(&self) -> (Option<&Dock>, Option<&Dock>) {
        match self {
            Self::Window {
                expected,
                replacement,
                ..
            } => (expected.as_ref(), replacement.as_ref()),
            Self::Canvas {
                expected,
                replacement,
                ..
            } => (
                expected.as_ref().map(|node| &node.dock),
                replacement.as_ref().map(|node| &node.dock),
            ),
        }
    }

    pub(super) fn matches(&self, current: &Document) -> bool {
        match self {
            Self::Window {
                window, expected, ..
            } => current.window_dock(window) == expected.as_ref(),
            Self::Canvas {
                canvas,
                node,
                expected,
                replacement,
            } => {
                let Some(canvas) = current.canvases.get(canvas) else {
                    return false;
                };
                match (canvas.nodes.get(node), expected) {
                    (Some(current), Some(expected)) if replacement.is_some() => {
                        current.dock == expected.dock
                    }
                    (current, expected) => current == expected.as_ref(),
                }
            }
        }
    }

    pub(super) fn restore(&self, document: &mut Document) {
        match self {
            Self::Window {
                window,
                replacement,
                ..
            } => {
                if replacement.is_some() || *window == WindowId::main() {
                    document.windows.insert(
                        window.clone(),
                        Window {
                            dock: replacement.clone(),
                        },
                    );
                } else {
                    document.windows.remove(window);
                }
            }
            Self::Canvas {
                canvas,
                node,
                replacement,
                ..
            } => {
                let nodes = &mut document
                    .canvases
                    .get_mut(canvas)
                    .expect("matched canvas")
                    .nodes;
                if let Some(mut replacement) = replacement.clone() {
                    if let Some(current) = nodes.get(node) {
                        replacement.rect = current.rect;
                    }
                    nodes.insert(node.clone(), replacement);
                } else {
                    nodes.remove(node);
                }
            }
        }
    }
}

impl Document {
    pub fn panel_placement_inverse(&self, before: &Self, id: &PanelId) -> Option<Operation> {
        self.panel_placements_inverse(before, &BTreeSet::from([id.clone()]))
    }

    pub fn panel_placements_inverse(
        &self,
        before: &Self,
        panels: &BTreeSet<PanelId>,
    ) -> Option<Operation> {
        if panels.is_empty() || panels.len() > MAX_MOVED_PANELS {
            return None;
        }
        let old = before.placements().ok()?;
        let new = self.placements().ok()?;
        let mut affected = BTreeSet::new();
        for id in panels {
            affected.insert(Root::from(old.get(id)?));
            affected.insert(Root::from(new.get(id)?));
        }
        let mut roots = Vec::new();
        let mut changed = BTreeSet::new();
        for root in affected {
            let change = PlacementRootChange::capture(root.clone(), before, self);
            let (expected, replacement) = change.docks();
            if expected != replacement {
                changed.insert(root);
                roots.push(change);
            }
        }
        let selected: BTreeSet<_> = panels
            .iter()
            .filter(|id| {
                changed.contains(&Root::from(&old[*id])) && changed.contains(&Root::from(&new[*id]))
            })
            .cloned()
            .collect();
        match selected.len() {
            0 => None,
            1 => Some(Operation::ComparePanelPlacement {
                id: selected.into_iter().next()?,
                roots,
            }),
            _ => Some(Operation::ComparePanelPlacements {
                panels: selected,
                roots,
            }),
        }
    }

    fn window_dock(&self, window: &WindowId) -> Option<&Dock> {
        self.windows.get(window)?.dock.as_ref()
    }

    fn canvas_node(&self, canvas: &CanvasId, node: &NodeId) -> Option<&CanvasNode> {
        self.canvases.get(canvas)?.nodes.get(node)
    }

    pub(super) fn compare_placements(
        &mut self,
        panels: &BTreeSet<PanelId>,
        roots: &[PlacementRootChange],
    ) -> Result<(), DocumentError> {
        let invalid = || DocumentError::InvalidOperation("invalid conditional panel placement");
        if !(1..=MAX_MOVED_PANELS).contains(&panels.len())
            || roots.is_empty()
            || roots.len() > panels.len() * 2
        {
            return Err(invalid());
        }
        let affected: BTreeSet<_> = roots.iter().map(PlacementRootChange::root).collect();
        if affected.len() != roots.len() {
            return Err(invalid());
        }
        if panels.iter().any(|id| !self.panels.contains_key(id))
            || roots.iter().any(|root| !root.matches(self))
        {
            return Ok(());
        }
        let current = self.placements()?;
        let mut candidate = self.clone();
        for root in roots {
            root.restore(&mut candidate);
        }
        // A stale restoration may now collide with a reused dock or node ID.
        let Ok(next) = candidate.placements() else {
            return Ok(());
        };
        if panels.iter().any(|id| {
            !affected.contains(&Root::from(&current[id]))
                || !affected.contains(&Root::from(&next[id]))
        }) {
            return Err(invalid());
        }
        let selected = |id: &PanelId| panels.contains(id);
        for root in roots {
            let (expected, replacement) = root.docks();
            let old = expected
                .cloned()
                .and_then(|dock| without_panels(dock, &selected));
            let new = replacement
                .cloned()
                .and_then(|dock| without_panels(dock, &selected));
            if (old.as_ref() == expected && new.as_ref() == replacement)
                || !same_dock(old.as_ref(), new.as_ref())
            {
                return Err(invalid());
            }
        }
        *self = candidate;
        Ok(())
    }
}

// Removing a child renormalizes the remaining weights. Equivalent splits can
// differ by floating-point roundoff after the forward move and its inverse.
pub(super) fn same_dock(left: Option<&Dock>, right: Option<&Dock>) -> bool {
    match (left, right) {
        (
            Some(Dock::Split {
                id: a,
                axis: axis_a,
                ratios: weights_a,
                children: children_a,
            }),
            Some(Dock::Split {
                id: b,
                axis: axis_b,
                ratios: weights_b,
                children: children_b,
            }),
        ) => {
            a == b
                && axis_a == axis_b
                && children_a.len() == children_b.len()
                && weights_a
                    .iter()
                    .zip(weights_b)
                    .all(|(a, b)| (a - b).abs() <= 1e-9)
                && children_a
                    .iter()
                    .zip(children_b)
                    .all(|(a, b)| same_dock(Some(a), Some(b)))
        }
        _ => left == right,
    }
}
