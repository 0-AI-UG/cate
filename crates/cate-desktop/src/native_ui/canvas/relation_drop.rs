//! A relation grip dropped on empty canvas. Legacy opened a placeholder
//! surface there, linked from the grip's panel; placeholders cannot be
//! related here, so the drop point shows the same panel choices instead.
//! A pick creates that panel where the surface would have gone and the
//! relation to it in one batch (one undo step). Escape or a press elsewhere
//! cancels and creates nothing.

use super::{
    WorkspaceCanvas,
    node_menu::RelationGrip,
    surface_picker::{choice_keys, fresh_panel, id_role},
};
use crate::native_ui::{design::ActiveCateTheme, worker::Request};
use cate_desktop::{CanvasViewport, facing_side, placement_at_connection_end};
use cate_model::{
    CanvasId, DockId, EpochId, NodeId, Operation, PanelDefinition, PanelId, PanelKind,
    PlacementTarget, Point, Rect, Relation, RelationId, RelationKind, SURFACE_DEFINITION, Side,
};
use gpui_kit::{AnyElement, Context, KeyDownEvent, MouseButton, Role, Window, div, prelude::*, px};

/// The open picker of a grip dropped on empty canvas.
pub(super) struct RelationDrop {
    epoch: EpochId,
    canvas: CanvasId,
    source: PanelId,
    /// The source's side facing the drop, where the relation leaves.
    from_side: Side,
    /// The drop in canvas and scene coordinates.
    end: Point,
    at: Point,
    /// The canvas area shown at the drop.
    visible: Option<Rect>,
}

impl WorkspaceCanvas {
    /// A grip released over empty canvas opens the panel picker there.
    pub(super) fn drop_relation_grip_on_canvas(
        &mut self,
        grip: &RelationGrip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let (Some(epoch), Some(canvas)) = (self.editable_epoch().cloned(), self.canvas.clone())
        else {
            return;
        };
        let Some(source) = self.canvas().and_then(|board| board.nodes.get(&grip.node)) else {
            return;
        };
        let at = self.scene_point(window.mouse_position());
        let viewport = self.viewport(window);
        let Some(end) = viewport.and_then(|viewport| viewport.screen_to_canvas(at)) else {
            return;
        };
        let point = Rect {
            x: end.x,
            y: end.y,
            width: 0.0,
            height: 0.0,
        };
        self.dock_state.relation_drop = Some(RelationDrop {
            epoch,
            canvas,
            source: grip.panel.clone(),
            from_side: facing_side(source.rect, point),
            end,
            at,
            visible: viewport.map(CanvasViewport::canvas_bounds),
        });
        self.arrangement_open = false;
        self.terminal_focus = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_relation_drop(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dock_state.relation_drop.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    /// The types the dropped connection can end at: those a surface on this
    /// canvas offers that can take part in a relation.
    fn relation_drop_choices(&self) -> Vec<&'static PanelDefinition> {
        self.creatable(true)
            .into_iter()
            .filter(|definition| definition.kind.takes_part_in_relations())
            .collect()
    }

    /// Creates `definition` where the legacy surface would have opened and
    /// relates the grip's panel to it.
    fn pick_relation_drop(&mut self, definition: &'static PanelDefinition, cx: &mut Context<Self>) {
        let Some(drop) = self.dock_state.relation_drop.take() else {
            return;
        };
        cx.notify();
        if self.editable_epoch() != Some(&drop.epoch) || self.canvas.as_ref() != Some(&drop.canvas)
        {
            return;
        }
        let obstacles: Vec<Rect> = self
            .canvas()
            .map(|canvas| canvas.nodes.values().map(|node| node.rect).collect())
            .unwrap_or_default();
        let (rect, to_side) = placement_at_connection_end(
            drop.end,
            SURFACE_DEFINITION.default_size,
            &obstacles,
            opposite(drop.from_side),
            drop.visible,
        );
        let Some(suffix) = nonce() else {
            return;
        };
        let role = id_role(definition);
        let (Ok(panel), Ok(node), Ok(stack), Ok(relation_id)) = (
            PanelId::new(format!("{role}-{suffix:032x}")),
            NodeId::new(format!("{role}-node-{suffix:032x}")),
            DockId::new(format!("{role}-stack-{suffix:032x}")),
            RelationId::new(format!("relation-{suffix:032x}")),
        ) else {
            return;
        };
        let Some(record) = fresh_panel(definition, self.ready_worktree(&drop.source)) else {
            return;
        };
        let create = Operation::CreatePanel {
            id: panel.clone(),
            panel: record,
            target: PlacementTarget::CanvasNode {
                canvas: drop.canvas,
                node: node.clone(),
                stack,
                rect,
            },
        };
        let relation = Relation {
            from: drop.source,
            to: panel.clone(),
            kind: RelationKind::Context,
            label: None,
            from_side: Some(drop.from_side),
            to_side: Some(to_side),
            waypoint: None,
        };
        let sent = self
            .requests
            .try_send(Request::CreateRelatedPanel {
                folder: self.folder.clone(),
                epoch: drop.epoch,
                create: Box::new(create),
                relation: Box::new((relation_id, relation)),
            })
            .is_ok();
        self.layout_send_failed = !sent;
        if !sent {
            return;
        }
        self.select_node(Some(node));
        if definition.kind == PanelKind::Terminal {
            self.focus_when_opened(panel.clone());
        }
        if definition.kind == PanelKind::Editor {
            self.browse_files_when_opened(panel);
        }
    }

    /// A choice key typed while the picker is open picks that type.
    pub(super) fn relation_drop_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dock_state.relation_drop.is_none() {
            return false;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
            return false;
        }
        let choices = self.relation_drop_choices();
        let keys = choice_keys(choices.iter().map(|definition| definition.label));
        let typed = event.keystroke.key.to_lowercase();
        let Some(index) = keys
            .iter()
            .position(|key| key.is_some_and(|key| typed == key.to_string()))
        else {
            return false;
        };
        self.pick_relation_drop(choices[index], cx);
        cx.stop_propagation();
        true
    }

    /// The picker at the drop point, over a backdrop that cancels it.
    pub(super) fn render_relation_drop(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let drop = self.dock_state.relation_drop.as_ref()?;
        if self.canvas.as_ref() != Some(&drop.canvas) {
            return None;
        }
        let at = drop.at;
        let theme = &cx.cate().app;
        let (border, background) = (theme.border_subtle, theme.surface[1]);
        let list = self.choice_list(
            "relation-drop-choice",
            self.relation_drop_choices(),
            |view, definition, cx| view.pick_relation_drop(definition, cx),
            cx,
        );
        Some(
            div()
                .id("canvas-relation-drop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.close_relation_drop(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|view, _, _, cx| {
                        cx.stop_propagation();
                        view.close_relation_drop(cx);
                    }),
                )
                .child(
                    div()
                        .id("canvas-relation-drop-picker")
                        .role(Role::Dialog)
                        .aria_label("Connect to a new panel")
                        .absolute()
                        .left(px(at.x as f32))
                        .top(px(at.y as f32))
                        .w(px(240.0))
                        .p_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(list),
                )
                .into_any_element(),
        )
    }
}

fn opposite(side: Side) -> Side {
    match side {
        Side::Top => Side::Bottom,
        Side::Right => Side::Left,
        Side::Bottom => Side::Top,
        Side::Left => Side::Right,
    }
}

fn nonce() -> Option<u128> {
    let mut bytes = [0; 16];
    cate_foundation::fill_random(&mut bytes).ok()?;
    Some(u128::from_le_bytes(bytes))
}
