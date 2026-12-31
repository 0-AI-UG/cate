//! Over a terminal that another screen holds at its own size: a solid cover
//! with who has it, what its agent is doing, and taking it here. The terminal
//! keeps running and its screen shows smaller, cut off where it does not fit.

use super::{WorkspaceCanvas, terminal_panel_fit};
use crate::native_ui::{
    design::{self, ActiveCateTheme, Glyph, ui_px},
    terminal,
    worker::Request,
};
use cate_client::{AgentPhase, agent_phase};
use cate_model::{AgentStatus, NodeId, PanelId};
use cate_protocol::{DeviceKind, screen_rpc::Holder, terminal_screen::Frame};
use gpui_kit::component::button::{Button, ButtonCustomVariant};
use gpui_kit::{
    Bounds, Context, IntoElement, Pixels, Task, component::button::ButtonVariants, div, prelude::*,
    svg,
};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

/// Long enough that a panel both screens are resizing never flashes its text.
const APPEARS_AFTER: Duration = Duration::from_millis(300);
/// How big the small terminal is beside its size here: still readable.
const PREVIEW_SCALE: f32 = 0.7;
/// Below this it is not worth drawing.
const MIN_PREVIEW_HEIGHT: f32 = 48.0;
/// What the cover needs around the small terminal, the name and button under
/// it or beside it.
const UNDER: (f32, f32) = (80.0, 190.0);
const BESIDE: (f32, f32) = (270.0, 72.0);
/// The padding of the card around the small terminal.
const CARD: (f32, f32) = (32.0, 36.0);
/// A phone's card is this wide for its height.
const PHONE_SHAPE: f32 = 0.5;
/// A cell of the code font.
const CELL: (f32, f32) = (7.2, 14.0);

#[derive(Debug, PartialEq)]
struct Preview {
    width: f32,
    height: f32,
    beside: bool,
}

/// How much of a terminal of `natural` size shows, small, in a cover of
/// `cover`. What does not fit is cut off, never shrunk further. A phone's keeps
/// a phone's shape, and takes the name beside it in a cover wider than tall.
fn preview_size(natural: (f32, f32), cover: (f32, f32), kind: DeviceKind) -> Option<Preview> {
    let beside = kind == DeviceKind::Phone && cover.0 > cover.1;
    let around = if beside { BESIDE } else { UNDER };
    let height = (natural.1 * PREVIEW_SCALE).min(cover.1 - around.1);
    let shape = if kind == DeviceKind::Phone {
        (height + CARD.1) * PHONE_SHAPE - CARD.0
    } else {
        f32::INFINITY
    };
    let width = (natural.0 * PREVIEW_SCALE)
        .min(cover.0 - around.0)
        .min(shape);
    (width > 0.0 && height >= MIN_PREVIEW_HEIGHT).then_some(Preview {
        width,
        height,
        beside,
    })
}

fn doing(phase: AgentPhase) -> &'static str {
    match phase {
        AgentPhase::Running => "is working",
        AgentPhase::Blocked => "is waiting for your answer",
        AgentPhase::Attention => "finished its turn",
        AgentPhase::Finished => "finished",
        AgentPhase::Unknown => "is running",
    }
}

/// The cover one panel shows.
pub(super) struct Cover {
    /// Its words and small terminal, once it has been up a moment.
    shown: Rc<Cell<bool>>,
    area: Rc<Cell<Bounds<Pixels>>>,
    _appears: Task<()>,
}

impl WorkspaceCanvas {
    /// "Use here": the terminal takes this view's grid and the keyboard.
    fn take_terminal(
        &mut self,
        panel: &PanelId,
        node: &Option<NodeId>,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.requests.try_send(Request::TakeTerminal {
            folder: self.folder.clone(),
            panel: panel.clone(),
        });
        self.focus_terminal(panel, node, window, cx);
    }

    /// Forgets the covers of terminals no other screen holds.
    pub(super) fn retain_covers(&self) {
        self.terminal_covers.borrow_mut().retain(|panel, _| {
            self.terminals
                .get(panel)
                .is_some_and(|pane| pane.held.is_some())
        });
    }

