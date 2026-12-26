//! The mouse, the wheel and the keyboard of a page.
use super::{Page, host};
use cate_protocol::browser_host::{
    PageClickRequest, PageEditCommand, PageKey, PageKeyModifiers, PageKeyPress, PageKeyUse,
    PageMouse, PageMouseAction, PageMouseButton, PagePointer, PageScrollRequest, ProbeFrameStatus,
};
use cef::{
    Browser, ImplBrowser, ImplBrowserHost, ImplFrame, KeyEvent, KeyEventType, MouseButtonType,
    MouseEvent, sys::cef_event_flags_t as Flags,
};
use serde_json::json;
use std::{
    rc::Rc,
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};

mod codes;
mod drag;
use codes::{Physical, commands, physical};

/// What became of a press, and the text the page copied while it handled it.
pub(in super::super) type Pressed = Result<(PageKeyUse, Option<String>), ProbeFrameStatus>;

/// Clicks this close in time and place count together.
const AGAIN: Duration = Duration::from_millis(500);
const NEAR: i32 = 4;

#[derive(Default)]
pub(super) struct Keys {
    /// The press the page has not answered yet.
    waiting: Option<Waiting>,
    held: Vec<PageMouseButton>,
    last_click: Option<(Instant, PageMouseButton, i32, i32, i32)>,
    /// Parts of a point the wheel has not moved yet.
    wheel: (f32, f32),
    /// Where the pointer was last.
    pointer: (i32, i32),
    dragged: Option<drag::Dragged>,
    /// Where the files are that the person drags over the page.
    pub(super) dropping: Option<super::files::Dropping>,
}

struct Waiting {
    press: PageKeyPress,
    /// The page used nothing of it.
    left_alone: bool,
    copies_before: i64,
    reply: SyncSender<Pressed>,
}

impl Keys {
    /// The old document never answers.
    pub(super) fn page_left(&mut self) {
        self.held.clear();
        self.dragged = None;
        self.dropping = None;
        if let Some(waiting) = self.waiting.take() {
            let _ = waiting.reply.send(Ok((PageKeyUse::Unknown, None)));
        }
    }
}

fn flag(flags: Flags) -> u32 {
    flags.0
}

