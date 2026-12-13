use cate_client::{
    TerminalInputEvent, TerminalKey, TerminalKeyEvent, TerminalKeyPhase, TerminalMouseEvent,
    encode_terminal_input, terminal_modifiers,
};
use cate_protocol::{
    external_api::TerminalResource, terminal_rpc::MAX_INPUT_BYTES, terminal_screen::modes,
};
use gpui_kit::{ClipboardEntry, ClipboardItem, KeyDownEvent, KeyUpEvent, Modifiers};
use std::collections::BTreeMap;

const MAX_PRESSED_KEYS: usize = 64;
const MAX_KEY_NAME_BYTES: usize = 16;
const KEYBOARD_MODES: u32 = modes::DISAMBIGUATE_ESC_CODES
    | modes::REPORT_EVENT_TYPES
    | modes::REPORT_ALTERNATE_KEYS
    | modes::REPORT_ALL_KEYS_AS_ESC
    | modes::REPORT_ASSOCIATED_TEXT;

#[derive(Default)]
pub(super) struct PressedKeys {
    view: Option<(TerminalResource, u32)>,
    presses: BTreeMap<String, TerminalKeyEvent<'static>>,
}

impl PressedKeys {
    pub(super) fn observe(&mut self, view: Option<(TerminalResource, u32)>) {
        let view = view.and_then(|(target, flags)| {
            (flags & modes::REPORT_EVENT_TYPES != 0).then_some((target, flags & KEYBOARD_MODES))
        });
        if self.view != view {
            self.presses.clear();
            self.view = view;
        }
    }

    /// Record only a press that was accepted into the desktop input queue.
    pub(super) fn press(
        &mut self,
        down: &KeyDownEvent,
        pressed: Option<TerminalKeyEvent<'static>>,
    ) {
        if down.is_held {
            return;
        }
        let key = &down.keystroke.key;
        self.presses.remove(key);
        if let Some((_, flags)) = &self.view
            && let Some(pressed) = pressed
            && key.len() <= MAX_KEY_NAME_BYTES
            && self.presses.len() < MAX_PRESSED_KEYS
            && encode_terminal_input(
                *flags,
                TerminalInputEvent::KeyRelease {
                    pressed,
                    modifiers: pressed.modifiers,
                },
            )
            .is_ok_and(|bytes| !bytes.is_empty())
        {
            self.presses.insert(key.clone(), pressed);
        }
    }

    pub(super) fn release(&mut self, up: &KeyUpEvent) -> Option<TerminalInput> {
        let pressed = self.presses.remove(&up.keystroke.key)?;
        let modifiers = up.keystroke.modifiers;
        if modifiers.platform || modifiers.function {
            return None;
        }
        Some(TerminalInput(Input::KeyRelease {
            pressed,
            modifiers: terminal_flags(modifiers),
        }))
    }
}

pub(super) struct TerminalInput(Input);

enum Input {
    Key {
        event: TerminalKeyEvent<'static>,
        text: Option<String>,
    },
    KeyRelease {
        pressed: TerminalKeyEvent<'static>,
        modifiers: u8,
    },
    Text(String),
    Paste(String),
    Mouse(TerminalMouseEvent),
    Focus(bool),
}

impl TerminalInput {
    pub(super) fn committed_text(text: &str) -> Option<Self> {
        valid_text(text).then(|| Self(Input::Text(text.to_owned())))
    }

    pub(super) fn focus(focused: bool) -> Self {
        Self(Input::Focus(focused))
    }

    pub(super) fn mouse(event: TerminalMouseEvent) -> Self {
        Self(Input::Mouse(event))
    }

    pub(super) fn paste(item: ClipboardItem) -> Option<Self> {
        let mut text = String::new();
        for entry in item.entries {
            if let ClipboardEntry::String(entry) = entry {
                if entry.text.len() > MAX_INPUT_BYTES - text.len() {
                    return None;
                }
                text.push_str(&entry.text);
            }
        }
        (!text.is_empty()).then_some(Self(Input::Paste(text)))
    }

    /// Text pasted by the shell itself, such as dropped files' paths.
    pub(super) fn paste_text(text: String) -> Option<Self> {
        (!text.is_empty() && text.len() <= MAX_INPUT_BYTES).then_some(Self(Input::Paste(text)))
    }

