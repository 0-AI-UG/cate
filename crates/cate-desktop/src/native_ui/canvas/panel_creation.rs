use super::{WorkspaceCanvas, dropped_files::DroppedAt, placement_picker::Spot};
use cate_model::{
    Dock, DockId, NodeId, Operation, Panel, PanelDefinition, PanelId, PanelKind, PlacementTarget,
    Point, Rect, WindowId, WorktreeId, WorktreeStatus, canvas::PlacementPlan,
};
use gpui_kit::{Context, Window};
use std::collections::BTreeMap;

impl WorkspaceCanvas {
    /// Creates a panel of `definition`: on the shown canvas where a
    /// new-panel button was dropped, else at the spot the placement picker
    /// lets the person choose (or the planned spot when there is no choice),
    /// else as a tab of the main window.
    pub(super) fn create_panel(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        submit: impl FnOnce(&Self, Operation) -> bool + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A new-panel button dragged onto the canvas places the panel there.
        let spot = match (
            self.dock_state.dropped_at.take(),
            self.dock_state.place_at.take(),
        ) {
            (Some(DroppedAt::Canvas(rect)), _) => Some(Spot::Centered(rect)),
            (Some(DroppedAt::Dock), _) => None,
            (None, Some(center)) => Some(Spot::Dropped(center)),
            (None, None) => match self.plan_new_node(definition, window) {
                None => None,
                Some(PlacementPlan::Place(rect)) => Some(Spot::Placed(rect)),
                Some(PlacementPlan::Pick(candidates)) => {
                    self.begin_placement(
                        definition,
                        fields,
                        Box::new(submit),
                        candidates,
                        window,
                        cx,
                    );
                    return true;
                }
            },
        };
        self.place_panel(definition, fields, submit, spot, window, cx)
    }

    /// Creates the panel at `spot` on the shown canvas, or in the main
    /// window without one.
    pub(super) fn place_panel(
        &mut self,
        definition: &'static PanelDefinition,
        fields: BTreeMap<String, serde_json::Value>,
        submit: impl FnOnce(&Self, Operation) -> bool,
        spot: Option<Spot>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let role = super::surface_picker::id_role(definition);
        let mut nonce = [0; 16];
        if cate_foundation::fill_random(&mut nonce).is_err() {
            return false;
        }
        let suffix = u128::from_le_bytes(nonce);
        let id = PanelId::new(format!("{role}-{suffix:032x}")).expect("valid panel id");
        let stack = DockId::new(format!("{role}-stack-{suffix:032x}")).expect("valid dock id");
        let mut focus = None;
        let target = if let Some(canvas_id) = self.canvas.clone()
            && let Some(spot) = spot
        {
            let node = NodeId::new(format!("{role}-node-{suffix:032x}")).expect("valid node id");
            let size = definition.default_size;
            let (rect, camera) = match spot {
                Spot::Dropped(center) => (
                    Rect {
                        x: center.x - size.width / 2.0,
                        y: center.y - size.height / 2.0,
                        width: size.width,
                        height: size.height,
                    },
                    Camera::Stay,
                ),
                Spot::Placed(rect) => (rect, Camera::Frame),
                Spot::Centered(rect) => (rect, Camera::Center),
            };
            if !rect.is_valid() {
                return false;
            }
            focus = Some((node.clone(), rect, camera));
            PlacementTarget::CanvasNode {
                canvas: canvas_id,
                node,
                stack,
                rect,
            }
        } else {
            let window = WindowId::main();
            match self
                .document
                .windows
                .get(&window)
                .and_then(|window| window.dock.as_ref())
            {
                Some(dock) => {
                    let (stack, index) = first_stack(dock);
                    PlacementTarget::Tab { stack, index }
                }
                None => PlacementTarget::Window { window, stack },
            }
        };
        let sent = submit(
            self,
            Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: definition.kind,
                    title: definition.default_title.into(),
                    canvas: None,
                    // Terminals (and agents) start in the current checkout.
                    worktree: (definition.kind == PanelKind::Terminal)
                        .then(|| {
                            self.dock_state
                                .spawn_worktree
                                .clone()
                                .unwrap_or_else(|| self.inherited_worktree())
                        })
                        .flatten(),
                    fields,
                },
                target,
            },
        );
        if sent && definition.kind == PanelKind::Terminal {
            self.focus_when_opened(id);
        }
        if sent && let Some((node, rect, camera)) = focus {
            self.terminal_focus = None;
            self.select_node(Some(node));
            cx.notify();
            let (width, height) = self.scene_dimensions(window);
            match camera {
                Camera::Stay => return sent,
                // Legacy `focusAndCenter`: the zoom stays.
                Camera::Center => {
                    self.origin = Point {
                        x: rect.x + (rect.width - width / self.zoom) / 2.0,
                        y: rect.y + (rect.height - height / self.zoom) / 2.0,
                    };
                    self.fitted = true;
                    return sent;
                }
                Camera::Frame => {}
            }
            let margin = 2.0 * super::MARGIN;
            let zoom = ((width - margin).max(1.0) / rect.width)
                .min((height - margin).max(1.0) / rect.height)
                .clamp(super::MIN_ZOOM, 1.0);
            self.origin = Point {
                x: rect.x + (rect.width - width / zoom) / 2.0,
                y: rect.y + (rect.height - height / zoom) / 2.0,
            };
            self.zoom = zoom;
            self.fitted = true;
        }
        sent
    }
}

impl WorkspaceCanvas {
    /// The checkout a new panel works in, like legacy: the worktree of the
    /// selected node's shown panel, while that checkout is ready.
    fn inherited_worktree(&self) -> Option<WorktreeId> {
        let [node] = self.selection.iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        let mut shown = Vec::new();
        self.active_panels(&self.canvas()?.nodes.get(node)?.dock, &mut shown);
        shown
            .into_iter()
            .find_map(|panel| self.ready_worktree(panel))
    }

    /// The checkout `panel` works in, while that checkout is ready.
    pub(super) fn ready_worktree(&self, panel: &PanelId) -> Option<WorktreeId> {
        let id = self.document.panels.get(panel)?.worktree.as_ref()?;
        (self.document.worktrees.get(id)?.status == WorktreeStatus::Ready).then(|| id.clone())
    }
}

/// How the camera follows a created node.
enum Camera {
    /// It stays where the person dropped the node.
    Stay,
    /// It frames the node.
    Frame,
    /// It centres the node at the current zoom.
    Center,
}

fn first_stack(dock: &Dock) -> (DockId, usize) {
    match dock {
        Dock::Stack { id, panels } => (id.clone(), panels.len()),
        Dock::Split { children, .. } => first_stack(&children[0]),
    }
}
