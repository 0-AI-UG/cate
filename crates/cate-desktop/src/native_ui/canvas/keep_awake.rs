//! The canvas toolbar's Keep Awake button (legacy `KeepAwakeButton`): keeps
//! the runtime's machine awake for a while or until turned off. A click
//! toggles unlimited or off; resting on it opens the menu of durations above
//! the horizontal toolbar or to the left of the compact column. While on, a
//! badge counts down the request's time, refreshed every 15 seconds.

use super::{
    WorkspaceCanvas,
    menu_flyout::{Flyout, FlyoutState},
    toolbar::HoverPart,
};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, MenuRow, Picked, ui_px},
    worker::Request,
    workspace_power::{self, KeepAwakeStatus, PowerIntent},
};
use cate_protocol::runtime_rpc::KeepAwake;
use gpui_kit::{
    AnyElement, Context, IntoElement, Task, Window,
    base::{Disableable, Selectable},
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    div,
    prelude::*,
};
use std::time::Duration;

/// The legacy countdown refresh while a timed request runs.
const COUNTDOWN: Duration = Duration::from_secs(15);

/// The runtime's manual keep-awake request and the button's menu.
#[derive(Default)]
pub(super) struct KeepAwakeState {
    status: KeepAwakeStatus,
    pub(super) flyout: FlyoutState,
    countdown: Option<Task<()>>,
}

fn now_ms() -> u64 {
    u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or_default()
}

impl WorkspaceCanvas {
    /// The keep-awake request the workspace's power status reports.
    pub(in crate::native_ui) fn update_keep_awake(
        &mut self,
        status: KeepAwakeStatus,
        cx: &mut Context<Self>,
    ) {
        if self.dock_state.keep_awake.status != status {
            self.dock_state.keep_awake.status = status;
            cx.notify();
        }
        let timed = matches!(status.state, Some((KeepAwake::Timed { .. }, Some(_))));
        if !timed {
            self.dock_state.keep_awake.countdown = None;
        } else if self.dock_state.keep_awake.countdown.is_none() {
            let timer = cx.background_executor().timer(COUNTDOWN);
            self.dock_state.keep_awake.countdown = Some(cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    view.dock_state.keep_awake.countdown = None;
                    let status = view.dock_state.keep_awake.status;
                    view.update_keep_awake(status, cx);
                    cx.notify();
                });
            }));
        }
    }

    fn request_keep_awake(&mut self, intent: PowerIntent, cx: &mut Context<Self>) {
        let _ = self.requests.try_send(Request::Power {
            folder: self.folder.clone(),
            intent,
        });
        cx.notify();
    }

    pub(super) fn keep_awake_rows(&self, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let status = self.dock_state.keep_awake.status;
        let timed = |minutes: u32| KeepAwake::Timed {
            seconds: minutes * 60,
        };
        let on = status.state.filter(|(mode, _)| *mode != KeepAwake::Off);
        let rows = [
            ("30m", "Keep awake for 30m", timed(30)),
            ("1h", "Keep awake for 1h", timed(60)),
            ("5h", "Keep awake for 5h", timed(300)),
            ("Unlimited", "Keep awake unlimited", KeepAwake::UntilStopped),
        ]
        .into_iter()
        .chain(on.map(|_| ("Turn off", "Turn off", KeepAwake::Off)))
        .map(|(label, name, mode)| {
            MenuRow::new(
                label,
                label,
                cx.listener(move |view, _: &Picked, _, cx| {
                    view.request_keep_awake(PowerIntent::SetKeepAwake(mode), cx);
                }),
            )
            .name(name)
            .enabled(!status.pending())
        });
        vec![rows.collect()]
    }

    pub(super) fn keep_awake_button(
        &self,
        horizontal: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let status = self.dock_state.keep_awake.status;
        let now = now_ms();
        let on = status.state.filter(|(mode, _)| *mode != KeepAwake::Off);
        let theme = &cx.cate().app;
        let label = workspace_power::keep_awake_label(status, now);
        // The menu opens where the tooltip would be.
        let shows_menu = design::menu_shows(Flyout::KeepAwake.id(), window, cx);
        let button = bind_button_action(
            Button::new("canvas-keep-awake")
                .ghost()
                .small()
                .icon(design::icon(Glyph::Coffee))
                .when(!shows_menu, |button| button.tooltip(label.clone()))
                .accessibility_label(label)
                .selected(on.is_some() || shows_menu)
                .disabled(status.pending()),
            cx,
            |view, window, cx| {
                view.close_flyout(Flyout::KeepAwake, window, cx);
                view.request_keep_awake(PowerIntent::ToggleKeepAwake, cx);
            },
        );
        div()
            .id("canvas-keep-awake")
            .relative()
            .flex_none()
            .on_hover(cx.listener(move |view, hovered: &bool, window, cx| {
                let trigger = HoverPart::Trigger;
                view.hover_flyout(Flyout::KeepAwake, trigger, *hovered, horizontal, window, cx);
            }))
            .child(button)
            .child(Self::track_flyout_button(
                &self.dock_state.keep_awake.flyout,
            ))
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
            .into_any_element()
    }
}