    pub(super) fn as_event(&self) -> TerminalInputEvent<'_> {
        match &self.0 {
            Input::Key { event, text } => TerminalInputEvent::Key(TerminalKeyEvent {
                text: text.as_deref(),
                ..*event
            }),
            Input::KeyRelease { pressed, modifiers } => TerminalInputEvent::KeyRelease {
                pressed: *pressed,
                modifiers: *modifiers,
            },
            Input::Text(text) => TerminalInputEvent::Text(text),
            Input::Paste(text) => TerminalInputEvent::Paste(text),
            Input::Mouse(event) => TerminalInputEvent::Mouse(*event),
            Input::Focus(focused) => TerminalInputEvent::Focus(*focused),
        }
    }

    /// Typed or pasted input returns a scrolled-back view to the live screen,
    /// as xterm's `scrollOnUserInput` did in the legacy view.
    /// Whether it means a place on the screen the person saw.
    pub(super) fn names_cells(&self) -> bool {
        matches!(self.0, Input::Mouse(_))
    }

    pub(super) fn returns_to_live(&self) -> bool {
        matches!(self.0, Input::Key { .. } | Input::Text(_) | Input::Paste(_))
    }

    pub(super) fn release_candidate(&self) -> Option<TerminalKeyEvent<'static>> {
        let Input::Key { event, .. } = &self.0 else {
            return None;
        };
        Some(*event)
    }
}

pub(super) fn paste_shortcut(down: &KeyDownEvent) -> bool {
    paste_shortcut_on(down, cfg!(target_os = "macos"))
}

/// Command-V on a Mac; off Mac keyboards Ctrl+V pastes instead of sending
/// ^V (legacy `isTerminalPasteChord`).
fn paste_shortcut_on(down: &KeyDownEvent, is_macos: bool) -> bool {
    let stroke = &down.keystroke;
    let modifiers = stroke.modifiers;
    if !is_macos {
        return stroke.key.eq_ignore_ascii_case("v")
            && modifiers.control
            && !modifiers.platform
            && !modifiers.alt
            && !modifiers.function;
    }
    stroke.key == "v"
        && modifiers.platform
        && !modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.function
}

/// The caller supplies readiness for the focused, explicitly selected view.
/// GPUI key-down provides printable text when known.
#[cfg(test)]
pub(super) fn key_down(active: bool, down: &KeyDownEvent, modes: u32) -> Option<TerminalInput> {
    key_down_with_option(active, down, modes, true)
}

/// `option_is_meta` off lets macOS ⌥ type its special characters instead of
/// sending Meta (legacy `terminalOptionIsMeta`).
pub(super) fn key_down_with_option(
    active: bool,
    down: &KeyDownEvent,
    modes: u32,
    option_is_meta: bool,
) -> Option<TerminalInput> {
    key_down_on(
        active,
        down,
        modes,
        cfg!(target_os = "macos"),
        option_is_meta,
    )
}

#[cfg(test)]
fn key_down_for_platform(
    active: bool,
    down: &KeyDownEvent,
    modes: u32,
    is_macos: bool,
) -> Option<TerminalInput> {
    key_down_on(active, down, modes, is_macos, true)
}

fn key_down_on(
    active: bool,
    down: &KeyDownEvent,
    modes: u32,
    is_macos: bool,
    option_is_meta: bool,
) -> Option<TerminalInput> {
    let stroke = &down.keystroke;
    let modifiers = stroke.modifiers;
    if !active || modifiers.function {
        return None;
    }

    let phase = if down.is_held {
        TerminalKeyPhase::Repeat
    } else {
        TerminalKeyPhase::Press
    };
    let key = |key, modifiers, shifted, text: Option<&str>| {
        TerminalInput(Input::Key {
            event: TerminalKeyEvent {
                key,
                modifiers,
                phase,
                text: None,
                shifted,
                base_layout: None,
            },
            text: text.map(str::to_owned),
        })
    };

    if let Some((character, flags)) =
        legacy_macos_line_edit(&stroke.key, modifiers, modes, is_macos)
    {
        return Some(key(TerminalKey::Character(character), flags, None, None));
    }
    if modifiers.platform {
        #[cfg(feature = "e2e")]
        if stroke.key.eq_ignore_ascii_case("f")
            && modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && std::env::var_os("CATE_NATIVE_APP_SHELL_PANEL_CLAIMS")
                .is_some_and(|value| value == "1")
        {
            // This macOS chord reaches the focused terminal but has no PTY encoding.
            eprintln!("Focused terminal received Shift-Command-F");
        }
        return None;
    }

    let text = stroke.key_char.as_deref().filter(|text| valid_text(text));
    if down.prefer_character_input
        && let Some(text) = text
    {
        return Some(TerminalInput(Input::Text(text.to_owned())));
    }

    let flags = terminal_flags(modifiers);
    if let Some(named) = named_key(&stroke.key) {
        return Some(key(named, flags, None, None));
    }
    let character = if stroke.key == "space" {
        Some(' ')
    } else {
        one_character(&stroke.key)
    };
    if modifiers.control {
        return Some(key(TerminalKey::Character(character?), flags, None, None));
    }
    if modifiers.alt && !option_is_meta && is_macos {
        // A dead key or composition in progress has no text yet.
        return text.map(|text| TerminalInput(Input::Text(text.to_owned())));
    }

    // Missing printable text can be a dead key or composition in progress.
    let text = text?;
    let typed = one_character(text);
    if let Some(character) = character
        && (modifiers.alt || typed.is_some_and(|typed| typed == character || modifiers.shift))
    {
        let shifted = typed.filter(|_| modifiers.shift && !modifiers.alt);
        return Some(key(
            TerminalKey::Character(character),
            flags,
            shifted,
            Some(text),
        ));
    }
    if modifiers.alt {
        return None;
    }
    Some(TerminalInput(Input::Text(text.to_owned())))
}

