//! The canvas toolbar's Keep Awake button (legacy `KeepAwakeButton`): keeps
//! the runtime's machine awake for a while or until turned off. A click
//! toggles unlimited or off; resting on it opens the durations above the
//! horizontal toolbar or to the left of the compact column. While on, a
//! badge counts down the request's time, refreshed every 15 seconds.

use super::{
    WorkspaceCanvas,
    toolbar::{HoverIntent, HoverPart},
};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, ui_px},
    worker::Request,
    workspace_power::{self, PowerIntent},
};
use cate_protocol::runtime_rpc::KeepAwake;
use gpui_kit::{
    AnyElement, Context, IntoElement, MouseButton, Role, Task, Window, base::Selectable, div,
    prelude::*,
};
use std::time::Duration;

/// The legacy countdown refresh while a timed request runs.
const COUNTDOWN: Duration = Duration::from_secs(15);

/// The runtime's manual keep-awake request and the button's pop-over.
#[derive(Default)]
pub(super) struct KeepAwakeState {
    /// The request and its scheduled end, once a supported status is known.
    state: Option<(KeepAwake, Option<u64>)>,
    flyout: HoverIntent,
    flyout_timer: Option<Task<()>>,
    countdown: Option<Task<()>>,
}

fn now_ms() -> u64 {
    u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or_default()
}

impl WorkspaceCanvas {
    /// The keep-awake request the workspace's power status reports.
    pub(in crate::native_ui) fn update_keep_awake(
        &mut self,
        state: Option<(KeepAwake, Option<u64>)>,
        cx: &mut Context<Self>,
    ) {
        if self.dock_state.keep_awake.state != state {
            self.dock_state.keep_awake.state = state;
            cx.notify();
        }
        let timed = matches!(state, Some((KeepAwake::Timed { .. }, Some(_))));
        if !timed {
            self.dock_state.keep_awake.countdown = None;
        } else if self.dock_state.keep_awake.countdown.is_none() {
            let timer = cx.background_executor().timer(COUNTDOWN);
            self.dock_state.keep_awake.countdown = Some(cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.dock_state.keep_awake.countdown = None;
                    let state = view.dock_state.keep_awake.state;
                    view.update_keep_awake(state, cx);
                    cx.notify();
                });
            }));
        }
    }

    fn request_keep_awake(&mut self, intent: PowerIntent, cx: &mut Context<Self>) {
        self.dock_state.keep_awake.flyout.close();
        self.dock_state.keep_awake.flyout_timer = None;
        let _ = self.requests.try_send(Request::Power {
            folder: self.folder.clone(),
            intent,
        });
        cx.notify();
    }

    pub(super) fn keep_awake_button(&self, horizontal: bool, cx: &Context<Self>) -> AnyElement {
        let state = self.dock_state.keep_awake.state;
        let now = now_ms();
        let on = state.filter(|(mode, _)| *mode != KeepAwake::Off);
        let open = self.dock_state.keep_awake.flyout.open && self.dock_state.background.is_none();
        let theme = &cx.cate().app;
        let flyout = open.then(|| {
            let (text, hover) = (theme.text_primary, theme.hover);
            let rows = [
                (
                    "30m",
                    "Keep awake for 30m",
                    KeepAwake::Timed { seconds: 30 * 60 },
                ),
                (
                    "1h",
                    "Keep awake for 1h",
                    KeepAwake::Timed { seconds: 60 * 60 },
                ),
                (
                    "5h",
                    "Keep awake for 5h",
                    KeepAwake::Timed { seconds: 300 * 60 },
                ),
                ("Unlimited", "Keep awake unlimited", KeepAwake::UntilStopped),
            ]
            .into_iter()
            .chain(on.map(|_| ("Turn off", "Turn off", KeepAwake::Off)))
            .enumerate()
            .map(|(index, (label, name, mode))| {
                div()
                    .id(("canvas-keep-awake-duration", index))
                    .role(Role::MenuItem)
                    .aria_label(name)
                    .h(ui_px(26.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .text_xs()
                    .text_color(text)
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover))
                    .child(label)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.request_keep_awake(PowerIntent::SetKeepAwake(mode), cx);
                    }))
            });
            let card = self
                .card(cx)
                .id("canvas-keep-awake-menu")
                .role(Role::Menu)
                .aria_label("Keep awake duration")
                .occlude()
                .min_w(ui_px(148.0))
                .p_1()
                .flex()
                .flex_col()
                .gap(ui_px(2.0))
                .children(rows);
            let holder = div()
                .id("canvas-keep-awake-flyout")
                .absolute()
                .flex()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                    view.hover_keep_awake(HoverPart::Menu, *hovered, window, cx);
                }));
            if horizontal {
                holder
                    .left_0()
                    .right_0()
                    .bottom(gpui_kit::relative(1.0))
                    .pb(ui_px(10.0))
                    .justify_center()
                    .child(card)
            } else {
                holder
                    .top_0()
                    .bottom_0()
                    .right(gpui_kit::relative(1.0))
                    .pr(ui_px(10.0))
                    .items_center()
                    .child(card)
            }
        });
        let button = bind_button_action(
            design::icon_button(
                "canvas-keep-awake",
                Glyph::Coffee,
                workspace_power::keep_awake_label(state, now),
            )
            .selected(on.is_some() || open),
            cx,
            |view, _, cx| view.request_keep_awake(PowerIntent::ToggleKeepAwake, cx),
        );
        div()
            .id("canvas-keep-awake")
            .relative()
            .flex_none()
            .on_hover(cx.listener(|view, hovered: &bool, window, cx| {
                view.hover_keep_awake(HoverPart::Trigger, *hovered, window, cx);
            }))
            .child(button)
            .children(on.map(|(_, end)| {
                div()
                    .absolute()
                    .top(ui_px(-4.0))
                    .left(ui_px(-8.0))
                    .px_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.surface[3])
                    .text_size(ui_px(9.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .whitespace_nowrap()
                    .child(workspace_power::remaining_label(end, now))
            }))
            .children(flyout)
            .into_any_element()
    }

    fn hover_keep_awake(
        &mut self,
        part: HoverPart,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(delay) = self.dock_state.keep_awake.flyout.hover(part, hovered) else {
            self.dock_state.keep_awake.flyout_timer = None;
            return;
        };
        let timer = cx.background_executor().timer(delay);
        self.dock_state.keep_awake.flyout_timer =
            Some(cx.spawn_in(window, async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.dock_state.keep_awake.flyout_timer = None;
                    if view.dock_state.keep_awake.flyout.settle() {
                        cx.notify();
                    }
                });
            }));
    }
}
