//! Dragging a skill, out of the skills menu or a list on the canvas (Electron
//! `skillDrag`): it lands where it is let go, one dropped on an agent's
//! terminal or an area's way in beside that and connected to it, and one
//! dropped on another skill in its list.

use super::{WorkspaceCanvas, relations::new_relation_id, surface_picker::nonce};
use crate::native_ui::{
    design::{ActiveCateTheme, Glyph, icon, in_window},
    skills::{SkillsIntent, to_add},
};
use cate_desktop::{snap_node_origin, takes_connection};
use cate_model::{
    AreaPort, CanvasId, CanvasItem, CanvasItemId, CanvasSkill, CanvasSkillId, EpochId, NodeId,
    Operation, PanelSize, PlacementSubject, Point, Rect, Relation, RelationEnd,
    canvas::largest_first,
    skills::{SkillState, SkillToInstall, WorkspaceSkill},
};
use gpui_kit::{
    AnyElement, Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PromptLevel, Subscription, Window, canvas, div, prelude::*, px,
};

/// How far the pointer goes, in points, before a press becomes a drag.
const THRESHOLD: f32 = 4.0;
/// An area's way in takes a drop on its whole button.
const PORT: f64 = 20.0;

/// A skill a person picked to use: one of the workspace, or one from the
/// catalog to install first.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PickedSkill {
    /// Its folder.
    pub name: String,
    pub install: Option<SkillToInstall>,
}

impl PickedSkill {
    pub(super) fn of_catalog(skill: &SkillToInstall) -> Self {
        Self {
            name: skill.folder(),
            install: Some(skill.clone()),
        }
    }

    /// One without files is installed again where its source is known.
    pub(super) fn of_workspace(skill: &WorkspaceSkill) -> Self {
        let there = skill.state == SkillState::Installed;
        Self {
            name: skill.name.clone(),
            install: skill.to_install().filter(|_| !there),
        }
    }
}

pub(in super::super) struct SkillDrag {
    epoch: EpochId,
    canvas: CanvasId,
    skill: PickedSkill,
    /// The list on the canvas it is taken out of.
    from: Option<CanvasSkillId>,
    pressed: gpui_kit::Point<Pixels>,
    moved: bool,
    /// Where it would land, and what it would join.
    lands: Option<(Rect, Option<Onto>)>,
    _activation: Subscription,
    _escape: Subscription,
}

/// What a skill is dropped on.
#[derive(Clone, Debug, PartialEq)]
struct Onto {
    end: RelationEnd,
    /// The node that shows a panel.
    node: Option<NodeId>,
}

/// An area's way in, halfway down its left edge.
fn way_in(area: Rect) -> Rect {
    Rect {
        x: area.x - PORT / 2.0,
        y: area.y + (area.height - PORT) / 2.0,
        width: PORT,
        height: PORT,
    }
}

/// Where a skill held by its middle at `at` lands.
fn landing(at: Point, snap: bool) -> Rect {
    let mut rect = CanvasSkill::new_rect(at);
    (rect.x, rect.y) = (at.x - rect.width / 2.0, at.y - rect.height / 2.0);
    snap.then(|| snap_node_origin(rect))
        .flatten()
        .unwrap_or(rect)
}

