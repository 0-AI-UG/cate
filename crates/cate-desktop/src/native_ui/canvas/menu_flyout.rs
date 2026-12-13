//! The toolbar menus that open while the pointer rests on their button (the
//! agents over New terminal, Keep Awake's durations): above the horizontal
//! toolbar, to the left of the compact column. They are the window's menu, so
//! they take the keyboard while they show.

use super::{
    WorkspaceCanvas,
    detached::update_in_window,
    toolbar::{HoverIntent, HoverPart},
};
use crate::native_ui::{
    design::{self, At, Menu, MenuRow},
    worker::Request,
};
use gpui_kit::{Bounds, Context, Pixels, Task, Window, canvas, prelude::*};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flyout {
    Agents,
    KeepAwake,
}

impl Flyout {
    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::Agents => "canvas-agent-spawn",
            Self::KeepAwake => "canvas-keep-awake-menu",
        }
    }
}

#[derive(Default)]
pub(super) struct FlyoutState {
    hover: HoverIntent,
    timer: Option<Task<()>>,
    /// Where the button was drawn.
    button: Rc<Cell<Bounds<Pixels>>>,
}

impl WorkspaceCanvas {
    fn flyout(&mut self, flyout: Flyout) -> &mut FlyoutState {
        match flyout {
            Flyout::Agents => &mut self.dock_state.agent_flyout,
            Flyout::KeepAwake => &mut self.dock_state.keep_awake.flyout,
        }
    }

    fn flyout_rows(&self, flyout: Flyout, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        match flyout {
            Flyout::Agents => self.agent_rows(cx),
            Flyout::KeepAwake => self.keep_awake_rows(cx),
        }
    }

    /// An invisible element over the button that records where it is.
    pub(super) fn track_flyout_button(state: &FlyoutState) -> impl IntoElement + use<> {
        let drawn = Rc::clone(&state.button);
        canvas(move |bounds, _, _| drawn.set(bounds), |_, (), _, _| {})
            .absolute()
            .inset_0()
    }

    pub(super) fn hover_flyout(
        &mut self,
        flyout: Flyout,
        part: HoverPart,
        hovered: bool,
        horizontal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A pick, a key or a press elsewhere closed the menu meanwhile.
        let shows = design::menu_shows(flyout.id(), window, cx);
        let state = self.flyout(flyout);
        if state.hover.open && !shows {
            state.hover.close();
        }
        let Some(delay) = state.hover.hover(part, hovered) else {
            state.timer = None;
            return;
        };
        let timer = cx.background_executor().timer(delay);
        state.timer = Some(cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = update_in_window(&view, cx, |view, window, cx| {
                let state = view.flyout(flyout);
                state.timer = None;
                if !state.hover.settle() {
                    return;
                }
                if state.hover.open {
                    view.open_flyout(flyout, horizontal, window, cx);
                } else {
                    view.close_flyout(flyout, window, cx);
                }
            });
        }));
    }

    fn open_flyout(
        &mut self,
        flyout: Flyout,
        horizontal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Not while something is dragged, nor over another open menu.
        if self.dock_state.background.is_some() || design::menu_open(window, cx) {
            self.flyout(flyout).hover.close();
            return;
        }
        if flyout == Flyout::Agents {
            // Asked again each time, so a CLI installed meanwhile appears.
            let _ = self.requests.try_send(Request::RefreshAgents {
                folder: self.folder.clone(),
            });
        }
        let button = self.flyout(flyout).button.get();
        let menu = Menu {
            id: flyout.id().into(),
            label: match flyout {
                Flyout::Agents => "Start an agent".into(),
                Flyout::KeepAwake => "Keep awake duration".into(),
            },
            groups: self.flyout_rows(flyout, cx),
            at: match flyout {
                _ if !horizontal => At::Left(button),
                Flyout::Agents => At::AboveInRow(button),
                Flyout::KeepAwake => At::Above(button),
            },
        };
        let view = cx.weak_entity();
        design::show_flyout(
            menu,
            move |over, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.hover_flyout(flyout, HoverPart::Menu, over, horizontal, window, cx);
                });
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// What the menus offer may change while they are open.
    pub(super) fn refresh_flyouts(&self, window: &Window, cx: &mut Context<Self>) {
        for flyout in [Flyout::Agents, Flyout::KeepAwake] {
            if design::menu_shows(flyout.id(), window, cx) {
                design::update_menu(flyout.id(), self.flyout_rows(flyout, cx), window, cx);
            }
        }
    }

    pub(super) fn close_flyout(
        &mut self,
        flyout: Flyout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.flyout(flyout);
        state.hover.close();
        state.timer = None;
        if design::menu_shows(flyout.id(), window, cx) {
            design::close_menu(window, cx);
        }
        cx.notify();
    }
}
