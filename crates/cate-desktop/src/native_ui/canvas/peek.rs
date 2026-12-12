//! Shows a panel for the moment a pointer rests on its sidebar thread
//! (legacy `peekPanel`): its tabs show and the canvas glides to its node,
//! without selecting it or taking the keyboard. Ending the peek puts all of
//! it back; a reveal meanwhile keeps it.

use super::{WorkspaceCanvas, reveal::RevealPlan};
use cate_model::{CanvasId, DockId, NodeId, PanelId, Point};
use gpui_kit::{Context, Window};
use std::collections::{BTreeMap, BTreeSet};

type Tabs = BTreeMap<DockId, PanelId>;

pub(super) struct Peek {
    pub(super) panel: PanelId,
    pub node: Option<NodeId>,
    /// What the changed stacks showed, in the order they changed.
    tabs: Vec<(DockId, Option<PanelId>)>,
    before: Before,
    camera: Option<CanvasCamera>,
}

/// What showing another canvas clears.
#[derive(Clone)]
struct Before {
    canvas: Option<CanvasId>,
    selection: BTreeSet<NodeId>,
    revealed: Option<(NodeId, PanelId)>,
    terminal_focus: Option<PanelId>,
}

/// Where a canvas stood before a peek moved it.
struct CanvasCamera {
    canvas: CanvasId,
    origin: Point,
    fitted: bool,
}

pub(in crate::native_ui) struct PeekReturn {
    tabs: Tabs,
    before: Before,
    origin: Point,
    zoom: f64,
    fitted: bool,
}

/// Shows `tabs` and returns what their stacks showed.
fn show_tabs(active: &mut Tabs, tabs: &[(DockId, PanelId)]) -> Vec<(DockId, Option<PanelId>)> {
    let mut changed = Vec::new();
    for (stack, panel) in tabs {
        if active.get(stack) != Some(panel) {
            let shown = active.insert(stack.clone(), panel.clone());
            changed.push((stack.clone(), shown));
        }
    }
    changed
}

fn restore_tabs(active: &mut Tabs, changed: &[(DockId, Option<PanelId>)]) {
    for (stack, panel) in changed.iter().rev() {
        match panel {
            Some(panel) => active.insert(stack.clone(), panel.clone()),
            None => active.remove(stack),
        };
    }
}

impl WorkspaceCanvas {
    /// Captures the origin before another workspace replaces this view.
    pub(in crate::native_ui) fn record_peek_return(
        &mut self,
        cx: &mut Context<Self>,
    ) -> PeekReturn {
        if let Some(peek) = self.dock_state.peek.take() {
            self.put_back(peek, false);
            cx.notify();
        }
        PeekReturn {
            tabs: self.active_tabs.clone(),
            before: Before {
                canvas: self.canvas.clone(),
                selection: self.selection.clone(),
                revealed: self.dock_state.revealed.clone(),
                terminal_focus: self.terminal_focus.clone(),
            },
            origin: self.origin,
            zoom: self.zoom,
            fitted: self.fitted,
        }
    }

    pub(in crate::native_ui) fn restore_peek_return(&mut self, saved: PeekReturn) {
        self.active_tabs = saved.tabs;
        if saved
            .before
            .canvas
            .as_ref()
            .is_none_or(|id| self.document.canvases.contains_key(id))
        {
            self.show_peeked_canvas(saved.before.canvas);
            self.selection = saved.before.selection;
            self.dock_state.revealed = saved.before.revealed;
            self.terminal_focus = saved.before.terminal_focus;
            self.origin = saved.origin;
            self.zoom = saved.zoom;
            self.fitted = saved.fitted;
        }
        self.reconcile_selection();
    }

