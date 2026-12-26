//! The mouse in a page: hover, every button with its modifiers, and drags
//! that go on outside the page until the button is released.

use super::{
    BrowserSurface, BrowserVisual, PageGeometry, PaintedPage, WorkspaceCanvas,
    page_requests::{page_takes, say_too_much},
};
use crate::native_ui::worker::{BrowserCanvasDemand, GivenFiles, PagePicked, Request};
use cate_model::{NodeId, PanelId};
use cate_protocol::browser_host::{
    PageFilesUse, PageKeyModifiers, PageMouse, PageMouseAction, PageMouseButton, PageState,
};
use gpui_kit::{
    App, ClickEvent, Context, CursorStyle, DispatchPhase, Div, DragMoveEvent, ExternalPaths,
    FocusHandle, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    NavigationDirection, Pixels, Point, Stateful, WeakEntity, Window, prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

impl PageGeometry {
    /// The nearest place in the page.
    fn nearest(self, position: Point<Pixels>) -> (u16, u16) {
        let offset = position - self.bounds.origin;
        let side = |offset: Pixels, extent: Pixels, side: u16| {
            let fraction = f64::from(offset.as_f32()) / f64::from(extent.as_f32());
            (fraction * f64::from(side)).clamp(0.0, f64::from(side - 1)) as u16
        };
        (
            side(offset.x, self.bounds.size.width, self.viewport.width),
            side(offset.y, self.bounds.size.height, self.viewport.height),
        )
    }
}

impl BrowserVisual {
    pub(super) fn press(&mut self, generation: u64, button: PageMouseButton) {
        match &mut self.pressed {
            Some((pressed, buttons)) if *pressed == generation => buttons.push(button),
            _ => self.pressed = Some((generation, vec![button])),
        }
    }

    /// Whether the page got the press this release belongs to.
    pub(super) fn release(&mut self, generation: u64, button: PageMouseButton) -> bool {
        let Some((pressed, buttons)) = &mut self.pressed else {
            return false;
        };
        let known = *pressed == generation;
        let held = buttons.len();
        buttons.retain(|held| *held != button);
        let released = known && buttons.len() < held;
        if buttons.is_empty() || !known {
            self.pressed = None;
        }
        released
    }

    fn drags(&self, generation: u64) -> bool {
        self.pressed
            .as_ref()
            .is_some_and(|(pressed, _)| *pressed == generation)
    }
}

/// GPUI already makes a Control click a right click.
fn button(button: MouseButton) -> PageMouseButton {
    match button {
        MouseButton::Left => PageMouseButton::Left,
        MouseButton::Middle => PageMouseButton::Middle,
        MouseButton::Right => PageMouseButton::Right,
        MouseButton::Navigate(NavigationDirection::Back) => PageMouseButton::Back,
        MouseButton::Navigate(NavigationDirection::Forward) => PageMouseButton::Forward,
    }
}

fn held(modifiers: Modifiers) -> PageKeyModifiers {
    PageKeyModifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        option: modifiers.alt,
        command: modifiers.platform,
    }
}

/// The Mac's pointer for a CSS cursor. It has none for the names left out.
fn pointer(css: &str) -> CursorStyle {
    match css {
        "pointer" => CursorStyle::PointingHand,
        "text" => CursorStyle::IBeam,
        "vertical-text" => CursorStyle::IBeamCursorForVerticalLayout,
        "crosshair" | "cell" => CursorStyle::Crosshair,
        "grab" | "move" | "all-scroll" => CursorStyle::OpenHand,
        "grabbing" => CursorStyle::ClosedHand,
        "not-allowed" | "no-drop" => CursorStyle::OperationNotAllowed,
        "alias" => CursorStyle::DragLink,
        "copy" => CursorStyle::DragCopy,
        "context-menu" => CursorStyle::ContextualMenu,
        "e-resize" => CursorStyle::ResizeRight,
        "w-resize" => CursorStyle::ResizeLeft,
        "n-resize" => CursorStyle::ResizeUp,
        "s-resize" => CursorStyle::ResizeDown,
        "ew-resize" => CursorStyle::ResizeLeftRight,
        "ns-resize" => CursorStyle::ResizeUpDown,
        "nwse-resize" | "nw-resize" | "se-resize" => CursorStyle::ResizeUpLeftDownRight,
        "nesw-resize" | "ne-resize" | "sw-resize" => CursorStyle::ResizeUpRightDownLeft,
        "col-resize" => CursorStyle::ResizeColumn,
        "row-resize" => CursorStyle::ResizeRow,
        _ => CursorStyle::Arrow,
    }
}

