//! Explicit UI input; no platform state, clipboard access or native I/O.
use cate_protocol::terminal_screen::{MODE_FLAGS, modes as m};

pub mod modifiers {
    pub const SHIFT: u8 = 1;
    pub const ALT: u8 = 2;
    pub const CONTROL: u8 = 4;
    pub const SUPER: u8 = 8;
    pub const HYPER: u8 = 16;
    pub const META: u8 = 32;
    pub const CAPS_LOCK: u8 = 64;
    pub const NUM_LOCK: u8 = 128;
}
use modifiers::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKey {
    Character(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Function(u8),
    /// Kitty's defined functional codes 57358..=57363 and 57376..=57454, including keypad,
    /// media and left/right modifier keys. Not an arbitrary Unicode escape.
    Functional(u32),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalKeyPhase {
    Press,
    Repeat,
    Release,
}
/// `key` is unshifted. Text/alternate identities come from the native adapter;
/// shared code must not guess a keyboard layout or duplicate an IME commit.
#[derive(Clone, Copy)]
pub struct TerminalKeyEvent<'a> {
    pub key: TerminalKey,
    pub modifiers: u8,
    pub phase: TerminalKeyPhase,
    pub text: Option<&'a str>,
    pub shifted: Option<char>,
    pub base_layout: Option<char>,
}
#[derive(Clone, Copy)]
pub enum TerminalInputEvent<'a> {
    Key(TerminalKeyEvent<'a>),
    /// Release a key whose press was admitted by the same view. The press
    /// determines whether an escape was sent; modifiers describe the key-up.
    KeyRelease {
        pressed: TerminalKeyEvent<'a>,
        modifiers: u8,
    },
    Text(&'a str),
    Paste(&'a str),
    Focus(bool),
    Mouse(super::TerminalMouseEvent),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEncodingError {
    InvalidEvent,
    TooLarge,
    UnsupportedModifiers,
    CoordinateOutOfRange,
}
impl std::fmt::Display for TerminalEncodingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TerminalEncodingError {}
const LIMIT: usize = cate_protocol::terminal_rpc::MAX_INPUT_BYTES;
const KITTY_KEYBOARD: u32 = m::DISAMBIGUATE_ESC_CODES
    | m::REPORT_EVENT_TYPES
    | m::REPORT_ALTERNATE_KEYS
    | m::REPORT_ALL_KEYS_AS_ESC
    | m::REPORT_ASSOCIATED_TEXT;
fn text_valid(s: &str) -> bool {
    s.len() <= LIMIT && !s.chars().any(char::is_control)
}
fn code(key: TerminalKey) -> Result<u32, TerminalEncodingError> {
    use TerminalKey::*;
    Ok(match key {
        Character(c) if !c.is_control() => c as u32,
        Escape => 27,
        Enter => 13,
        Tab => 9,
        Backspace => 127,
        Insert => 2,
        Delete => 3,
        Up | Down | Right | Left | Home | End => 1,
        PageUp => 5,
        PageDown => 6,
        Function(n @ 1..=4) => {
            if n == 3 {
                13
            } else {
                1
            }
        }
        Function(n @ 5..=12) => [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)],
        Function(n @ 13..=35) => 57376 + u32::from(n - 13),
        Functional(n @ (57358..=57363 | 57376..=57454)) => n,
        _ => return Err(TerminalEncodingError::InvalidEvent),
    })
}
fn final_byte(key: TerminalKey) -> char {
    use TerminalKey::*;
    match key {
        Up => 'A',
        Down => 'B',
        Right => 'C',
        Left => 'D',
        Home => 'H',
        End => 'F',
        Function(1) => 'P',
        Function(2) => 'Q',
        Function(4) => 'S',
        Function(3..=12) | Insert | Delete | PageUp | PageDown => '~',
        _ => 'u',
    }
}
fn control(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '/' | '7' => 31,
        '?' | '8' => 127,
        _ => return None,
    })
}
fn csi(event: TerminalKeyEvent<'_>, modes: u32, n: u32) -> Vec<u8> {
    let mut first = n.to_string();
    let final_byte = final_byte(event.key);
    if modes & m::REPORT_ALTERNATE_KEYS != 0 && final_byte == 'u' {
        let shifted = event.shifted.filter(|_| event.modifiers & SHIFT != 0);
        if shifted.is_some() || event.base_layout.is_some() {
            first.push(':');
            if let Some(c) = shifted {
                first.push_str(&(c as u32).to_string());
            }
            if let Some(c) = event.base_layout {
                first.push(':');
                first.push_str(&(c as u32).to_string());
            }
        }
    }
    let events = modes & m::REPORT_EVENT_TYPES != 0;
    let mods = if modes & m::REPORT_ALL_KEYS_AS_ESC != 0
        || (modes & (m::DISAMBIGUATE_ESC_CODES | m::REPORT_EVENT_TYPES) != 0
            && !matches!(event.key, TerminalKey::Character(_)))
    {
        event.modifiers
    } else {
        event.modifiers & !(CAPS_LOCK | NUM_LOCK)
    };
    let associated = event.text.filter(|s| !s.is_empty()).filter(|_| {
        modes & m::REPORT_ASSOCIATED_TEXT != 0
            && modes & m::REPORT_ALL_KEYS_AS_ESC != 0
            && event.phase != TerminalKeyPhase::Release
    });
    let mut out = String::from("\x1b[");
    // CSI letter omits the default 1; u/tilde forms always name their code.
    if n != 1 || final_byte == 'u' || mods != 0 || events || associated.is_some() {
        out.push_str(&first);
    }
    if mods != 0 || events || associated.is_some() {
        out.push(';');
        out.push_str(&(u16::from(mods) + 1).to_string());
        if events {
            out.push(':');
            out.push(match event.phase {
                TerminalKeyPhase::Press => '1',
                TerminalKeyPhase::Repeat => '2',
                TerminalKeyPhase::Release => '3',
            });
        }
    }
    if let Some(text) = associated {
        out.push(';');
        for (i, c) in text.chars().enumerate() {
            if i != 0 {
                out.push(':');
            }
            out.push_str(&(c as u32).to_string());
        }
    }
    out.push(final_byte);
    out.into_bytes()
}
fn key(
    mut e: TerminalKeyEvent<'_>,
    modes: u32,
    press_modifiers: u8,
) -> Result<Vec<u8>, TerminalEncodingError> {
    use TerminalKey::*;
    let n = code(e.key)?;
    if e.text.is_some_and(|s| !text_valid(s))
        || [e.shifted, e.base_layout]
            .into_iter()
            .flatten()
            .any(char::is_control)
    {
        return Err(TerminalEncodingError::InvalidEvent);
    }
    let all = modes & m::REPORT_ALL_KEYS_AS_ESC != 0;
    let disambiguate = modes & m::DISAMBIGUATE_ESC_CODES != 0 || all;
    let text_key = matches!(e.key, Character(_));
    let basic = matches!(e.key, Enter | Tab | Backspace);
    let modifier_key = matches!(e.key, Functional(57441..=57454));
    if modifier_key && !all {
        return Ok(Vec::new());
    }
    let encoded = all
        || (!basic
            && (!text_key
                || (disambiguate
                    && press_modifiers & (ALT | CONTROL | SUPER | HYPER | META) != 0)));
    if e.phase == TerminalKeyPhase::Release && (!encoded || modes & m::REPORT_EVENT_TYPES == 0) {
        return Ok(Vec::new());
    }
    if encoded
        && (disambiguate || !matches!(e.key, Functional(57399..=57416)))
        && (disambiguate
            || modes & m::REPORT_EVENT_TYPES != 0
            || matches!(e.key, Functional(57358..=57398 | 57417..=57454) | Function(13..=35)))
    {
        return Ok(csi(e, modes, n));
    }
    // Legacy keypad numeric/operator input; native adapter resolves NumLock
    // navigation keys into their corresponding named key before this boundary.
    if let Functional(c @ 57399..=57416) = e.key {
        if e.phase == TerminalKeyPhase::Release {
            return Ok(Vec::new());
        }
        let ascii = b"0123456789./*-+\r=,"[(c - 57399) as usize];
        if modes & m::APP_KEYPAD != 0 && e.modifiers & NUM_LOCK == 0 {
            let suffix = b"pqrstuvwxynojmkMXl"[(c - 57399) as usize];
            if e.modifiers & !(CAPS_LOCK | NUM_LOCK) != 0 {
                return Err(TerminalEncodingError::UnsupportedModifiers);
            }
            return Ok(vec![27, b'O', suffix]);
        }
        e.key = if ascii == b'\r' {
            Enter
        } else {
            Character(char::from(ascii))
        };
    }
    let mods = e.modifiers & !(CAPS_LOCK | NUM_LOCK);
    if mods & (SUPER | HYPER | META) != 0 {
        return Err(TerminalEncodingError::UnsupportedModifiers);
    }
    let mut out = Vec::new();
    match e.key {
        Character(c) => {
            if mods & ALT != 0 {
                out.push(27);
            }
            if mods & CONTROL != 0 {
                if let Some(c) = control(c) {
                    out.push(c);
                } else {
                    let mut buf = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            } else if let Some(text) = e.text {
                out.extend_from_slice(text.as_bytes());
            } else {
                let c = if mods & SHIFT != 0 {
                    e.shifted.ok_or(TerminalEncodingError::InvalidEvent)?
                } else {
                    c
                };
                let mut buf = [0; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        // Without Kitty keyboard modes, a modified Enter, Tab, Backspace or
        // Escape is sent as CSI u like the legacy terminal did, so programs
        // can tell Shift+Enter from Enter. Shift+Tab stays the reverse tab.
        Enter | Escape | Tab | Backspace
            if modes & KITTY_KEYBOARD == 0
                && mods & (SHIFT | ALT | CONTROL) != 0
                && !(e.key == Tab && mods == SHIFT) =>
        {
            out = format!("\x1b[{n};{}u", u16::from(mods) + 1).into_bytes()
        }
        Enter | Escape | Tab | Backspace => {
            if mods & ALT != 0 {
                out.push(27);
            }
            out.extend_from_slice(match e.key {
                Enter => b"\r",
                Escape => b"\x1b",
                Backspace if mods & CONTROL != 0 => b"\x08",
                Backspace => b"\x7f",
                Tab if mods & SHIFT != 0 && mods & CONTROL == 0 => b"\x1b[Z",
                _ => b"\t",
            });
        }
        Function(n @ 1..=4) if mods != 0 => {
            out = format!("\x1b[1;{}{}", u16::from(mods) + 1, char::from(b'P' + n - 1)).into_bytes()
        }
        Function(1..=4) if mods == 0 => out.extend_from_slice(&[
            27,
            b'O',
            b'P' + match e.key {
                Function(n) => n - 1,
                _ => unreachable!(),
            },
        ]),
        Up | Down | Right | Left | Home | End if mods == 0 && modes & m::APP_CURSOR != 0 => {
            out.extend_from_slice(&[27, b'O', final_byte(e.key) as u8])
        }
        Functional(_) => return Err(TerminalEncodingError::InvalidEvent),
        _ => out = csi(e, 0, n),
    }
    Ok(out)
}
/// Every result fits one existing terminal input intent. Empty means no emission.
pub fn encode_terminal_input(
    modes: u32,
    event: TerminalInputEvent<'_>,
) -> Result<Vec<u8>, TerminalEncodingError> {
    if modes & !MODE_FLAGS != 0 {
        return Err(TerminalEncodingError::InvalidEvent);
    }
    let out = match event {
        TerminalInputEvent::Key(e) => key(e, modes, e.modifiers)?,
        TerminalInputEvent::KeyRelease { pressed, modifiers } => {
            if pressed.phase != TerminalKeyPhase::Press {
                return Err(TerminalEncodingError::InvalidEvent);
            }
            key(
                TerminalKeyEvent {
                    modifiers,
                    phase: TerminalKeyPhase::Release,
                    text: None,
                    ..pressed
                },
                modes,
                pressed.modifiers,
            )?
        }
        TerminalInputEvent::Mouse(e) => super::terminal_mouse::encode(modes, e)?,
        TerminalInputEvent::Text(s) => {
            if !text_valid(s) {
                return Err(TerminalEncodingError::InvalidEvent);
            }
            if s.is_empty() {
                Vec::new()
            } else if modes & m::REPORT_ALL_KEYS_AS_ESC != 0 {
                // IME commits have no invented physical key. Kitty explicitly
                // reserves key zero for text-only events.
                csi(
                    TerminalKeyEvent {
                        key: TerminalKey::Character(' '),
                        modifiers: 0,
                        phase: TerminalKeyPhase::Press,
                        text: Some(s),
                        shifted: None,
                        base_layout: None,
                    },
                    modes | m::REPORT_ASSOCIATED_TEXT,
                    0,
                )
            } else {
                s.as_bytes().to_vec()
            }
        }
        TerminalInputEvent::Paste(s) => {
            if s.len() > LIMIT {
                return Err(TerminalEncodingError::TooLarge);
            }
            let mut out = Vec::with_capacity(s.len() + 12);
            if modes & m::BRACKETED_PASTE != 0 {
                out.extend_from_slice(b"\x1b[200~");
            }
            let mut chars = s.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\r' {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push(b'\r');
                } else if c == '\n' {
                    out.push(b'\r');
                } else if c == '\t' || !c.is_control() {
                    let mut buf = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
            if modes & m::BRACKETED_PASTE != 0 {
                out.extend_from_slice(b"\x1b[201~");
            }
            out
        }
        TerminalInputEvent::Focus(focused) => {
            if modes & m::FOCUS_IN_OUT != 0 {
                if focused {
                    b"\x1b[I".to_vec()
                } else {
                    b"\x1b[O".to_vec()
                }
            } else {
                Vec::new()
            }
        }
    };
    if out.len() > LIMIT {
        return Err(TerminalEncodingError::TooLarge);
    }
    Ok(out)
}