    pub(super) fn peek_with_plan(&mut self, panel: &PanelId, plan: RevealPlan, window: &Window) {
        let target = plan.node.as_ref().map(|(canvas, ..)| canvas);
        let (before, camera) = match self.dock_state.peek.take() {
            // The next node of the same canvas: straight there.
            Some(peek)
                if target.is_some()
                    && peek.camera.as_ref().map(|camera| &camera.canvas) == target =>
            {
                restore_tabs(&mut self.active_tabs, &peek.tabs);
                (peek.before, peek.camera)
            }
            Some(peek) => {
                let before = peek.before.clone();
                self.put_back(peek, false);
                (before, None)
            }
            None => (
                Before {
                    canvas: self.canvas.clone(),
                    selection: self.selection.clone(),
                    revealed: self.dock_state.revealed.clone(),
                    terminal_focus: self.terminal_focus.clone(),
                },
                None,
            ),
        };
        let tabs = show_tabs(&mut self.active_tabs, &plan.tabs);
        let mut peek = Peek {
            panel: panel.clone(),
            node: None,
            tabs,
            before,
            camera,
        };
        if let Some((canvas, node, rect)) = plan.node {
            self.show_peeked_canvas(Some(canvas.clone()));
            peek.node = Some(node);
            peek.camera.get_or_insert(CanvasCamera {
                canvas,
                origin: self.glide_basis(),
                fitted: self.fitted,
            });
            if self.fitted {
                self.glide_on(rect, window);
            } else {
                // A canvas not viewed yet has no place to glide from.
                self.center_on(rect, window);
                self.fitted = true;
            }
        }
        self.dock_state.peek = Some(peek);
    }

    pub(in crate::native_ui) fn end_peek(&mut self, cx: &mut Context<Self>) {
        if let Some(peek) = self.dock_state.peek.take() {
            self.put_back(peek, true);
            cx.notify();
        }
    }

    fn put_back(&mut self, peek: Peek, glide: bool) {
        // A canvas whose own tab goes away cannot glide back.
        let stays = peek.before.canvas == self.canvas
            && self
                .canvas_host_stack()
                .is_none_or(|(host, _)| peek.tabs.iter().all(|(stack, _)| *stack != host));
        if let Some(camera) = peek.camera
            && self.canvas.as_ref() == Some(&camera.canvas)
        {
            if glide && stays && camera.fitted {
                self.glide_to(camera.origin);
            } else {
                self.stop_camera();
                self.origin = camera.origin;
                self.fitted = camera.fitted;
            }
        }
        restore_tabs(&mut self.active_tabs, &peek.tabs);
        let before = peek.before;
        if before.canvas != self.canvas
            && before
                .canvas
                .as_ref()
                .is_none_or(|canvas| self.document.canvases.contains_key(canvas))
        {
            self.show_peeked_canvas(before.canvas);
            self.selection = before.selection;
            self.dock_state.revealed = before.revealed;
            self.terminal_focus = before.terminal_focus;
        }
    }

    fn show_peeked_canvas(&mut self, canvas: Option<CanvasId>) {
        if self.canvas != canvas {
            self.stop_camera();
        }
        self.select_canvas(canvas.clone());
        // The tabs are already as they should be.
        self.dock_state.shown_canvas = canvas;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ending_a_peek_shows_the_tabs_from_before() {
        let dock = |name: &str| DockId::new(name).unwrap();
        let panel = |name: &str| PanelId::new(name).unwrap();
        let before: Tabs = [
            (dock("main"), panel("editor")),
            (dock("other"), panel("notes")),
        ]
        .into();
        let mut active = before.clone();
        let changed = show_tabs(
            &mut active,
            &[
                (dock("node"), panel("agent")),
                (dock("main"), panel("canvas")),
                (dock("other"), panel("notes")),
            ],
        );
        assert_eq!(active[&dock("node")], panel("agent"));
        assert_eq!(active[&dock("main")], panel("canvas"));
        // Only the stacks that showed something else are put back.
        assert_eq!(changed.len(), 2);
        restore_tabs(&mut active, &changed);
        assert_eq!(active, before);
    }
}