fn flags(held: PageKeyModifiers) -> u32 {
    [
        (held.shift, Flags::EVENTFLAG_SHIFT_DOWN),
        (held.control, Flags::EVENTFLAG_CONTROL_DOWN),
        (held.option, Flags::EVENTFLAG_ALT_DOWN),
        (held.command, Flags::EVENTFLAG_COMMAND_DOWN),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(0, |flags, (_, bit)| flags | flag(bit))
}

fn button_flag(button: PageMouseButton) -> u32 {
    flag(match button {
        PageMouseButton::Left => Flags::EVENTFLAG_LEFT_MOUSE_BUTTON,
        PageMouseButton::Middle => Flags::EVENTFLAG_MIDDLE_MOUSE_BUTTON,
        PageMouseButton::Right => Flags::EVENTFLAG_RIGHT_MOUSE_BUTTON,
        PageMouseButton::Back => Flags::CEF_EVENTFLAG_BACK_MOUSE_BUTTON,
        PageMouseButton::Forward => Flags::CEF_EVENTFLAG_FORWARD_MOUSE_BUTTON,
    })
}

impl Page {
    pub(super) fn at(&self, x: u16, y: u16) -> Result<(i32, i32), ProbeFrameStatus> {
        let state = self.state();
        if x >= state.size.0 || y >= state.size.1 {
            return Err(ProbeFrameStatus::Stale);
        }
        let point = |pixels: u16| (f32::from(pixels) / state.scale) as i32;
        Ok((point(x), point(y)))
    }

    /// A move of the pointer to where it is, as DevTools takes it.
    pub(super) fn still_pointer(&self) -> serde_json::Value {
        let keys = self.keys.borrow();
        let (x, y) = keys.pointer;
        serde_json::json!({ "type": "mouseMoved", "x": x, "y": y })
    }

    /// The page the person works in has the keyboard; the others have not.
    fn focus(&self, browser: &Browser) {
        let others = super::PAGES.with_borrow(|pages| {
            pages
                .values()
                .filter(|page| page.key != self.key)
                .cloned()
                .collect::<Vec<_>>()
        });
        for page in others {
            if std::mem::take(&mut page.state().focused)
                && let Some(host) = page.host()
            {
                host.set_focus(0);
            }
        }
        let focused = std::mem::replace(&mut self.state().focused, true);
        if !focused && let Some(host) = browser.host() {
            host.set_focus(1);
        }
    }

    pub(in super::super) fn mouse(
        &self,
        navigation: u64,
        events: &[PageMouse],
    ) -> Result<(), ProbeFrameStatus> {
        let browser = self.current(navigation)?;
        let host = browser.host().ok_or(ProbeFrameStatus::Unavailable)?;
        for event in events {
            if event.action == PageMouseAction::Leave {
                host.send_mouse_move_event(Some(&MouseEvent::default()), 1);
                continue;
            }
            let (x, y) = self.at(event.x, event.y)?;
            let mut keys = self.keys.borrow_mut();
            let held = keys
                .held
                .iter()
                .fold(flags(event.modifiers), |held, button| {
                    held | button_flag(*button)
                });
            let mut sent = MouseEvent {
                x,
                y,
                modifiers: held,
            };
            keys.pointer = (x, y);
            let (button, up) = match event.action {
                PageMouseAction::Down(button) => (button, false),
                PageMouseAction::Up(button) => (button, true),
                PageMouseAction::Move | PageMouseAction::Leave => {
                    drop(keys);
                    if !self.drag_to(&host, &sent) {
                        host.send_mouse_move_event(Some(&sent), 0);
                    }
                    continue;
                }
            };
            keys.held.retain(|held| *held != button);
            let clicks = if up {
                sent.modifiers &= !button_flag(button);
                keys.last_click.map_or(1, |(.., clicks)| clicks)
            } else {
                keys.held.push(button);
                sent.modifiers |= button_flag(button);
                let clicks = match keys.last_click {
                    Some((when, last, at_x, at_y, clicks))
                        if last == button
                            && when.elapsed() < AGAIN
                            && (at_x - x).abs() <= NEAR
                            && (at_y - y).abs() <= NEAR =>
                    {
                        clicks % 3 + 1
                    }
                    _ => 1,
                };
                keys.last_click = Some((Instant::now(), button, x, y, clicks));
                clicks
            };
            drop(keys);
            if !up {
                self.focus(&browser);
            }
            let button = match button {
                PageMouseButton::Left => MouseButtonType::LEFT,
                PageMouseButton::Middle => MouseButtonType::MIDDLE,
                PageMouseButton::Right => MouseButtonType::RIGHT,
                PageMouseButton::Back => MouseButtonType::BACK,
                PageMouseButton::Forward => MouseButtonType::FORWARD,
            };
            if up && button == MouseButtonType::LEFT && self.drop_at(&host, &sent) {
                continue;
            }
            host.send_mouse_click_event(Some(&sent), button, up.into(), clicks);
        }
        Ok(())
    }

    pub(in super::super) fn click(
        &self,
        request: PageClickRequest,
    ) -> Result<(), ProbeFrameStatus> {
        let event = |action| PageMouse {
            action,
            modifiers: PageKeyModifiers::default(),
            x: request.x,
            y: request.y,
        };
        self.mouse(
            request.navigation,
            &[
                event(PageMouseAction::Move),
                event(PageMouseAction::Down(PageMouseButton::Left)),
                event(PageMouseAction::Up(PageMouseButton::Left)),
            ],
        )
    }

    pub(in super::super) fn pointer(
        &self,
        navigation: u64,
        x: u16,
        y: u16,
        pointer: PagePointer,
    ) -> Result<(), ProbeFrameStatus> {
        let action = match pointer {
            PagePointer::Move => PageMouseAction::Move,
            PagePointer::Down => PageMouseAction::Down(PageMouseButton::Left),
            PagePointer::Up => PageMouseAction::Up(PageMouseButton::Left),
        };
        let modifiers = PageKeyModifiers::default();
        self.mouse(
            navigation,
            &[PageMouse {
                action,
                modifiers,
                x,
                y,
            }],
        )
    }

    pub(in super::super) fn scroll(
        &self,
        request: PageScrollRequest,
    ) -> Result<(), ProbeFrameStatus> {
        let browser = self.current(request.navigation)?;
        let (x, y) = self.at(request.x, request.y)?;
        let scale = self.state().scale;
        let (across, down) = {
            let wheel = &mut self.keys.borrow_mut().wheel;
            // Chromium counts toward the top and left.
            wheel.0 -= request.delta_x as f32 / scale;
            wheel.1 -= request.delta_y as f32 / scale;
            let whole = (wheel.0.trunc(), wheel.1.trunc());
            *wheel = (wheel.0 - whole.0, wheel.1 - whole.1);
            (whole.0 as i32, whole.1 as i32)
        };
        if (across, down) != (0, 0)
            && let Some(host) = browser.host()
        {
            let event = MouseEvent {
                x,
                y,
                modifiers: flag(Flags::EVENTFLAG_PRECISION_SCROLLING_DELTA),
            };
            host.send_mouse_wheel_event(Some(&event), across, down);
        }
        Ok(())
    }

    pub(in super::super) fn key(
        &self,
        navigation: u64,
        key: PageKey,
    ) -> Result<(), ProbeFrameStatus> {
        let browser = self.current(navigation)?;
        self.focus(&browser);
        let named = match key {
            PageKey::Text(text) => {
                let mut characters = text.chars();
                if let (Some(character), None) = (characters.next(), characters.next())
                    && character.is_ascii()
                {
                    let held = PageKeyModifiers {
                        shift: character.is_ascii_uppercase(),
                        ..PageKeyModifiers::default()
                    };
                    self.type_key(&text, &codes::code(character), held, false);
                } else {
                    // No key of a keyboard has these characters.
                    self.call("Input.insertText", json!({ "text": text }), |_| ());
                }
                return Ok(());
            }
            PageKey::Enter => "Enter",
            PageKey::Backspace => "Backspace",
            PageKey::Delete => "Delete",
            PageKey::Tab => "Tab",
            PageKey::Left => "ArrowLeft",
            PageKey::Right => "ArrowRight",
            PageKey::Up => "ArrowUp",
            PageKey::Down => "ArrowDown",
            PageKey::Home => "Home",
            PageKey::End => "End",
        };
        self.type_key(named, named, PageKeyModifiers::default(), false);
        Ok(())
    }

    /// Presses and lets go of a key whose use nobody waits for.
    fn type_key(&self, key: &str, code: &str, held: PageKeyModifiers, repeat: bool) {
        let Physical { mac, windows, text } = physical(key, code);
        // Command and Control type nothing.
        let text = text.filter(|_| !held.command && !held.control);
        let modifiers = u8::from(held.option)
            | u8::from(held.control) << 1
            | u8::from(held.command) << 2
            | u8::from(held.shift) << 3;
        let event = |kind: &str| {
            json!({
                "type": kind,
                "key": key,
                "code": code,
                "modifiers": modifiers,
                "windowsVirtualKeyCode": windows,
                "nativeVirtualKeyCode": mac,
            })
        };
        let mut down = event(if text.is_some() {
            "keyDown"
        } else {
            "rawKeyDown"
        });
        down["autoRepeat"] = repeat.into();
        down["commands"] = json!(commands(key, held));
        if let Some(text) = text {
            down["text"] = text.into();
        }
        self.call("Input.dispatchKeyEvent", down, |_| ());
        self.call("Input.dispatchKeyEvent", event("keyUp"), |_| ());
    }

    pub(in super::super) fn press(
        self: &Rc<Self>,
        navigation: u64,
        press: PageKeyPress,
        reply: SyncSender<Pressed>,
    ) {
        let browser = match self.current(navigation) {
            Ok(browser) => browser,
            Err(status) => return drop(reply.send(Err(status))),
        };
        if self.keys.borrow().waiting.is_some() {
            // What this press lends or takes must not mix with an earlier one.
            return drop(reply.send(Err(ProbeFrameStatus::Busy)));
        }
        self.focus(&browser);
        // As in every browser, a page cannot keep a person in full screen.
        if press.key == "Escape"
            && let Some(host) = browser.host()
            && host.is_fullscreen() != 0
        {
            // The page stays the size of its panel, so no resize follows.
            host.exit_fullscreen(0);
            return drop(reply.send(Ok((PageKeyUse::Used, None))));
        }
        let waits = press.answer || press.copies() || press.pastes();
        if !waits {
            self.type_key(&press.key, &press.code, press.modifiers, press.repeat);
            return drop(reply.send(Ok((PageKeyUse::Unknown, None))));
        }
        if press.pastes() {
            self.lend(press.clipboard.as_deref());
        } else {
            host().set_pasteboard(press.clipboard.as_deref());
        }
        let command = press.edit_command();
        let physical = physical(&press.key, &press.code);
        let modifiers = flags(press.modifiers)
            | if press.repeat {
                flag(Flags::EVENTFLAG_IS_REPEAT)
            } else {
                0
            };
        self.keys.borrow_mut().waiting = Some(Waiting {
            press,
            left_alone: false,
            copies_before: host().pasteboard_changes(),
            reply,
        });
        if let Some(command) = command {
            self.edit(command);
            return self.settle_edit(PageKeyUse::Used);
        }
        let Some(host) = browser.host() else { return };
        let character = physical.character();
        let mut event = KeyEvent {
            modifiers,
            windows_key_code: physical.windows,
            native_key_code: physical.mac,
            character,
            unmodified_character: character,
            ..KeyEvent::default()
        };
        for kind in [KeyEventType::KEYDOWN, KeyEventType::KEYUP] {
            event.type_ = kind;
            host.send_key_event(Some(&event));
        }
    }

    /// Chromium gives back a key the page did not use. The release comes back
    /// last, also when the page used the press.
    pub(super) fn key_came_back(self: &Rc<Self>, released: bool) {
        let press = {
            let mut keys = self.keys.borrow_mut();
            let Some(waiting) = &mut keys.waiting else {
                return;
            };
            if !released {
                waiting.left_alone = true;
                return;
            }
            waiting.press.clone()
        };
        let left_alone = self
            .keys
            .borrow()
            .waiting
            .as_ref()
            .is_some_and(|waiting| waiting.left_alone);
        if !left_alone {
            return self.settle_edit(PageKeyUse::Used);
        }
        if press.copies() {
            self.edit(if press.key.eq_ignore_ascii_case("x") {
                PageEditCommand::Cut
            } else {
                PageEditCommand::Copy
            });
            return self.settle_edit(PageKeyUse::Used);
        }
        if press.pastes() {
            self.edit(PageEditCommand::Paste);
            return self.settle_edit(PageKeyUse::Used);
        }
        self.pressed(PageKeyUse::Unused);
    }

    fn edit(&self, command: PageEditCommand) {
        let Some(frame) = self.browser().and_then(|browser| browser.focused_frame()) else {
            return;
        };
        match command {
            PageEditCommand::Cut => frame.cut(),
            PageEditCommand::Copy => frame.copy(),
            PageEditCommand::Paste => frame.paste(),
        }
    }

    /// Waits until the page has done the edit: what comes after it in the
    /// page's own queue is done too.
    fn settle_edit(self: &Rc<Self>, used: PageKeyUse) {
        let key = self.key;
        let settled = move |_| {
            if let Some(page) = super::get(key) {
                page.pressed(used);
            }
        };
        let params = json!({
            "expression": "new Promise(done => setTimeout(done, 20))",
            "awaitPromise": true,
        });
        self.call("Runtime.evaluate", params, settled);
    }

    fn pressed(&self, used: PageKeyUse) {
        let Some(waiting) = self.keys.borrow_mut().waiting.take() else {
            return;
        };
        let changed = host().pasteboard_changes() != waiting.copies_before;
        let copied = (changed && waiting.press.copies())
            .then(|| host().pasteboard())
            .flatten()
            .filter(|text| !text.is_empty());
        host().set_pasteboard(None);
        let _ = waiting.reply.send(Ok((used, copied)));
    }

    /// The page did not finish in time. Nothing may be read or written for
    /// this press any more.
    pub(in super::super) fn give_up_press(&self) {
        self.pressed(PageKeyUse::Unknown);
    }
}