/// One Browser page in a window, for its mouse handlers.
#[derive(Clone)]
pub(super) struct MousePage {
    pub panel: PanelId,
    pub node: Option<NodeId>,
    pub visual: Rc<RefCell<BrowserVisual>>,
    pub painted: Rc<Cell<Option<PaintedPage>>>,
    pub focus: FocusHandle,
}

impl MousePage {
    pub(super) fn listen(
        &self,
        page: Stateful<Div>,
        surface: &BrowserSurface,
        cx: &Context<WorkspaceCanvas>,
    ) -> Stateful<Div> {
        let (down, moved, left) = (self.clone(), self.clone(), self.clone());
        let (over, dropped) = (self.clone(), self.clone());
        let shape = {
            let visual = surface.visual.borrow();
            pointer(&visual.state.cursor)
        };
        page.cursor(shape)
            .on_any_mouse_down(
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.press_page(&down, event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, window, _| {
                let Some(page) = moved.painted.get() else {
                    return;
                };
                // A drag that began in the page is followed while painting.
                if !moved.visual.borrow().drags(page.generation)
                    && event.pressed_button.is_none()
                    && let Some(at) = page.geometry.position(event.position)
                {
                    view.send_page_mouse(
                        &moved,
                        page,
                        PageMouseAction::Move,
                        event.modifiers,
                        at,
                        window,
                    );
                }
            }))
            .on_hover(cx.listener(move |view, hovered: &bool, window, _| {
                if let Some(page) = left.painted.get()
                    && !hovered
                    && !left.visual.borrow().drags(page.generation)
                {
                    let none = Modifiers::default();
                    view.send_page_mouse(&left, page, PageMouseAction::Leave, none, (0, 0), window);
                }
            }))
            .on_drag_move(cx.listener(
                move |view, drag: &DragMoveEvent<ExternalPaths>, window, cx| {
                    let paths = drag.drag(cx).paths().to_vec();
                    view.drag_files_over_page(&over, &paths, drag.event.position, window);
                },
            ))
            .on_drop(cx.listener(move |view, drop: &ExternalPaths, window, cx| {
                view.drop_files_on_page(&dropped, drop.paths(), window, cx);
                cx.stop_propagation();
            }))
            // The click belongs to the page, not to what holds the panel.
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
    }

    /// Files dragged over the page that are gone again, with their drag.
    pub(super) fn files_left(&self, view: &WorkspaceCanvas, window: &Window, cx: &App) {
        if !cx.has_active_drag() && self.visual.borrow_mut().files_over.take().is_some() {
            let none = GivenFiles::Paths(Vec::new());
            view.give_page_files(self, PageFilesUse::Leave, (0, 0), none, window);
        }
    }

    /// Follows a drag from the page wherever it goes. Call it while painting.
    pub(super) fn follow_drag(self, view: WeakEntity<WorkspaceCanvas>, window: &mut Window) {
        let (moved, on_move) = (self.clone(), view.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && let Some(page) = moved.painted.get()
                && moved.visual.borrow().drags(page.generation)
            {
                let at = page.geometry.nearest(event.position);
                let _ = on_move.update(cx, |view, _| {
                    view.send_page_mouse(
                        &moved,
                        page,
                        PageMouseAction::Move,
                        event.modifiers,
                        at,
                        window,
                    );
                });
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let Some(page) = self.painted.get() else {
                return;
            };
            let released = {
                let mut visual = self.visual.borrow_mut();
                let as_pressed = button(event.button);
                // Control can be let go before the button.
                [as_pressed, PageMouseButton::Right]
                    .into_iter()
                    .take(1 + usize::from(as_pressed == PageMouseButton::Left))
                    .find(|button| visual.release(page.generation, *button))
            };
            if let Some(released) = released {
                let at = page.geometry.nearest(event.position);
                let _ = view.update(cx, |view, _| {
                    view.send_page_mouse(
                        &self,
                        page,
                        PageMouseAction::Up(released),
                        event.modifiers,
                        at,
                        window,
                    );
                });
            }
        });
    }
}

