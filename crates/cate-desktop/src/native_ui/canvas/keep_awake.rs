//! The canvas toolbar's Keep Awake button (legacy `KeepAwakeButton`): keeps
//! the runtime's machine awake for a while or until turned off. A click
//! toggles unlimited or off; resting on it opens the menu of durations above
//! the horizontal toolbar or to the left of the compact column. While on, a
//! badge counts down the request's time, refreshed every 15 seconds.

use super::{
    WorkspaceCanvas,
    detached::update_in_window,
    toolbar::{HoverIntent, HoverPart},
};
use crate::native_ui::{
    bind_button_action,
    design::{self, ActiveCateTheme, At, Glyph, Menu, MenuRow, Picked, ui_px},
    worker::Request,
    workspace_power::{self, KeepAwakeStatus, PowerIntent},
};
use cate_protocol::runtime_rpc::KeepAwake;
use gpui_kit::{
    AnyElement, Bounds, Context, IntoElement, Pixels, Task, Window,
    base::{Disableable, Selectable},
    canvas, div,
    prelude::*,
};
use std::{cell::Cell, rc::Rc, time::Duration};

/// The legacy countdown refresh while a timed request runs.
const COUNTDOWN: Duration = Duration::from_secs(15);
const MENU: &str = "canvas-keep-awake-menu";

/// The runtime's manual keep-awake request and the button's menu.
#[derive(Default)]
pub(super) struct KeepAwakeState {
    status: KeepAwakeStatus,
    flyout: HoverIntent,
    flyout_timer: Option<Task<()>>,
    countdown: Option<Task<()>>,
    /// Where the button was drawn.
    button: Rc<Cell<Bounds<Pixels>>>,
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
        self.dock_state.keep_awake.flyout.close();
        self.dock_state.keep_awake.flyout_timer = None;
        let _ = self.requests.try_send(Request::Power {
            folder: self.folder.clone(),
            intent,
        });
        cx.notify();
    }

    fn keep_awake_rows(&self, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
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
        let drawn = Rc::clone(&self.dock_state.keep_awake.button);
        let button = bind_button_action(
            design::icon_button(
                "canvas-keep-awake",
                Glyph::Coffee,
                workspace_power::keep_awake_label(status, now),
            )
            .selected(on.is_some() || design::menu_shows(MENU, window, cx))
            .disabled(status.pending()),
            cx,
            |view, window, cx| {
                view.close_keep_awake_menu(window, cx);
                view.request_keep_awake(PowerIntent::ToggleKeepAwake, cx);
            },
        );
        div()
            .id("canvas-keep-awake")
            .relative()
            .flex_none()
            .on_hover(cx.listener(move |view, hovered: &bool, window, cx| {
                view.hover_keep_awake(HoverPart::Trigger, *hovered, horizontal, window, cx);
            }))
            .child(button)
            .child(
                canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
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

    fn hover_keep_awake(
        &mut self,
        part: HoverPart,
        hovered: bool,
        horizontal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A pick, a key or a press elsewhere closed the menu meanwhile.
        if self.dock_state.keep_awake.flyout.open && !design::menu_shows(MENU, window, cx) {
            self.dock_state.keep_awake.flyout.close();
        }
        let Some(delay) = self.dock_state.keep_awake.flyout.hover(part, hovered) else {
            self.dock_state.keep_awake.flyout_timer = None;
            return;
        };
        let timer = cx.background_executor().timer(delay);
        self.dock_state.keep_awake.flyout_timer =
            Some(cx.spawn_in(window, async move |view, cx| {
                timer.await;
                let _ = update_in_window(&view, cx, |view, window, cx| {
                    view.dock_state.keep_awake.flyout_timer = None;
                    if !view.dock_state.keep_awake.flyout.settle() {
                        return;
                    }
                    if view.dock_state.keep_awake.flyout.open {
                        view.open_keep_awake_menu(horizontal, window, cx);
                    } else {
                        view.close_keep_awake_menu(window, cx);
                    }
                });
            }));
    }

    fn open_keep_awake_menu(
        &mut self,
        horizontal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let button = self.dock_state.keep_awake.button.get();
        // Not while something is dragged, nor over another open menu.
        if self.dock_state.background.is_some() || design::menu_open(window, cx) {
            self.dock_state.keep_awake.flyout.close();
            return;
        }
        let menu = Menu {
            id: MENU.into(),
            label: "Keep awake duration".into(),
            groups: self.keep_awake_rows(cx),
            at: if horizontal {
                At::Above(button)
            } else {
                At::Left(button)
            },
        };
        let view = cx.weak_entity();
        design::show_flyout(
            menu,
            move |over, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.hover_keep_awake(HoverPart::Menu, over, horizontal, window, cx);
                });
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// The status may change while the menu is open.
    pub(super) fn refresh_keep_awake_menu(&self, window: &Window, cx: &mut Context<Self>) {
        if design::menu_shows(MENU, window, cx) {
            design::update_menu(MENU, self.keep_awake_rows(cx), window, cx);
        }
    }

    fn close_keep_awake_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if design::menu_shows(MENU, window, cx) {
            design::close_menu(window, cx);
        }
        cx.notify();
    }
}
