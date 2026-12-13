//! A key press with modifiers or an Edit command for one web page, and the
//! clipboard the page has while it handles that press.

use super::pdf_interaction::wait_for;
use cate_protocol::browser_host::{
    PageEditCommand, PageKeyModifiers, PageKeyPress, PageKeyUse, ProbeFrameStatus,
};
use servo::{
    ClipboardAction, ClipboardDelegate, Code, CompositionEvent, CompositionState, ImeEvent,
    InputEvent, InputEventId, InputEventResult, Key, KeyState, KeyboardEvent, Location, Modifiers,
    Servo, StringRequest, WebView,
};
use std::{
    cell::RefCell,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

/// How long a press waits for the page. Keys behind it wait too.
const DEADLINE: Duration = Duration::from_secs(2);

pub(in super::super) struct PressOutcome {
    pub used: PageKeyUse,
    pub copied: Option<String>,
}

/// The clipboard delegate of one web page. A script finds it empty and cannot
/// write it, except for what the press in flight lends and takes.
#[derive(Default)]
pub(super) struct PageClipboard(RefCell<Option<InFlight>>);

struct InFlight {
    event: InputEventId,
    /// Gone once the deadline has passed.
    access: Option<Access>,
    result: Option<InputEventResult>,
}

#[derive(Default)]
struct Access {
    lends: Option<String>,
    takes: bool,
    copied: Option<String>,
}

impl ClipboardDelegate for PageClipboard {
    /// Servo clears before a page writes its own copy.
    fn clear(&self, _: WebView) {
        self.with_access(|access| access.copied = None);
    }

    fn get_text(&self, _: WebView, request: StringRequest) {
        match self.with_access(|access| access.lends.clone()).flatten() {
            Some(text) => request.success(text),
            None => request.failure("the page may not read the clipboard".into()),
        }
    }

    fn set_text(&self, _: WebView, text: String) {
        self.with_access(|access| {
            if access.takes && !text.is_empty() {
                access.copied = Some(text);
            }
        });
    }
}

impl PageClipboard {
    fn with_access<T>(&self, act: impl FnOnce(&mut Access) -> T) -> Option<T> {
        let mut in_flight = self.0.borrow_mut();
        in_flight
            .as_mut()
            .filter(|press| press.result.is_none())?
            .access
            .as_mut()
            .map(act)
    }

    pub(super) fn input_handled(&self, event: InputEventId, result: InputEventResult) {
        if let Some(press) = self.0.borrow_mut().as_mut()
            && press.event == event
        {
            press.result = Some(result);
        }
    }

    /// The old document never answers, and the new one gets nothing lent.
    pub(super) fn page_left(&self) {
        self.0.take();
    }

    pub(super) fn press(
        &self,
        view: &WebView,
        servo: &Servo,
        events: &Receiver<()>,
        press: PageKeyPress,
    ) -> Result<PressOutcome, ProbeFrameStatus> {
        let command = press.edit_command().map(|command| match command {
            PageEditCommand::Cut => ClipboardAction::Cut,
            PageEditCommand::Copy => ClipboardAction::Copy,
            PageEditCommand::Paste => ClipboardAction::Paste,
        });
        let key = match command {
            Some(_) => None,
            None => Some(PressedKey::new(&press).ok_or(ProbeFrameStatus::Unavailable)?),
        };
        let typed = option_text(&press).map(str::to_owned);
        let takes = press.copies();
        let waits = press.answer || takes || press.clipboard.is_some() || typed.is_some();
        servo.spin_event_loop();
        let busy = self
            .0
            .borrow()
            .as_ref()
            .is_some_and(|press| press.result.is_none());
        if busy && waits {
            // The page still works on an earlier press. What this one lends
            // or takes must not mix with it.
            return Err(ProbeFrameStatus::Busy);
        }
        let event = view.notify_input_event(match (command, &key) {
            (Some(command), _) => InputEvent::EditingAction(command),
            (None, Some(key)) => key.event(KeyState::Down),
            (None, None) => return Err(ProbeFrameStatus::Unavailable),
        });
        let mut outcome = PressOutcome {
            used: PageKeyUse::Unknown,
            copied: None,
        };
        let mut left_alone = true;
        if waits {
            self.0.replace(Some(InFlight {
                event,
                access: Some(Access {
                    lends: press.clipboard,
                    takes,
                    copied: None,
                }),
                result: None,
            }));
            wait_for(servo, events, Instant::now() + DEADLINE, || {
                self.0
                    .borrow()
                    .as_ref()
                    .is_none_or(|press| press.result.is_some())
                    .then_some(())
            });
            if let Some(press) = self.0.borrow_mut().as_mut() {
                // Taken either way: nothing may read or write it any more.
                outcome.copied = press.access.take().and_then(|access| access.copied);
                if let Some(result) = press.result {
                    left_alone = !result.intersects(
                        InputEventResult::DefaultPrevented | InputEventResult::Consumed,
                    );
                    // Servo does not report a copy event the page handled.
                    outcome.used = if left_alone && outcome.copied.is_none() {
                        PageKeyUse::Unused
                    } else {
                        PageKeyUse::Used
                    };
                }
            }
        }
        if let Some(text) = typed
            && left_alone
        {
            insert_text(view, text);
            outcome.used = PageKeyUse::Used;
        }
        if let Some(key) = key {
            view.notify_input_event(key.event(KeyState::Up));
        }
        Ok(outcome)
    }
}

struct PressedKey {
    key: Key,
    code: Code,
    modifiers: Modifiers,
    repeat: bool,
}

impl PressedKey {
    fn new(press: &PageKeyPress) -> Option<Self> {
        Some(Self {
            key: press.key.parse().ok()?,
            code: press.code.parse().unwrap_or(Code::Unidentified),
            modifiers: modifiers(press.modifiers),
            repeat: press.repeat,
        })
    }

    fn event(&self, state: KeyState) -> InputEvent {
        InputEvent::Keyboard(KeyboardEvent::new_without_event(
            state,
            self.key.clone(),
            self.code,
            Location::Standard,
            self.modifiers,
            self.repeat && state == KeyState::Down,
            false,
        ))
    }
}

fn modifiers(pressed: PageKeyModifiers) -> Modifiers {
    [
        (pressed.shift, Modifiers::SHIFT),
        (pressed.control, Modifiers::CONTROL),
        (pressed.option, Modifiers::ALT),
        (pressed.command, Modifiers::META),
    ]
    .into_iter()
    .filter_map(|(held, modifier)| held.then_some(modifier))
    .collect()
}

/// Option with a character types it on a Mac keyboard. Servo takes a
/// character with Option for a shortcut and types nothing.
fn option_text(press: &PageKeyPress) -> Option<&str> {
    let held = press.modifiers;
    (held.option && !held.control && !held.command && press.key.chars().nth(1).is_none())
        .then_some(press.key.as_str())
}

fn insert_text(view: &WebView, text: String) {
    for state in [
        CompositionState::Start,
        CompositionState::Update,
        CompositionState::End,
    ] {
        let data = if state == CompositionState::Start {
            String::new()
        } else {
            text.clone()
        };
        view.notify_input_event(InputEvent::Ime(ImeEvent::Composition(CompositionEvent {
            state,
            data,
        })));
    }
}