impl WorkspaceCanvas {
    fn press_page(
        &mut self,
        on: &MousePage,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = on.painted.get() else {
            return;
        };
        let Some(at) = page.geometry.position(event.position) else {
            return;
        };
        if self
            .visible_browser_demand(&on.panel, page.generation, window)
            .is_none()
        {
            return;
        }
        self.select_pane(on.node.clone(), &on.panel);
        self.terminal_focus = None;
        self.terminal_keys.observe(None);
        self.retire_terminal_ime();
        {
            let mut visual = on.visual.borrow_mut();
            visual.retire_keyboard_focus();
            visual.autofill_offer = None;
            visual.focused_generation = Some(page.generation);
            visual.ime_anchor = Some(event.position);
            visual.act();
        }
        on.focus.focus(window, cx);
        if page.keyboard_input {
            let _ = self.browser_keyboard_focus(&on.panel, window, cx);
        }
        // A click that only brings the window to the front stays outside.
        if page.mouse && window.is_window_active() {
            let button = button(event.button);
            on.visual.borrow_mut().press(page.generation, button);
            self.send_page_mouse(
                on,
                page,
                PageMouseAction::Down(button),
                event.modifiers,
                at,
                window,
            );
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag_files_over_page(
        &mut self,
        on: &MousePage,
        paths: &[PathBuf],
        position: Point<Pixels>,
        window: &Window,
    ) {
        let at = on
            .painted
            .get()
            .and_then(|page| page.geometry.position(position));
        let before = std::mem::replace(&mut on.visual.borrow_mut().files_over, at);
        let (used, at, paths) = match at {
            Some(at) if before != Some(at) => (PageFilesUse::Over, at, paths.to_vec()),
            None if before.is_some() => (PageFilesUse::Leave, (0, 0), Vec::new()),
            _ => return,
        };
        self.give_page_files(on, used, at, GivenFiles::Paths(paths), window);
    }

    fn drop_files_on_page(
        &mut self,
        on: &MousePage,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        on.visual.borrow_mut().files_over = None;
        let at = on
            .painted
            .get()
            .and_then(|page| page.geometry.position(window.mouse_position()));
        let Some(at) = at else { return };
        let paths = GivenFiles::Paths(paths.to_vec());
        if let GivenFiles::Paths(files) = &paths
            && !page_takes(files)
        {
            let none = GivenFiles::Paths(Vec::new());
            self.give_page_files(on, PageFilesUse::Leave, (0, 0), none, window);
            return say_too_much(window, cx);
        }
        self.give_page_files(on, PageFilesUse::Drop, at, paths, window);
    }

    fn give_page_files(
        &self,
        on: &MousePage,
        used: PageFilesUse,
        at: (u16, u16),
        files: GivenFiles,
        window: &Window,
    ) {
        if let Some(page) = on.painted.get()
            && page.mouse
            && let Some(demand) = self.visible_browser_demand(&on.panel, page.generation, window)
        {
            let _ = self.requests.try_send(Request::BrowserPageAnswer {
                folder: self.folder.clone(),
                demand,
                id: 0,
                picked: PagePicked::Given(used, at, files),
            });
        }
    }

    fn send_page_mouse(
        &self,
        on: &MousePage,
        page: PaintedPage,
        action: PageMouseAction,
        modifiers: Modifiers,
        (x, y): (u16, u16),
        window: &Window,
    ) {
        if !page.mouse || !window.is_window_active() {
            return;
        }
        if let Some(demand) = self.visible_browser_demand(&on.panel, page.generation, window) {
            let _ = self.requests.try_send(Request::BrowserPageMouse {
                folder: self.folder.clone(),
                demand,
                event: PageMouse {
                    action,
                    modifiers: held(modifiers),
                    x,
                    y,
                },
            });
        }
    }

    pub fn browser_page_state(
        &mut self,
        demand: &BrowserCanvasDemand,
        mut state: PageState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A login that was sent off counts wherever the page is by now.
        if let Some(login) = state.submitted.take() {
            let _ = self.requests.try_send(Request::BrowserSubmitted {
                folder: self.folder.clone(),
                panel: demand.panel.clone(),
                login,
            });
        }
        let target = self.browser_target(&demand.panel);
        let Some(surface) = self.browser_surface.0.get(&demand.panel) else {
            return;
        };
        let request = state.request.take();
        let field = state.login.take();
        {
            let mut visual = surface.visual.borrow_mut();
            if visual.target != target || visual.demand.as_ref() != Some(demand) {
                return;
            }
            if visual.login_field != field {
                visual.login_field = field.clone();
                visual.autofill_offer = None;
                cx.notify();
                if let Some(field) = field {
                    let _ = self.requests.try_send(Request::BrowserLoginField {
                        folder: self.folder.clone(),
                        demand: demand.clone(),
                        field,
                    });
                }
            }
            if visual.state != state {
                visual.state = state;
                if visual.problem().is_some() {
                    // What was drawn last belongs to an earlier page.
                    visual.frame = None;
                }
                cx.notify();
            }
        }
        self.page_asks(demand, request, window, cx);
    }
}