fn valid_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_INPUT_BYTES && !text.chars().any(char::is_control)
}

fn legacy_macos_line_edit(
    key: &str,
    modifiers: Modifiers,
    modes: u32,
    is_macos: bool,
) -> Option<(char, u8)> {
    // Preserve physical key identity for applications using Kitty keyboard reporting.
    if !is_macos || modes & KEYBOARD_MODES != 0 || modifiers.control || modifiers.shift {
        return None;
    }
    use terminal_modifiers::{ALT, CONTROL};
    Some(match (modifiers.platform, modifiers.alt, key) {
        (true, false, "backspace") => ('u', CONTROL),
        (true, false, "left") => ('a', CONTROL),
        (true, false, "right") => ('e', CONTROL),
        (false, true, "backspace") => ('w', CONTROL),
        (false, true, "delete") => ('d', ALT),
        (false, true, "left") => ('b', ALT),
        (false, true, "right") => ('f', ALT),
        _ => return None,
    })
}

fn terminal_flags(modifiers: Modifiers) -> u8 {
    (u8::from(modifiers.shift) * terminal_modifiers::SHIFT)
        | (u8::from(modifiers.alt) * terminal_modifiers::ALT)
        | (u8::from(modifiers.control) * terminal_modifiers::CONTROL)
}

fn one_character(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let first = chars.next()?;
    (chars.next().is_none() && !first.is_control()).then_some(first)
}

fn named_key(key: &str) -> Option<TerminalKey> {
    use TerminalKey::*;
    Some(match key {
        "enter" => Enter,
        "tab" => Tab,
        "backspace" => Backspace,
        "escape" => Escape,
        "up" => Up,
        "down" => Down,
        "right" => Right,
        "left" => Left,
        "home" => Home,
        "end" => End,
        "insert" => Insert,
        "delete" => Delete,
        "pageup" => PageUp,
        "pagedown" => PageDown,
        _ => {
            let index = key.strip_prefix('f')?.parse().ok()?;
            (1..=35).contains(&index).then_some(Function(index))?
        }
    })
}

