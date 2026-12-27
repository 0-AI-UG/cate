//! What a new panel is, and where it goes when nobody picks a spot: one rule
//! for every client and the `cate` API.

use super::{
    CanvasId, DockId, Document, NodeId, Panel, PanelId, PanelKind, Placement, PlacementTarget,
    Rect, WindowId, WorktreeId, WorktreeStatus,
};
use crate::PanelDefinition;
use std::collections::BTreeSet;

/// The ids a new panel may need, from one random number.
pub struct NewPanelIds {
    pub panel: PanelId,
    pub node: NodeId,
    pub stack: DockId,
    pub canvas: CanvasId,
}

impl NewPanelIds {
    pub fn new(definition: &PanelDefinition, nonce: u128) -> Self {
        // The label in lowercase with every character an ID cannot hold as a
        // hyphen: "Open a surface" becomes "open-a-surface".
        let role: String = definition
            .label
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let id = |of: &str| format!("{role}{of}-{nonce:032x}");
        Self {
            panel: PanelId::new(id("")).expect("valid panel id"),
            node: NodeId::new(id("-node")).expect("valid node id"),
            stack: DockId::new(id("-stack")).expect("valid dock id"),
            canvas: CanvasId::new(format!("canvas-{nonce:032x}")).expect("valid canvas id"),
        }
    }
}

impl Document {
    /// Terminals are numbered, so that a command can address one of them:
    /// "Terminal N", one past the highest there is.
    pub fn terminal_title(&self) -> String {
        let base = crate::TERMINAL_DEFINITION.default_title;
        let last = self
            .panels
            .values()
            .filter(|panel| panel.kind == PanelKind::Terminal)
            .filter_map(|panel| {
                let number = panel.title.strip_prefix(base)?.strip_prefix(' ')?;
                number.trim_start().parse::<u32>().ok()
            })
            .max()
            .unwrap_or_default();
        format!("{base} {}", last.saturating_add(1))
    }

    /// A fresh record of `definition`: no state of its own, `canvas` for a
    /// canvas panel, and `worktree` for types that run in a checkout.
    pub fn new_panel(
        &self,
        definition: &PanelDefinition,
        worktree: Option<WorktreeId>,
        canvas: CanvasId,
    ) -> Panel {
        Panel {
            kind: definition.kind,
            title: match definition.kind {
                PanelKind::Terminal => self.terminal_title(),
                _ => definition.default_title.into(),
            },
            canvas: (definition.kind == PanelKind::Canvas).then_some(canvas),
            worktree: worktree.filter(|_| definition.holds_worktree()),
            fields: Default::default(),
        }
    }

    /// The ready worktree of the bound area a node at `rect` lands in.
    pub fn ready_area_worktree(&self, canvas: &CanvasId, rect: Rect) -> Option<WorktreeId> {
        let id = self.area_worktree_at(canvas, rect)?;
        let ready = self.worktrees.get(id)?.status == WorktreeStatus::Ready;
        ready.then(|| id.clone())
    }

    /// The panel showing `canvas`.
    pub fn canvas_panel(&self, canvas: &CanvasId) -> Option<&PanelId> {
        let mut panels = self.panels.iter();
        panels.find_map(|(id, record)| (record.canvas.as_ref() == Some(canvas)).then_some(id))
    }

    /// Where a panel that goes into a window opens: right after `near`, or
    /// after the canvas panel showing the canvas `near` is on, else last in
    /// the main window.
    pub fn window_target(&self, near: Option<&PanelId>) -> PlacementTarget {
        let beside = near.and_then(|near| {
            let placements = self.placements().ok()?;
            let near = match placements.get(near)? {
                Placement::Window { .. } => near,
                Placement::Canvas { canvas, .. } => self.canvas_panel(canvas)?,
            };
            match placements.get(near)? {
                Placement::Window { window, .. } => {
                    Some(PlacementTarget::after(window.clone(), near.clone()))
                }
                Placement::Canvas { .. } => None,
            }
        });
        beside.unwrap_or_else(|| PlacementTarget::window(WindowId::main()))
    }

    /// `panels` and all that closes with them: the panels on their canvases.
    pub fn closing_set(&self, panels: &[PanelId]) -> BTreeSet<PanelId> {
        let mut closing = BTreeSet::new();
        for id in panels {
            let Some(panel) = self.panels.get(id) else {
                continue;
            };
            closing.insert(id.clone());
            let canvas = panel.canvas.as_ref().and_then(|id| self.canvases.get(id));
            for node in canvas.into_iter().flat_map(|canvas| canvas.nodes.values()) {
                let on = self.panels.keys();
                closing.extend(on.filter(|id| node.dock.stack_of(id).is_some()).cloned());
            }
        }
        closing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Batch, CANVAS_DEFINITION, Operation, TERMINAL_DEFINITION};

    #[test]
    fn terminals_are_numbered_and_a_canvas_takes_its_panels_along() {
        let mut document = Document::default();
        let canvas = NewPanelIds::new(&CANVAS_DEFINITION, 1);
        let terminal = NewPanelIds::new(&TERMINAL_DEFINITION, 2);
        assert_eq!(terminal.node.as_str().len(), "terminal-node-".len() + 32);
        let apply = |document: &mut Document, operation| {
            let batch = Batch {
                operations: vec![operation],
                discard: Default::default(),
            };
            document.apply_batch(&batch, |_| Ok(())).unwrap();
        };
        let record = document.new_panel(&CANVAS_DEFINITION, None, canvas.canvas.clone());
        let target = document.window_target(None);
        apply(
            &mut document,
            Operation::CreatePanel {
                id: canvas.panel.clone(),
                panel: record,
                target,
            },
        );
        let record = document.new_panel(&TERMINAL_DEFINITION, None, terminal.canvas);
        assert_eq!(
            (record.title.as_str(), &record.canvas),
            ("Terminal 1", &None)
        );
        apply(
            &mut document,
            Operation::CreatePanel {
                id: terminal.panel.clone(),
                panel: record,
                target: PlacementTarget::CanvasNode {
                    canvas: canvas.canvas.clone(),
                    node: terminal.node,
                    stack: terminal.stack,
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 540.0,
                        height: 500.0,
                    },
                },
            },
        );
        assert_eq!(document.terminal_title(), "Terminal 2");
        assert_eq!(
            document.closing_set(std::slice::from_ref(&canvas.panel)),
            BTreeSet::from([canvas.panel.clone(), terminal.panel.clone()])
        );
        assert_eq!(
            document.window_target(Some(&terminal.panel)),
            PlacementTarget::after(WindowId::main(), canvas.panel)
        );
    }
}
