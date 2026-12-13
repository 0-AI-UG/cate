//! Runs the canvas actions of the shared registry from key presses.

use super::{KEYBOARD_CONTEXT, WorkspaceCanvas, ZOOM_STEP, canvas_bounds, tools::CanvasTool};
use crate::native_ui::shortcuts::canvas_action;
use cate_desktop::{CanvasArrangement, CanvasDirection, CanvasViewport};
use cate_model::{
    Canvas, Dock, NodeId, PanelId, PanelKind, Point, Rect, interaction::CanvasAction,
};
use gpui_kit::{Context, KeyContext, KeyDownEvent, Window};
use std::collections::BTreeSet;

/// Screen points one pan key moves the canvas.
const PAN_STEP: f64 = 100.0;

impl WorkspaceCanvas {
    /// Runs the canvas action bound to the key, unless it yields to the
    /// focused terminal, text field or web page.
    pub(super) fn canvas_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(spec) = canvas_action(&event.keystroke, cx) else {
            return false;
        };
        if self.claimed(spec.action, window, cx) {
            cx.stop_propagation();
            return true;
        }
        if self.canvas().is_none()
            || (spec.yields_to_keyboard_owner && self.terminal_focus.is_some())
            || (spec.yields_to_text && text_focused(&window.context_stack()))
        {
            return false;
        }
        if spec.no_repeat && event.is_held {
            cx.stop_propagation();
            return true;
        }
        self.run_canvas_action(spec.action, window, cx);
        cx.stop_propagation();
        true
    }

    /// Runs one canvas action (a key press or the menu bar).
    pub(super) fn run_canvas_action(
        &mut self,
        action: CanvasAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use CanvasAction::*;
        match action {
            ZoomIn => self.zoom_by(ZOOM_STEP, window, cx),
            ZoomOut => self.zoom_by(-ZOOM_STEP, window, cx),
            ZoomReset => self.set_zoom(1.0, window, cx),
            ZoomToFit => {
                self.fit(window);
                cx.notify();
            }
            ZoomToSelection => {
                let selected = self.canvas().and_then(|canvas| {
                    let nodes = canvas
                        .nodes
                        .iter()
                        .filter(|(id, _)| self.selection.contains(*id))
                        .map(|(id, node)| (id.clone(), node.clone()))
                        .collect();
                    canvas_bounds(&cate_model::Canvas { nodes })
                });
                if let Some(bounds) = selected {
                    self.fit_rect(window, bounds);
                    cx.notify();
                }
            }
            FocusNext | FocusPrevious => self.cycle_node(action == FocusNext, window, cx),
            AutoLayout => self.arrange(CanvasArrangement::AutoLayout, window, cx),
            TidyGrid => self.arrange(CanvasArrangement::TidyGrid, window, cx),
            NavigateUp => self.navigate(CanvasDirection::Up, window, cx),
            NavigateDown => self.navigate(CanvasDirection::Down, window, cx),
            NavigateLeft => self.navigate(CanvasDirection::Left, window, cx),
            NavigateRight => self.navigate(CanvasDirection::Right, window, cx),
            PanUp => self.pan(0.0, -PAN_STEP, window, cx),
            PanDown => self.pan(0.0, PAN_STEP, window, cx),
            PanLeft => self.pan(-PAN_STEP, 0.0, window, cx),
            PanRight => self.pan(PAN_STEP, 0.0, window, cx),
            DeleteNode => self.close_selected_panel(window, cx),
            ToggleMinimap => self.toggle_minimap(cx),
            ToggleTool => self.set_tool(self.dock_state.tool.toggled(), cx),
            SelectTool => self.set_tool(CanvasTool::Select, cx),
            HandTool => self.set_tool(CanvasTool::Hand, cx),
            ToggleCanvasToolbar => {
                self.dock_state.toolbar_pinned = !self.dock_state.toolbar_pinned;
                cx.notify();
            }
        }
    }

    /// Legacy `handleCanvasKey`: the canvas's own keys while the canvas
    /// itself (no terminal, text field or rename) has the keyboard. Space
    /// toggles the tool, Escape clears the selection and returns to Select
    /// (without consuming the key), Command-A selects every node,
    /// Delete/Backspace closes the selected nodes' panels after one
    /// question, and Enter activates the one selected node.
    pub(super) fn canvas_plain_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.canvas().is_none()
            || !self.focus.is_focused(window)
            || self.terminal_focus.is_some()
            || self.dock_state.tab_rename.is_some()
        {
            return false;
        }
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        let any = modifiers.platform || modifiers.control || modifiers.alt || modifiers.shift;
        match plain_key(
            &keystroke.key,
            modifiers.platform && !any_but_platform(modifiers),
            any,
        ) {
            Some(PlainKey::ToggleTool) => {
                if !event.is_held {
                    self.set_tool(self.dock_state.tool.toggled(), cx);
                }
            }
            Some(PlainKey::Escape) => {
                self.selection.clear();
                self.set_tool(CanvasTool::Select, cx);
                cx.notify();
                return false;
            }
            Some(PlainKey::SelectAll) => {
                self.selection = self
                    .canvas()
                    .map(|canvas| canvas.nodes.keys().cloned().collect())
                    .unwrap_or_default();
                cx.notify();
            }
            Some(PlainKey::CloseSelection) if !self.selection.is_empty() => {
                let panels = panels_in_selection(self.canvas(), &self.selection);
                self.close(&panels, window, cx);
            }
            Some(PlainKey::Activate) if self.selection.len() == 1 => {
                let node = self.selection.first().cloned();
                let Some(panel) = node.as_ref().and_then(|node| self.shown_panel_of(node)) else {
                    return false;
                };
                match self.document.panels.get(&panel).map(|record| record.kind) {
                    Some(PanelKind::Terminal) if self.terminals.contains_key(&panel) => {
                        self.focus_terminal(&panel, &node, window, cx);
                    }
                    Some(PanelKind::Surface) => {
                        self.dock_state.surface_focus = Some(panel);
                        cx.notify();
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    /// Glides the camera one step, stacking from a running glide's target
    /// so repeated presses do not chase it (legacy `panViewport`).
    fn pan(&mut self, x: f64, y: f64, window: &Window, cx: &mut Context<Self>) {
        let basis = self.glide_basis();
        let (width, height) = self.scene_dimensions(window);
        if let Some(origin) = CanvasViewport::new(basis, self.zoom, width, height)
            .and_then(|viewport| viewport.pan_by(Point { x: -x, y: -y }))
            .and_then(|viewport| viewport.screen_to_canvas(Point { x: 0.0, y: 0.0 }))
        {
            self.glide_to(origin);
            cx.notify();
        }
    }

    /// Moves the camera so `point` is in the middle of the scene.
    pub(super) fn center_camera(&mut self, point: Point, window: &Window) {
        self.center_on(
            Rect {
                x: point.x,
                y: point.y,
                width: 0.0,
                height: 0.0,
            },
            window,
        );
    }

    pub(super) fn center_on(&mut self, rect: Rect, window: &Window) {
        if let Some(origin) = self.centered_origin(rect, window) {
            self.origin = origin;
        }
    }

    /// Glides the camera to centre `rect` (legacy `navigateSelect`).
    pub(super) fn glide_on(&mut self, rect: Rect, window: &Window) {
        if let Some(origin) = self.centered_origin(rect, window) {
            self.glide_to(origin);
        }
    }

    fn centered_origin(&self, rect: Rect, window: &Window) -> Option<Point> {
        let (width, height) = self.scene_dimensions(window);
        let origin = Point {
            x: rect.x + (rect.width - width / self.zoom) / 2.0,
            y: rect.y + (rect.height - height / self.zoom) / 2.0,
        };
        CanvasViewport::new(origin, self.zoom, width, height).map(|_| origin)
    }

    fn navigate(&mut self, direction: CanvasDirection, window: &Window, cx: &mut Context<Self>) {
        let Some(viewport) = self.viewport(window) else {
            return;
        };
        let Some(canvas) = self.canvas() else {
            return;
        };
        let Some(next) = viewport.node_in_direction(
            canvas,
            self.selection.first().filter(|_| self.selection.len() == 1),
            None,
            direction,
        ) else {
            return;
        };
        let next = next.clone();
        let rect = canvas.nodes[&next].rect;
        self.glide_on(rect, window);
        self.select_node(Some(next));
        cx.notify();
    }

    /// Selects the next or previous node in creation order and centers it.
    fn cycle_node(&mut self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvas() else {
            return;
        };
        let ids: Vec<_> = canvas
            .nodes_by_creation()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let current = self
            .selection
            .first()
            .filter(|_| self.selection.len() == 1)
            .and_then(|selected| ids.iter().position(|id| *id == selected));
        let index = match (current, forward) {
            (None, true) => 0,
            (None, false) => ids.len() - 1,
            (Some(index), true) => (index + 1) % ids.len(),
            (Some(index), false) => (index + ids.len() - 1) % ids.len(),
        };
        let next = ids[index].clone();
        let rect = canvas.nodes[&next].rect;
        self.glide_on(rect, window);
        self.select_node(Some(next));
        cx.notify();
    }

    /// Closes the shown tab of the single selected node's first stack.
    /// Delete closes the selected node's shown panel as its tab's × does:
    /// an unsaved Editor or a running terminal asks first.
    fn close_selected_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self
            .selection
            .first()
            .filter(|_| self.selection.len() == 1)
            .and_then(|node| self.shown_panel_of(node))
        else {
            return;
        };
        self.close(&[panel], window, cx);
    }

    /// The shown tab of `node`'s first stack.
    pub(super) fn shown_panel_of(&self, node: &NodeId) -> Option<PanelId> {
        let mut dock = &self.canvas()?.nodes.get(node)?.dock;
        while let Dock::Split { children, .. } = dock {
            dock = &children[0];
        }
        match dock {
            Dock::Stack { id, panels } => self.active_tab(id, panels).cloned(),
            Dock::Split { .. } => None,
        }
    }
}

/// Whether a text field or a web page has the keyboard.
fn text_focused(contexts: &[KeyContext]) -> bool {
    contexts
        .iter()
        .any(|context| context.contains("Input") || context.contains(KEYBOARD_CONTEXT))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlainKey {
    ToggleTool,
    Escape,
    SelectAll,
    CloseSelection,
    Activate,
}

fn panels_in_selection(canvas: Option<&Canvas>, selection: &BTreeSet<NodeId>) -> Vec<PanelId> {
    let mut panels = Vec::new();
    if let Some(canvas) = canvas {
        for id in selection {
            if let Some(node) = canvas.nodes.get(id) {
                super::tab_menu::collect_panels(&node.dock, &mut panels);
            }
        }
    }
    panels
}

fn any_but_platform(modifiers: &gpui_kit::Modifiers) -> bool {
    modifiers.control || modifiers.alt || modifiers.shift
}

/// The legacy raw canvas key `key` names: `command_only` when Command is
/// the only modifier, `any` when any modifier is held.
fn plain_key(key: &str, command_only: bool, any: bool) -> Option<PlainKey> {
    match key {
        "space" if !any => Some(PlainKey::ToggleTool),
        "escape" => Some(PlainKey::Escape),
        "a" if command_only => Some(PlainKey::SelectAll),
        "delete" | "backspace" if !command_only => Some(PlainKey::CloseSelection),
        "enter" if !any => Some(PlainKey::Activate),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_canvas_keys_follow_legacy_modifiers() {
        assert_eq!(plain_key("space", false, false), Some(PlainKey::ToggleTool));
        // Control-Space is the registry's toggle; Shift-Space types.
        assert_eq!(plain_key("space", false, true), None);
        assert_eq!(plain_key("escape", false, true), Some(PlainKey::Escape));
        assert_eq!(plain_key("a", true, true), Some(PlainKey::SelectAll));
        assert_eq!(plain_key("a", false, false), None);
        assert_eq!(
            plain_key("backspace", false, false),
            Some(PlainKey::CloseSelection)
        );
        assert_eq!(
            plain_key("delete", false, true),
            Some(PlainKey::CloseSelection)
        );
        // Command-Backspace is the registry's Delete Focused Panel.
        assert_eq!(plain_key("backspace", true, true), None);
        assert_eq!(plain_key("enter", false, false), Some(PlainKey::Activate));
        assert_eq!(plain_key("enter", true, true), None);
    }

    #[test]
    fn text_fields_and_pages_keep_the_keys_that_yield_to_text() {
        let stack = |names: &[&str]| -> Vec<_> {
            names
                .iter()
                .map(|name| KeyContext::parse(name).unwrap())
                .collect()
        };
        assert!(text_focused(&stack(&["Workspace", "Input"])));
        assert!(text_focused(&stack(&[
            "CateBrowserPanel",
            KEYBOARD_CONTEXT
        ])));
        assert!(!text_focused(&stack(&["Workspace", "CateBrowserPanel"])));
        assert!(!text_focused(&[]));
    }

    #[test]
    fn the_tool_toggles_both_ways() {
        assert_eq!(CanvasTool::Select.toggled(), CanvasTool::Hand);
        assert_eq!(CanvasTool::Hand.toggled(), CanvasTool::Select);
    }
}

#[cfg(test)]
#[path = "phase2_desktop_app_shortcuts.rs"]
mod phase2_desktop_app;