#[cfg(test)]
mod phase2_desktop_panels_terminal_input;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::terminal_rpc::SessionId;
    use gpui_kit::Keystroke;

    fn down(key: &str, text: Option<&str>, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                key: key.into(),
                key_char: text.map(str::to_owned),
                modifiers,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn bytes(down: &KeyDownEvent, modes: u32) -> Vec<u8> {
        let input = key_down(true, down, modes).expect("routed terminal input");
        encode_terminal_input(modes, input.as_event()).unwrap()
    }

    fn resource(panel: &str, generation: u64) -> TerminalResource {
        TerminalResource {
            session: SessionId {
                epoch: EpochId::new("fixture-epoch").unwrap(),
                panel: PanelId::new(panel).unwrap(),
                generation,
            },
            terminal: 7,
        }
    }

    fn press(keys: &mut PressedKeys, down: &KeyDownEvent) {
        let modes = keys.view.as_ref().map_or(0, |(_, modes)| *modes);
        keys.press(
            down,
            key_down(true, down, modes).unwrap().release_candidate(),
        );
    }

    #[test]
    fn releases_each_routed_key_once_under_negotiated_keyboard_modes() {
        let mut keys = PressedKeys::default();
        let target = resource("fixture-panel", 1);
        let down = down(
            "up",
            None,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        let mut up = KeyUpEvent {
            keystroke: down.keystroke.clone(),
        };
        up.keystroke.modifiers = Modifiers::default();
        keys.observe(Some((target.clone(), 0)));
        press(&mut keys, &down);
        assert!(keys.release(&up).is_none());

        let modes = modes::REPORT_EVENT_TYPES;
        keys.observe(Some((target.clone(), modes)));
        press(&mut keys, &down);
        keys.observe(Some((target, modes | modes::SHOW_CURSOR)));
        let input = keys.release(&up).unwrap();
        assert_eq!(
            encode_terminal_input(modes, input.as_event()).unwrap(),
            b"\x1b[1;1:3A"
        );
        assert!(keys.release(&up).is_none());
    }

    #[test]
    fn releasing_control_before_a_character_keeps_its_paired_release() {
        let mut keys = PressedKeys::default();
        let flags = modes::DISAMBIGUATE_ESC_CODES | modes::REPORT_EVENT_TYPES;
        keys.observe(Some((resource("fixture-panel", 1), flags)));
        let down = down(
            "c",
            None,
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
        );
        press(&mut keys, &down);
        let mut up = KeyUpEvent {
            keystroke: down.keystroke.clone(),
        };
        up.keystroke.modifiers = Modifiers::default();
        let input = keys.release(&up).unwrap();
        assert_eq!(
            encode_terminal_input(flags, input.as_event()).unwrap(),
            b"\x1b[99;1:3u"
        );
        assert!(keys.release(&up).is_none());
    }

    #[test]
    fn retired_focus_terminal_and_modes_cannot_release_an_old_press() {
        let mut keys = PressedKeys::default();
        let target = resource("fixture-panel", 1);
        let flags = modes::REPORT_EVENT_TYPES | modes::REPORT_ALL_KEYS_AS_ESC;
        let mut down = down("a", Some("a"), Modifiers::default());
        let up = KeyUpEvent {
            keystroke: down.keystroke.clone(),
        };
        for retired in [
            None,
            Some((resource("other-panel", 1), flags)),
            Some((resource("fixture-panel", 2), flags)),
            Some((target.clone(), modes::REPORT_EVENT_TYPES)),
        ] {
            keys.observe(Some((target.clone(), flags)));
            press(&mut keys, &down);
            keys.observe(retired);
            keys.observe(Some((target.clone(), flags)));
            assert!(keys.release(&up).is_none());
        }
        down.is_held = true;
        press(&mut keys, &down);
        assert!(keys.release(&up).is_none());
    }

    #[test]
    fn only_the_active_view_claims_input_and_platform_shortcuts_stay_local() {
        let plain = down("a", Some("a"), Modifiers::default());
        assert!(key_down(false, &plain, 0).is_none());
        for modifiers in [
            Modifiers {
                platform: true,
                ..Modifiers::default()
            },
            Modifiers {
                function: true,
                ..Modifiers::default()
            },
        ] {
            assert!(key_down(true, &down("a", Some("a"), modifiers), 0).is_none());
        }
    }

    #[test]
    fn legacy_terminal_parts_keep_modified_special_and_plain_input_distinct() {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let command_shift = Modifiers {
            platform: true,
            ..shift
        };
        for (event, expected) in [
            (down("enter", None, shift), &b"\x1b[13;2u"[..]),
            (down("tab", None, shift), &b"\x1b[Z"[..]),
            (down("a", Some("a"), Modifiers::default()), &b"a"[..]),
        ] {
            let input = key_down_for_platform(true, &event, 0, true).unwrap();
            assert_eq!(
                encode_terminal_input(0, input.as_event()).unwrap(),
                expected
            );
        }
        assert!(
            key_down_for_platform(true, &down("enter", None, command_shift), 0, true).is_none()
        );
    }

    #[test]
    fn ctrl_v_pastes_off_mac_keyboards_only() {
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        assert!(paste_shortcut_on(&down("v", None, control), false));
        assert!(!paste_shortcut_on(&down("v", None, control), true));
        assert!(paste_shortcut_on(&down("v", Some("v"), command), true));
        assert!(!paste_shortcut_on(&down("v", Some("v"), command), false));
        let control_alt = Modifiers {
            alt: true,
            ..control
        };
        assert!(!paste_shortcut_on(&down("v", None, control_alt), false));
        // On a Mac Ctrl+V stays terminal input (^V).
        assert_eq!(bytes(&down("v", None, control), 0), b"\x16");
    }

    #[test]
    fn macos_legacy_line_editing_chords_send_exact_shell_bytes() {
        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let modes = modes::APP_CURSOR | modes::BRACKETED_PASTE;
        let chords: [(&str, Modifiers, &[u8]); 7] = [
            ("backspace", command, b"\x15"),
            ("left", command, b"\x01"),
            ("right", command, b"\x05"),
            ("backspace", option, b"\x17"),
            ("delete", option, b"\x1bd"),
            ("left", option, b"\x1bb"),
            ("right", option, b"\x1bf"),
        ];
        for (key, modifiers, expected) in chords {
            assert_eq!(legacy_macos_line_edit(key, modifiers, modes, false), None);
            let mut event = down(key, None, modifiers);
            assert!(key_down_for_platform(false, &event, modes, true).is_none());
            for held in [false, true] {
                event.is_held = held;
                let input = key_down_for_platform(true, &event, modes, true).unwrap();
                assert_eq!(
                    encode_terminal_input(modes, input.as_event()).unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn legacy_terminal_parts_leave_plain_and_ambiguous_line_editing_chords_unmapped() {
        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        for (key, modifiers) in [
            ("backspace", Modifiers::default()),
            ("left", Modifiers::default()),
            (
                "backspace",
                Modifiers {
                    control: true,
                    ..command
                },
            ),
            (
                "backspace",
                Modifiers {
                    shift: true,
                    ..command
                },
            ),
            (
                "backspace",
                Modifiers {
                    alt: true,
                    ..command
                },
            ),
            ("delete", command),
        ] {
            assert_eq!(legacy_macos_line_edit(key, modifiers, 0, true), None);
        }
    }

    #[test]
    fn editing_fallback_leaves_unrelated_commands_and_platforms_alone() {
        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        for key in ["backspace", "left"] {
            assert_eq!(
                legacy_macos_line_edit(key, Modifiers::default(), 0, true),
                None
            );
        }
        for event in [
            down("delete", None, command),
            down("c", Some("c"), command),
            down("f", Some("f"), command),
            down("v", Some("v"), command),
            down(
                "backspace",
                None,
                Modifiers {
                    alt: true,
                    ..command
                },
            ),
            down(
                "backspace",
                None,
                Modifiers {
                    shift: true,
                    ..command
                },
            ),
            down(
                "backspace",
                None,
                Modifiers {
                    control: true,
                    ..command
                },
            ),
            down(
                "left",
                None,
                Modifiers {
                    function: true,
                    ..command
                },
            ),
        ] {
            assert!(key_down_for_platform(true, &event, 0, true).is_none());
        }
        assert!(paste_shortcut(&down("v", Some("v"), command)));
        assert!(key_down_for_platform(true, &down("left", None, command), 0, false).is_none());
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let input = key_down_for_platform(true, &down("left", None, option), 0, false).unwrap();
        assert_eq!(
            encode_terminal_input(0, input.as_event()).unwrap(),
            b"\x1b[1;3D"
        );

        let shift_option = Modifiers {
            shift: true,
            ..option
        };
        let input =
            key_down_for_platform(true, &down("left", None, shift_option), 0, true).unwrap();
        assert_eq!(
            encode_terminal_input(0, input.as_event()).unwrap(),
            b"\x1b[1;4D"
        );
    }

    #[test]
    fn negotiated_keyboard_mode_preserves_physical_option_press_and_release() {
        let flags = modes::REPORT_ALL_KEYS_AS_ESC | modes::REPORT_EVENT_TYPES;
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let event = down("left", None, option);
        let input = key_down_for_platform(true, &event, flags, true).unwrap();
        assert_eq!(
            encode_terminal_input(flags, input.as_event()).unwrap(),
            b"\x1b[1;3:1D"
        );

        let mut keys = PressedKeys::default();
        keys.observe(Some((resource("fixture-panel", 1), flags)));
        keys.press(&event, input.release_candidate());
        let up = KeyUpEvent {
            keystroke: event.keystroke,
        };
        let release = keys.release(&up).unwrap();
        assert_eq!(
            encode_terminal_input(flags, release.as_event()).unwrap(),
            b"\x1b[1;3:3D"
        );
        assert!(keys.release(&up).is_none());

        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        assert!(key_down_for_platform(true, &down("left", None, command), flags, true).is_none());
    }

    #[test]
    fn control_and_option_use_the_shared_encoder() {
        let mut modifiers = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(bytes(&down("c", None, modifiers), 0), b"\x03");
        modifiers.alt = true;
        assert_eq!(bytes(&down("c", None, modifiers), 0), b"\x1b\x03");
        modifiers.control = false;
        assert_eq!(
            bytes(&down("s", Some("ß"), modifiers), 0),
            "\x1bß".as_bytes()
        );
    }

    #[test]
    fn option_types_special_characters_when_it_is_not_meta() {
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let typed = |event: &KeyDownEvent, meta: bool| {
            key_down_on(true, event, 0, true, meta).map(|input| match input.as_event() {
                TerminalInputEvent::Text(text) => text.to_owned(),
                _ => String::from("key"),
            })
        };
        let f = down("f", Some("ƒ"), option);
        assert_eq!(typed(&f, true).as_deref(), Some("key"));
        assert_eq!(typed(&f, false).as_deref(), Some("ƒ"));
        // A dead key waits for composition; word motion stays.
        assert!(typed(&down("e", None, option), false).is_none());
        assert_eq!(
            typed(&down("left", None, option), false).as_deref(),
            Some("key")
        );
        // Off-mac, Option stays Alt.
        assert!(matches!(
            key_down_on(true, &f, 0, false, false).unwrap().as_event(),
            TerminalInputEvent::Key(_)
        ));
    }

    #[test]
    fn function_and_navigation_keys_respect_mode_and_repeat() {
        assert_eq!(
            bytes(&down("up", None, Modifiers::default()), modes::APP_CURSOR),
            b"\x1bOA"
        );
        assert_eq!(
            bytes(&down("f12", None, Modifiers::default()), 0),
            b"\x1b[24~"
        );
        let mut function = down("f4", None, Modifiers::default());
        function.is_held = true;
        assert_eq!(
            bytes(
                &function,
                modes::REPORT_EVENT_TYPES | modes::DISAMBIGUATE_ESC_CODES
            ),
            b"\x1b[1;1:2S"
        );
        assert!(key_down(true, &down("f36", None, Modifiers::default()), 0).is_none());
    }

    #[test]
    fn uses_native_printable_text_without_inventing_a_physical_layout() {
        let shifted = down(
            "a",
            Some("A"),
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        let input = key_down(true, &shifted, 0).unwrap();
        assert!(matches!(
            input.as_event(),
            TerminalInputEvent::Key(TerminalKeyEvent {
                key: TerminalKey::Character('a'),
                shifted: Some('A'),
                base_layout: None,
                ..
            })
        ));
        assert_eq!(bytes(&shifted, 0), b"A");
        let layout = down("q", Some("ๆ"), Modifiers::default());
        assert!(matches!(
            key_down(true, &layout, 0).unwrap().as_event(),
            TerminalInputEvent::Text("ๆ")
        ));
        assert_eq!(bytes(&layout, 0), "ๆ".as_bytes());
    }

    #[test]
    fn terminal_paste_uses_bounded_clipboard_text_and_the_active_paste_mode() {
        let command = Modifiers {
            platform: true,
            ..Modifiers::default()
        };
        assert!(paste_shortcut(&down("v", None, command)));
        assert!(!paste_shortcut(&down(
            "v",
            None,
            Modifiers {
                shift: true,
                ..command
            },
        )));
        assert!(!paste_shortcut(&down("v", None, Modifiers::default())));

        let mut item = ClipboardItem::new_string("one\r\n日\x1b".into());
        item.entries
            .extend(ClipboardItem::new_string("two\t\0".into()).entries);
        let input = TerminalInput::paste(item).unwrap();
        assert_eq!(
            encode_terminal_input(modes::BRACKETED_PASTE, input.as_event()).unwrap(),
            "\x1b[200~one\r日two\t\x1b[201~".as_bytes()
        );
        assert!(TerminalInput::paste(ClipboardItem { entries: vec![] }).is_none());

        let mut oversized = ClipboardItem::new_string("x".repeat(MAX_INPUT_BYTES));
        oversized
            .entries
            .extend(ClipboardItem::new_string("y".into()).entries);
        assert!(TerminalInput::paste(oversized).is_none());
    }

    #[test]
    fn forwards_explicit_text_and_ignores_uncommitted_or_invalid_printable_input() {
        let mut explicit = down(
            "e",
            Some("e\u{301}"),
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        );
        explicit.prefer_character_input = true;
        assert_eq!(bytes(&explicit, 0), "e\u{301}".as_bytes());
        for text in [None, Some(""), Some("\x03")] {
            assert!(key_down(true, &down("e", text, Modifiers::default()), 0).is_none());
        }
    }
}
