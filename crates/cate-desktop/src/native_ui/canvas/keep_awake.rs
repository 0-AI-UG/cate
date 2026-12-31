//! The canvas toolbar's Keep Awake button (legacy `KeepAwakeButton`): keeps
//! the runtime's machine awake for a while or until turned off. A click
//! toggles unlimited or off; resting on it opens the menu of durations above
//! the horizontal toolbar or to the left of the compact column. While on, a
//! badge counts down the request's time, refreshed every 15 seconds.

use super::{
    WorkspaceCanvas,
    flyouts::Flyout,
    toolbar::{tool_glyph, tool_size},
};
use crate::native_ui::{
    app_menu::RunCommand,
    bind_button_action,
    design::{self, ActiveCateTheme, Glyph, MenuRow, Picked, Tip, Tipped, ui_px},
    palette::ShellCommand,
    worker::Request,
    workspace_power::{self, KeepAwakeStatus, PowerIntent, Switch},
};
use cate_desktop::DesktopWorkspace;
use cate_protocol::runtime_rpc::{KeepAwake, LidState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    AnyElement, Context, IntoElement, PromptLevel, Task, Window,
    base::{Disableable, Selectable},
    div,
    prelude::*,
};
use std::time::Duration;

/// The legacy countdown refresh while a timed request runs.
const COUNTDOWN: Duration = Duration::from_secs(15);

/// The runtime's manual keep-awake request.
#[derive(Default)]
pub(super) struct KeepAwakeState {
    status: KeepAwakeStatus,
    countdown: Option<Task<()>>,
    /// A refusal that still has to be said.
    refused: Option<String>,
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
            let before = &self.dock_state.keep_awake.status;
            // A refusal that came while this window watched.
            if before.state.is_some()
                && before.refusal.is_none()
                && self.on_this_computer()
                && let Some(refusal) = status.refusal.clone()
            {
                self.dock_state.keep_awake.refused = Some(refusal);
            }
            self.dock_state.keep_awake.status = status.clone();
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
                    let status = view.dock_state.keep_awake.status.clone();
                    view.update_keep_awake(status, cx);
                    cx.notify();
                });
            }));
        }
    }

    fn on_this_computer(&self) -> bool {
        matches!(self.folder, DesktopWorkspace::Local(_))
    }

    /// Says why the lid's switch did not change, once there is a window.
    pub(super) fn tell_lid_refusal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(refusal) = self.dock_state.keep_awake.refused.take() {
            let title = "Could not change what closing the lid does.";
            drop(window.prompt(PromptLevel::Warning, title, Some(&refusal), &["OK"], cx));
        }
    }

    /// The status as this window shows it: the screen and lid of another
    /// computer are left out.
    pub(super) fn shown_keep_awake(&self) -> KeepAwakeStatus {
        let mut status = self.dock_state.keep_awake.status.clone();
        if !self.on_this_computer() {
            (status.screen, status.lid) = (None, None);
        }
        status
    }

    fn request_keep_awake(&mut self, intent: PowerIntent, cx: &mut Context<Self>) {
        let _ = self.requests.try_send(Request::Power {
            folder: self.folder.clone(),
            intent,
        });
        cx.notify();
    }

    pub(super) fn keep_awake_rows(&self, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        let status = self.shown_keep_awake();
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
        let mut groups = vec![rows.collect::<Vec<_>>()];
        let flip = |label: &'static str, name: &'static str, on: bool, switch: Switch| {
            MenuRow::switch(
                name,
                label,
                on,
                cx.listener(move |view, _: &Picked, _, cx| {
                    view.request_keep_awake(PowerIntent::Switch(switch), cx);
                }),
            )
            .enabled(!status.pending())
        };
        let mut switches = Vec::new();
        if let Some(on) = status.screen {
            switches.push(flip("Keep screen on", "screen", on, Switch::Screen(!on)));
        }
        if let Some(lid) = status.lid {
            let on = lid != LidState::Off;
            switches.push(flip("Run with lid closed", "lid", on, Switch::Lid(!on)));
            switches.push(MenuRow::note(if lid == LidState::Left {
                "Still on from before a restart. Turn it off to let this computer sleep."
            } else {
                "Uses battery and can get hot in a bag."
            }));
        }
        if !switches.is_empty() {
            groups.push(switches);
        }
        groups
    }

    pub(super) fn keep_awake_button(
        &self,
        horizontal: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let status = self.shown_keep_awake();
        let now = now_ms();
        let on = status.state.filter(|(mode, _)| *mode != KeepAwake::Off);
        let theme = &cx.cate().app;
        let open = self.flyout_shows(Flyout::KeepAwake, window, cx);
        let tip = Tip::new(workspace_power::keep_awake_label(&status, now))
            .action(Box::new(RunCommand(ShellCommand::ToggleKeepAwake)))
            .suppressed(open);
        let button = bind_button_action(
            Button::new("canvas-keep-awake")
                .ghost()
                .accessibility_label(workspace_power::keep_awake_label(&status, now))
                .tip(if horizontal { tip.top() } else { tip.right() })
                .map(|button| tool_size(button, cx))
                .group("canvas-keep-awake")
                .child(tool_glyph(
                    "canvas-keep-awake",
                    design::icon(Glyph::Coffee).size(ui_px(16.0)),
                    on.is_some() || open,
                    cx,
                ))
                .selected(on.is_some() || open)
                .expanded(open)
                .disabled(status.pending()),
            cx,
            |view, window, cx| {
                view.close_flyout(window, cx);
                view.request_keep_awake(PowerIntent::ToggleKeepAwake, cx);
            },
        );
        let badge = on
            .map(|(_, end)| workspace_power::remaining_label(end, now))
            .or_else(|| (status.lid == Some(LidState::Left)).then(|| "!".into()));
        self.flyout_trigger(Flyout::KeepAwake, button, cx)
            .children(badge.map(|badge| {
                div()
                    .absolute()
                    .top(ui_px(-4.0))
                    .left(ui_px(-8.0))
                    .px_1()
                    .rounded_md()
                    .border(crate::native_ui::design::HAIRLINE)
                    .border_color(theme.border_subtle)
                    .bg(theme.surface[3])
                    .text_size(ui_px(9.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .whitespace_nowrap()
                    .child(badge)
            }))
            .into_any_element()
    }
}
