//! The cards of the canvas toolbar that open while the pointer rests on their
//! button: the agents over New terminal, what else goes on a canvas, Keep Awake's durations, the recent
//! screenshots and the worktrees. They slide out of the horizontal toolbar and
//! float to the left of the compact column. The first three are the window's
//! menu, so they take the keyboard while they show; the others leave it where
//! it is. One is open at a time.

use super::{WorkspaceCanvas, detached::update_in_window};
use crate::native_ui::{
    design::{self, At, Bar, Does, Due, HoverIntent, HoverPart, Leave, Menu, MenuRow, Next, Slide},
    worker::Request,
};
use gpui_kit::{
    AnyElement, Bounds, Context, DispatchPhase, Div, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, Stateful, Subscription, Task, Window, canvas, div, prelude::*,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

pub(super) const NEW_ITEM_MENU: &str = "canvas-new-item-menu";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Flyout {
    Agents,
    NewItem,
    KeepAwake,
    Screenshots,
    Worktrees,
}

impl Flyout {
    /// Of a card that is the window's menu.
    const fn menu(self) -> Option<&'static str> {
        match self {
            Self::Agents => Some("canvas-agent-spawn"),
            Self::NewItem => Some(NEW_ITEM_MENU),
            Self::KeepAwake => Some("canvas-keep-awake-menu"),
            Self::Screenshots | Self::Worktrees => None,
        }
    }

    const fn trigger(self) -> &'static str {
        match self {
            Self::Agents => "canvas-terminal-spawn",
            Self::NewItem => "canvas-new-item",
            Self::KeepAwake => "canvas-keep-awake",
            Self::Screenshots => "canvas-recent-screenshot-control",
            Self::Worktrees => "canvas-worktree-button",
        }
    }
}

#[derive(Default)]
pub(super) struct Flyouts {
    hover: HoverIntent<Flyout>,
    timer: Option<Task<()>>,
    /// Where the horizontal toolbar was drawn.
    pub(super) bar: Rc<Cell<Bounds<Pixels>>>,
    /// Where the toolbar's buttons are now, side by side or in a column.
    card: Rc<Cell<Bounds<Pixels>>>,
    /// The left button went down on the open card.
    pressed: Rc<Cell<bool>>,
    /// How far the cards are out that are no menu.
    slides: BTreeMap<Flyout, Slide>,
    /// Escape closes a card that does not have the keyboard.
    escape: Option<Subscription>,
}

impl Flyouts {
    pub(super) fn track_card(&self) -> impl IntoElement + use<> {
        let card = Rc::clone(&self.card);
        canvas(move |area, _, _| card.set(area), |_, (), _, _| {})
            .absolute()
            .inset_0()
    }

    /// Whether this point of the window is on the toolbar.
    pub(super) fn on_toolbar(&self, at: Point<Pixels>) -> bool {
        self.card.get().contains(&at)
    }
}

impl WorkspaceCanvas {
    /// Whether any popup of the toolbar is open.
    pub(super) fn popup_open(&self, window: &Window, cx: &Context<Self>) -> bool {
        let open = self.dock_state.flyouts.hover.open;
        open.is_some_and(|flyout| self.flyout_shows(flyout, window, cx))
    }

    pub(super) fn flyout_shows(&self, flyout: Flyout, window: &Window, cx: &Context<Self>) -> bool {
        self.dock_state.flyouts.hover.open == Some(flyout)
            && flyout
                .menu()
                .is_none_or(|id| design::menu_shows(id, window, cx))
    }

    pub(super) fn worktrees_open(&self) -> bool {
        self.dock_state.flyouts.hover.open == Some(Flyout::Worktrees)
    }

    fn flyout_rows(&self, flyout: Flyout, cx: &Context<Self>) -> Vec<Vec<MenuRow>> {
        match flyout {
            Flyout::Agents => self.agent_rows(cx),
            Flyout::NewItem => self.new_item_rows(cx),
            Flyout::KeepAwake => self.keep_awake_rows(cx),
            Flyout::Screenshots | Flyout::Worktrees => Vec::new(),
        }
    }

    /// `button`, resting on which opens `flyout`.
    pub(super) fn flyout_trigger(
        &self,
        flyout: Flyout,
        button: impl IntoElement,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let hover = &self.dock_state.flyouts.hover;
        div()
            .id(flyout.trigger())
            .relative()
            .flex_none()
            .on_hover(cx.listener(move |view, over: &bool, window, cx| {
                view.hover_flyout(flyout, HoverPart::Trigger, *over, window, cx);
            }))
            .child(button)
            .child(hover.track(flyout, HoverPart::Trigger))
    }