impl WorkspaceCanvas {
    pub(super) fn begin_skill_drag(
        &mut self,
        skill: PickedSkill,
        from: Option<CanvasSkillId>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(epoch), Some(canvas)) = (self.editable_epoch().cloned(), self.canvas.clone())
        else {
            return;
        };
        if self.gesture_active() {
            return;
        }
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.cancel_skill_drag(cx);
            }
        });
        // Whatever has the keyboard, Escape takes a drag back. Before one
        // starts it is the menu's.
        let view = cx.weak_entity();
        let escape = cx.intercept_keystrokes(move |event, _, cx| {
            if event.keystroke.key == "escape"
                && view
                    .update(cx, |view, cx| view.cancel_skill_drag(cx))
                    .unwrap_or_default()
            {
                cx.stop_propagation();
            }
        });
        self.dock_state.skills.drag = Some(SkillDrag {
            epoch,
            canvas,
            skill,
            from,
            pressed: in_window(event.position, window),
            moved: false,
            lands: None,
            _activation: activation,
            _escape: escape,
        });
        cx.notify();
    }

    /// Whether something was being dragged.
    pub(super) fn cancel_skill_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let drag = self.dock_state.skills.drag.take();
        cx.notify();
        drag.is_some_and(|drag| drag.moved)
    }

    pub(super) fn skill_dragged(&self) -> bool {
        let drag = self.dock_state.skills.drag.as_ref();
        drag.is_some_and(|drag| drag.moved)
    }

    fn skill_onto(&self) -> Option<&Onto> {
        let drag = self.dock_state.skills.drag.as_ref()?;
        drag.lands.as_ref()?.1.as_ref()
    }

    /// The node a dragged skill would be given to.
    pub(super) fn skill_drop_node(&self) -> Option<&NodeId> {
        self.skill_onto()?.node.as_ref()
    }

    /// Whether a dragged skill would join this item.
    pub(super) fn skill_drops_on(&self, item: &CanvasItemId) -> bool {
        let onto = self.skill_onto();
        match (item, onto.map(|onto| &onto.end)) {
            (CanvasItemId::Skill { id }, Some(RelationEnd::Skill { id: onto })) => id == onto,
            (CanvasItemId::Area { id }, Some(RelationEnd::Area { id: onto, .. })) => id == onto,
            _ => false,
        }
    }

    /// The skill item at `at`, except `but`.
    pub(super) fn skill_at(&self, at: Point, but: Option<&CanvasSkillId>) -> Option<CanvasSkillId> {
        let mut skills = self.canvas()?.skills.iter().rev();
        let skill = skills.find(|(id, skill)| Some(*id) != but && skill.rect.holds(at));
        skill.map(|(id, _)| id.clone())
    }

    /// What a skill let go at `at` joins or is given to.
    fn skill_target(&self, at: Point) -> Option<Onto> {
        if let Some(id) = self.skill_at(at, None) {
            let end = RelationEnd::Skill { id };
            return Some(Onto { end, node: None });
        }
        if !self.relations_enabled {
            return None;
        }
        let canvas = self.canvas()?;
        let mut areas = largest_first(&canvas.areas).into_iter().rev();
        if let Some((id, _)) = areas.find(|(_, area)| way_in(area.rect).holds(at)) {
            let (id, port) = (id.clone(), AreaPort::In);
            let end = RelationEnd::Area { id, port };
            return Some(Onto { end, node: None });
        }
        let mut nodes = canvas.nodes_by_creation();
        self.dock_state.node_order.sort(&mut nodes);
        let (node, _) = nodes
            .into_iter()
            .rev()
            .find(|(_, node)| takes_connection(node.rect, at))?;
        let panel = self.shown_panel_of(node)?;
        let takes = self.document.panels.get(&panel)?.kind.takes_prompts();
        takes.then(|| Onto {
            end: panel.into(),
            node: Some(node.clone()),
        })
    }

    fn move_skill_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dock_state.skills.drag.is_none() {
            return;
        }
        let at = event.position;
        let snap = self.snap_to_grid && !event.modifiers.alt;
        let on_canvas =
            self.dock_state.scene.get().contains(&at) && !self.dock_state.flyouts.on_toolbar(at);
        let point = self.canvas_point(at, window).filter(|_| on_canvas);
        let lands = point.map(|at| (landing(at, snap), self.skill_target(at)));
        let Some(drag) = &mut self.dock_state.skills.drag else {
            return;
        };
        let way = at - drag.pressed;
        drag.moved |= way.x.as_f32().hypot(way.y.as_f32()) > THRESHOLD;
        if !drag.moved {
            return;
        }
        drag.lands = lands;
        // The popup it comes from makes way for the canvas.
        if !crate::native_ui::design::menu_covers(at, window, cx) {
            self.close_flyout(window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn finish_skill_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.dock_state.skills.drag.take() else {
            return;
        };
        cx.notify();
        if !drag.moved {
            return;
        }
        // The release is no click on what is there.
        cx.stop_propagation();
        self.close_flyout(window, cx);
        if self.editable_epoch() != Some(&drag.epoch) || self.canvas.as_ref() != Some(&drag.canvas)
        {
            return;
        }
        if let Some((rect, onto)) = drag.lands {
            let onto = onto.map(|onto| onto.end);
            self.drop_skill(drag.skill, drag.from.as_ref(), rect, onto, window, cx);
        }
    }

    /// Puts a skill on the canvas in one edit, and installs it first where
    /// that is needed.
    fn drop_skill(
        &mut self,
        skill: PickedSkill,
        from: Option<&CanvasSkillId>,
        rect: Rect,
        onto: Option<RelationEnd>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(wanted) = &skill.install {
            match to_add(&self.dock_state.skills.screen, wanted) {
                Ok(Some(wanted)) => self.ask_skills(SkillsIntent::Install(wanted)),
                Ok(None) => {}
                Err(taken) => {
                    drop(window.prompt(PromptLevel::Critical, &taken, None, &["OK"], cx));
                    return;
                }
            }
        }
        if let Some(edit) = self.skill_edit(&skill.name, from, rect, onto) {
            self.submit_items(edit);
        }
    }

    fn skill_edit(
        &self,
        name: &str,
        from: Option<&CanvasSkillId>,
        rect: Rect,
        onto: Option<RelationEnd>,
    ) -> Option<Vec<Operation>> {
        let canvas = self.canvas.clone()?;
        let taken = from.and_then(|from| self.document.take_skill_out(from, name));
        let mut edit: Vec<_> = taken.into_iter().collect();
        if let Some(RelationEnd::Skill { id: into }) = &onto {
            // Back where it came from.
            if Some(into) == from {
                return None;
            }
            edit.extend(self.document.add_skill_names(into, &[name.to_owned()]));
            return Some(edit);
        }
        let id = CanvasSkillId::new(format!("skill-{:032x}", nonce()?)).ok()?;
        let mut skill = CanvasSkill {
            rect,
            names: vec![name.to_owned()],
        };
        let line = match onto {
            Some(to) => {
                let size = PanelSize {
                    width: rect.width,
                    height: rect.height,
                };
                let origins = [to.clone()];
                let subject = PlacementSubject::Brief;
                let spot = self.document.spot_for(&canvas, subject, size, &origins);
                skill.rect = spot.rect;
                edit.extend(self.document.growth_changes(&canvas, &spot.grows));
                Some(Operation::AddRelation {
                    id: new_relation_id()?,
                    relation: Relation {
                        from: RelationEnd::Skill { id: id.clone() },
                        to,
                        from_side: None,
                        to_side: None,
                        waypoint: None,
                    },
                })
            }
            None => None,
        };
        edit.push(Operation::AddItem {
            canvas,
            item: CanvasItem::Skill { id, skill },
        });
        edit.extend(line);
        Some(edit)
    }

    /// Follows a drag wherever the pointer goes, until its release. It
    /// listens all along: a release can come before the press is drawn.
    pub(super) fn skill_drag_capture(&self, cx: &Context<Self>) -> AnyElement {
        let follow = cx.listener(Self::move_skill_drag);
        let release = cx.listener(|view, _: &MouseUpEvent, window, cx| {
            view.finish_skill_drag(window, cx);
        });
        let capture = canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        follow(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        release(event, window, cx);
                    }
                });
            },
        );
        capture.absolute().into_any_element()
    }

    /// The outline of what will land, on the canvas and at its scale.
    pub(super) fn render_skill_drag(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let drag = self.dock_state.skills.drag.as_ref()?;
        let (rect, _) = drag.lands.as_ref().filter(|_| drag.moved)?;
        let theme = &cx.cate().app;
        let ghost = div()
            .id("skill-drag-ghost")
            .role(gpui_kit::Role::Label)
            .aria_label(format!("Dragging {}", drag.skill.name))
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.width as f32))
            .h(px(rect.height as f32))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(13.0))
            .rounded(px(super::node_dock::NODE_RADIUS))
            .border_1()
            .border_color(theme.accent)
            .bg(theme.accent.opacity(0.12))
            .shadow_lg()
            .text_size(px(13.0))
            .text_color(theme.text_primary)
            .child(
                icon(Glyph::Puzzle)
                    .size(px(14.0))
                    .text_color(theme.text_muted),
            )
            .child(div().min_w_0().truncate().child(drag.skill.name.clone()));
        Some(self.in_world([ghost.into_any_element()]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_is_held_by_its_middle_and_lands_on_the_grid() {
        let at = Point { x: 507.0, y: 313.0 };
        let free = landing(at, false);
        assert_eq!((free.x, free.y), (387.0, 293.0));
        assert_eq!((free.width, free.height), (240.0, 40.0));
        let snapped = landing(at, true);
        assert_eq!(snap_node_origin(free), Some(snapped));
    }

    #[test]
    fn an_areas_way_in_is_halfway_down_its_left_edge() {
        let port = way_in(Rect {
            x: 100.0,
            y: 0.0,
            width: 800.0,
            height: 400.0,
        });
        assert!(port.holds(Point { x: 95.0, y: 205.0 }));
        assert!(!port.holds(Point { x: 95.0, y: 230.0 }));
        assert!(!port.holds(Point { x: 890.0, y: 200.0 }));
    }
}