    pub(super) fn terminal_cover(
        &self,
        panel: &PanelId,
        node: &Option<NodeId>,
        holder: &Holder,
        frame: &Arc<Frame>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (shown, area) = {
            let mut covers = self.terminal_covers.borrow_mut();
            let cover = covers.entry(panel.clone()).or_insert_with(|| {
                let shown = Rc::new(Cell::new(false));
                let appears = cx.spawn({
                    let shown = Rc::clone(&shown);
                    async move |view, cx| {
                        cx.background_executor().timer(APPEARS_AFTER).await;
                        shown.set(true);
                        let _ = view.update(cx, |_, cx| cx.notify());
                    }
                });
                Cover {
                    shown,
                    area: Rc::default(),
                    _appears: appears,
                }
            });
            (cover.shown.get(), Rc::clone(&cover.area))
        };
        let theme = cx.cate().app.clone();
        let background = cx.cate().terminal.background;
        let scale = design::ui_scale(cx);
        let covered = area.get().size;
        let preview = shown
            .then(|| {
                preview_size(
                    (
                        f32::from(frame.size.cols) * CELL.0,
                        f32::from(frame.size.rows) * CELL.1,
                    ),
                    (
                        covered.width.as_f32() / scale,
                        covered.height.as_f32() / scale,
                    ),
                    holder.kind,
                )
            })
            .flatten();
        let beside = preview.as_ref().is_some_and(|preview| preview.beside);
        let phone = holder.kind == DeviceKind::Phone;
        let card = preview.map(|preview| {
            div()
                .flex_none()
                .border(crate::native_ui::design::HAIRLINE)
                .border_color(theme.border_subtle)
                .bg(background)
                .px(ui_px(CARD.0 / 2.0))
                .py(ui_px(CARD.1 / 2.0))
                .shadow_2xl()
                .rounded(ui_px(if phone { 28.0 } else { 20.0 }))
                .child(
                    div()
                        .w(ui_px(preview.width))
                        .h(ui_px(preview.height))
                        .overflow_hidden()
                        .child(terminal::preview(Arc::clone(frame), PREVIEW_SCALE)),
                )
        });
        let agent = self.agent_activity.as_deref().and_then(|activity| {
            let activity = &activity.activity;
            let entry = activity
                .entries
                .iter()
                .find(|entry| &entry.session.panel == panel)?;
            (entry.status != AgentStatus::Exited).then(|| {
                let phase = agent_phase(entry, activity.hooks_issue(entry));
                format!(
                    "{} {}",
                    entry.provider.definition().display_name,
                    doing(phase)
                )
            })
        });
        let words = shown.then(|| {
            let take = {
                let (panel, node) = (panel.clone(), node.clone());
                cx.listener(move |view, _, window, cx| {
                    view.take_terminal(&panel, &node, window, cx);
                    cx.stop_propagation();
                })
            };
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(ui_px(14.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(ui_px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(ui_px(6.0))
                                .text_size(ui_px(15.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(
                                    svg()
                                        .path(if phone {
                                            Glyph::Smartphone.path()
                                        } else {
                                            Glyph::Laptop.path()
                                        })
                                        .size(ui_px(15.0))
                                        .flex_none()
                                        .text_color(theme.text_primary),
                                )
                                .child(format!("In use on {}", holder.name)),
                        )
                        .children(agent.map(|agent| {
                            div()
                                .text_size(ui_px(12.0))
                                .text_color(theme.text_secondary)
                                .child(agent)
                        })),
                )
                .child(
                    Button::new(format!("use-terminal-{}", panel.as_str()))
                        .label("Use here")
                        .text_size(ui_px(13.0))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(theme.text_primary)
                                .foreground(theme.surface[0])
                                .hover(theme.text_primary.opacity(0.9))
                                .active(theme.text_primary.opacity(0.9)),
                        )
                        .rounded_full()
                        .h(ui_px(32.0))
                        .px(ui_px(16.0))
                        .on_click(take),
                )
        });
        div()
            .id(format!("terminal-held-{}", panel.as_str()))
            .role(gpui_kit::Role::Group)
            .aria_label(format!("In use on {}", holder.name))
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .flex()
            .when(!beside, |cover| cover.flex_col().gap(ui_px(20.0)))
            .when(beside, |cover| cover.gap(ui_px(32.0)))
            .items_center()
            .justify_center()
            .px(ui_px(16.0))
            .bg(theme.surface[1])
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(terminal_panel_fit::measure(&area))
            .children(card.map(|card| {
                let id = format!("terminal-held-card-{}", panel.as_str());
                terminal_panel_fit::soft_fade_in(gpui_kit::SharedString::from(id), card)
            }))
            .children(words.map(|words| {
                let id = format!("terminal-held-words-{}", panel.as_str());
                terminal_panel_fit::soft_fade_in(gpui_kit::SharedString::from(id), words)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: f32, height: f32, beside: bool) -> Option<Preview> {
        Some(Preview {
            width,
            height,
            beside,
        })
    }

    #[test]
    fn keeps_the_small_terminal_readable_cutting_off_what_does_not_fit() {
        assert_eq!(
            preview_size((1000.0, 200.0), (560.0, 600.0), DeviceKind::Computer),
            size(480.0, 200.0 * PREVIEW_SCALE, false)
        );
        assert_eq!(
            preview_size((800.0, 400.0), (560.0, 200.0), DeviceKind::Computer),
            None
        );
    }

    #[test]
    fn keeps_a_phones_shape_with_the_name_beside_it_in_a_wide_panel() {
        assert_eq!(
            preview_size((400.0, 1200.0), (560.0, 336.0), DeviceKind::Phone),
            size(118.0, 264.0, true)
        );
        assert_eq!(
            preview_size((400.0, 1200.0), (500.0, 800.0), DeviceKind::Phone),
            size(280.0, 610.0, false)
        );
    }
}