    /// The card of a flyout that is no menu, while it is open or slides back.
    pub(super) fn flyout_card(
        &self,
        flyout: Flyout,
        horizontal: bool,
        content: impl FnOnce() -> Stateful<Div>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let state = &self.dock_state.flyouts;
        let open = state.hover.open == Some(flyout);
        let slide = state.slides.get(&flyout).copied();
        let slide = slide.filter(|slide| !slide.gone(cx) && (open || horizontal))?;
        let card = content()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(open, |card| {
                card.on_hover(cx.listener(move |view, over: &bool, window, cx| {
                    view.hover_flyout(flyout, HoverPart::Card, *over, window, cx);
                }))
                .on_mouse_down_out(
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        // Neither a question the card asked, a menu opened
                        // from it nor its own button is a press elsewhere.
                        let hover = &view.dock_state.flyouts.hover;
                        let own = hover.area(flyout, HoverPart::Trigger);
                        if window.has_active_prompt()
                            || flyout == Flyout::Worktrees && view.worktrees_ask()
                            || own.contains(&event.position)
                            || design::menu_covers(event.position, window, cx)
                        {
                            return;
                        }
                        view.close_flyout(window, cx);
                    }),
                )
                .child(state.hover.track(flyout, HoverPart::Card))
                .child(self.drag_out(cx))
            });
        if horizontal {
            let bar = Rc::clone(&state.bar);
            Some(design::attached(move || bar.get(), slide, card, cx))
        } else {
            let trigger = state.hover.locate(flyout, HoverPart::Trigger);
            Some(design::beside(trigger, card))
        }
    }

    /// An invisible child of the open card that closes it, to show where
    /// something dragged out of it can land. Selecting text is no such drag.
    fn drag_out(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let pressed = Rc::clone(&self.dock_state.flyouts.pressed);
        let view = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |area, (), window, _| {
                let press = Rc::clone(&pressed);
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        press.set(
                            event.button == MouseButton::Left && area.contains(&event.position),
                        );
                    }
                });
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && pressed.get()
                        && event.pressed_button == Some(MouseButton::Left)
                        && !area.contains(&event.position)
                        && !design::in_field(window)
                    {
                        pressed.set(false);
                        let _ = view.update(cx, |view, cx| view.close_flyout(window, cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn hover_flyout(
        &mut self,
        flyout: Flyout,
        part: HoverPart,
        over: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A pick, a key or a press elsewhere closed the menu meanwhile.
        if let Some(open) = self.dock_state.flyouts.hover.open
            && !self.flyout_shows(open, window, cx)
        {
            self.dock_state.flyouts.hover.close();
        }
        match self.dock_state.flyouts.hover.hover(flyout, part, over) {
            Next::Keep => {}
            Next::Cancel => self.dock_state.flyouts.timer = None,
            Next::Wait(due) => self.await_flyout(due, window, cx),
        }
    }

    fn await_flyout(&mut self, due: Due<Flyout>, window: &mut Window, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(due.after);
        self.dock_state.flyouts.timer = Some(cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = update_in_window(&view, cx, |view, window, cx| match due.does {
                // A picked menu row can leave the pointer over another button.
                Does::Open(_) if view.worktrees_hold() => {}
                Does::Open(flyout) => view.open_flyout(flyout, window, cx),
                Does::Close => view.leave_flyout(window, cx),
            });
        }));
    }

    /// The Worktrees card has a question open or on its way, which resting on
    /// another button must not put away.
    fn worktrees_hold(&self) -> bool {
        self.dock_state.flyouts.hover.open == Some(Flyout::Worktrees) && self.worktrees_ask()
    }

    fn leave_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.dock_state.flyouts.hover.open else {
            return;
        };
        let worktrees = open == Flyout::Worktrees;
        // Work with several steps stays too.
        let typing = worktrees && (self.creates_worktree() || self.typing_in_worktrees(window, cx));
        let asks = worktrees && self.worktrees_ask();
        let hover = &mut self.dock_state.flyouts.hover;
        match hover.leave(open.menu().is_some(), typing, asks, window, cx) {
            Leave::Stay => {}
            Leave::Close => self.close_flyout(window, cx),
            Leave::Again(due) => self.await_flyout(due, window, cx),
        }
    }

    pub(super) fn open_flyout(
        &mut self,
        flyout: Flyout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.flyout_shows(flyout, window, cx) {
            return;
        }
        // Not while something is dragged, nor over another open menu.
        let own = self.dock_state.flyouts.hover.open.and_then(Flyout::menu);
        let own = own.is_some_and(|id| design::menu_shows(id, window, cx));
        if self.dock_state.background.is_some() || design::menu_open(window, cx) && !own {
            return;
        }
        if !self.flyout_enabled(flyout) {
            return;
        }
        self.close_flyout(window, cx);
        self.dock_state.flyouts.hover.show(flyout);
        match flyout {
            Flyout::Agents => {
                // Asked again each time, so a CLI installed meanwhile appears.
                let _ = self.requests.try_send(Request::RefreshAgents {
                    folder: self.folder.clone(),
                });
                self.open_flyout_menu(flyout, "Start an agent", 176.0, window, cx);
            }
            Flyout::NewItem => {
                self.renew_skills_menu(window, cx);
                self.open_flyout_menu(flyout, "Notes, areas and skills", 236.0, window, cx);
            }
            Flyout::KeepAwake => {
                // Legacy: wider where it also offers the screen or the lid.
                let status = self.shown_keep_awake();
                let width = if status.screen.is_some() || status.lid.is_some() {
                    212.0
                } else {
                    148.0
                };
                self.open_flyout_menu(flyout, "Keep awake duration", width, window, cx);
            }
            Flyout::Screenshots | Flyout::Worktrees => {
                self.dock_state
                    .flyouts
                    .slides
                    .insert(flyout, Slide::opening());
                self.dock_state.flyouts.escape = Some(Self::escape_closes(window, cx));
                if flyout == Flyout::Worktrees {
                    self.worktrees_shown(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// How high the card of `flyout` gets before it scrolls.
    pub(super) fn popup_height(&self, flyout: Flyout, horizontal: bool, window: &Window) -> Pixels {
        let hover = &self.dock_state.flyouts.hover;
        let beside = (!horizontal).then(|| hover.area(flyout, HoverPart::Trigger));
        design::popup_height(beside, window)
    }

    /// Whether the button of `flyout` is there and works.
    fn flyout_enabled(&self, flyout: Flyout) -> bool {
        match flyout {
            Flyout::Agents | Flyout::NewItem | Flyout::Worktrees => self.editable_epoch().is_some(),
            Flyout::KeepAwake => true,
            Flyout::Screenshots => self.has_screenshots(),
        }
    }

    fn open_flyout_menu(
        &mut self,
        flyout: Flyout,
        label: &'static str,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &self.dock_state.flyouts;
        let button = state.hover.area(flyout, HoverPart::Trigger);
        let menu = Menu {
            id: flyout.menu().unwrap_or_default().into(),
            label: label.into(),
            groups: self.flyout_rows(flyout, cx),
            at: if self.toolbar_horizontal(window, cx) {
                At::Bar(Bar {
                    bounds: Rc::clone(&state.bar),
                    button,
                    in_row: flyout == Flyout::Agents,
                })
            } else {
                At::Left(button, width)
            },
        };
        let view = cx.weak_entity();
        design::show_flyout(
            menu,
            move |over, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.hover_flyout(flyout, HoverPart::Card, over, window, cx);
                });
            },
            window,
            cx,
        );
    }

    /// A card without the keyboard still closes with Escape, which then does
    /// nothing else. One that has it knows better what Escape closes first.
    fn escape_closes(window: &Window, cx: &mut Context<Self>) -> Subscription {
        let (view, shown) = (cx.weak_entity(), window.window_handle());
        cx.intercept_keystrokes(move |event, window, cx| {
            if event.keystroke.key != "escape"
                || window.window_handle() != shown
                || window.has_active_prompt()
                || design::menu_open(window, cx)
            {
                return;
            }
            let closed = view.update(cx, |view, cx| {
                if view.worktrees_have_keyboard(window, cx) {
                    return false;
                }
                view.close_flyout(window, cx);
                true
            });
            if closed.unwrap_or_default() {
                cx.stop_propagation();
            }
        })
    }

    /// What the menus offer may change while they are open.
    pub(super) fn refresh_flyouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A popup goes with its button.
        let open = self.dock_state.flyouts.hover.open;
        if open.is_some_and(|open| !self.flyout_enabled(open)) {
            self.close_flyout(window, cx);
        }
        self.refresh_skills_menu(window, cx);
        self.refill_worktree_create(window, cx);
        self.tell_lid_refusal(window, cx);
        for flyout in [Flyout::Agents, Flyout::NewItem, Flyout::KeepAwake] {
            if let Some(id) = flyout.menu()
                && design::menu_shows(id, window, cx)
            {
                design::update_menu(id, self.flyout_rows(flyout, cx), window, cx);
            }
        }
    }

    /// Closes the open card, whichever it is.
    pub(super) fn close_flyout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.dock_state.flyouts;
        state.timer = None;
        let Some(open) = state.hover.close() else {
            return;
        };
        match open.menu() {
            Some(id) => design::close_menu_called(id, window, cx),
            None => {
                state.slides.insert(open, Slide::closing());
                state.escape = None;
                if open == Flyout::Worktrees {
                    self.worktrees_hidden(window, cx);
                }
            }
        }
        cx.notify();
    }
}
