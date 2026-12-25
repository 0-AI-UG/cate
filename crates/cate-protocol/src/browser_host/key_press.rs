//! One key press that `KEY_PAGE` cannot describe: a key with modifiers, a
//! named key without text, or an Edit command picked from a menu.

use std::{error::Error, fmt};

pub const PAGE_KEY_PRESS_HEADER_BYTES: usize = 16;
/// The clipboard text a press may carry in either direction.
pub const MAX_PAGE_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;

const MAX_CODE_BYTES: usize = 24;
const NO_CLIPBOARD: u32 = u32::MAX;
const REPEAT: u8 = 1;
const ANSWER: u8 = 2;

const NAMED_KEYS: [&str; 13] = [
    "Enter",
    "Backspace",
    "Delete",
    "Tab",
    "Escape",
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "ArrowDown",
    "Home",
    "End",
    "PageUp",
    "PageDown",
];

/// A pick of Cut, Copy or Paste in a menu. The page gets the clipboard event
/// without a key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageEditCommand {
    Cut,
    Copy,
    Paste,
}

impl PageEditCommand {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
        }
    }

    fn named(name: &str) -> Option<Self> {
        [Self::Cut, Self::Copy, Self::Paste]
            .into_iter()
            .find(|command| command.name() == name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageKeyModifiers {
    pub shift: bool,
    pub control: bool,
    pub option: bool,
    pub command: bool,
}

impl PageKeyModifiers {
    pub(super) fn encode(self) -> u8 {
        u8::from(self.shift)
            | (u8::from(self.control) << 1)
            | (u8::from(self.option) << 2)
            | (u8::from(self.command) << 3)
    }

    pub(super) fn decode(value: u8) -> Option<Self> {
        (value < 16).then_some(Self {
            shift: value & 1 != 0,
            control: value & 2 != 0,
            option: value & 4 != 0,
            command: value & 8 != 0,
        })
    }
}

/// A complete press for the focused element of the current page.
#[derive(Clone, PartialEq, Eq)]
pub struct PageKeyPress {
    pub modifiers: PageKeyModifiers,
    pub repeat: bool,
    /// Wait until the page has handled the press.
    pub answer: bool,
    /// The DOM `KeyboardEvent.key`: one character, a named key or the name
    /// of a `PageEditCommand`.
    pub key: String,
    /// The DOM `KeyboardEvent.code`, empty when unknown.
    pub code: String,
    /// What the page may paste while it handles this press. `None` keeps the
    /// clipboard from it.
    pub clipboard: Option<String>,
}

impl fmt::Debug for PageKeyPress {
    /// Neither the key nor the clipboard, which may be private.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PageKeyPress")
            .field("modifiers", &self.modifiers)
            .field("repeat", &self.repeat)
            .finish_non_exhaustive()
    }
}

impl PageKeyPress {
    pub fn edit_command(&self) -> Option<PageEditCommand> {
        PageEditCommand::named(&self.key)
    }

    /// Command-V or a menu's Paste. Only these may carry clipboard text.
    pub fn pastes(&self) -> bool {
        self.edits("v", PageEditCommand::Paste)
    }

    /// Command-C, Command-X or a menu's Copy or Cut. Only these may put text
    /// on the clipboard.
    pub fn copies(&self) -> bool {
        self.edits("c", PageEditCommand::Copy) || self.edits("x", PageEditCommand::Cut)
    }

    fn edits(&self, key: &str, command: PageEditCommand) -> bool {
        let only_command = PageKeyModifiers {
            command: true,
            ..PageKeyModifiers::default()
        };
        self.edit_command() == Some(command)
            || (self.modifiers == only_command && self.key.eq_ignore_ascii_case(key))
    }

    pub fn valid(&self) -> bool {
        let mut characters = self.key.chars();
        let one_character =
            characters.next().is_some_and(|key| !key.is_control()) && characters.next().is_none();
        let command = self.edit_command().is_some();
        (one_character
            || command
            || NAMED_KEYS.contains(&self.key.as_str())
            || function_key(&self.key))
            && (!command || self.modifiers == PageKeyModifiers::default())
            && self.code.len() <= MAX_CODE_BYTES
            && self.code.bytes().all(|byte| byte.is_ascii_alphanumeric())
            && self
                .clipboard
                .as_ref()
                .is_none_or(|text| self.pastes() && text.len() <= MAX_PAGE_CLIPBOARD_BYTES)
    }

    /// The header and the payload: key, code, then clipboard text.
    pub fn encode(&self, navigation: u64) -> Option<Vec<u8>> {
        if navigation == 0 || !self.valid() {
            return None;
        }
        let clipboard = self.clipboard.as_deref();
        let length = match clipboard {
            Some(text) => u32::try_from(text.len()).ok()?,
            None => NO_CLIPBOARD,
        };
        let flags = (u8::from(self.repeat) * REPEAT) | (u8::from(self.answer) * ANSWER);
        let mut record = Vec::with_capacity(
            PAGE_KEY_PRESS_HEADER_BYTES
                + self.key.len()
                + self.code.len()
                + clipboard.map_or(0, str::len),
        );
        record.extend_from_slice(&navigation.to_be_bytes());
        record.extend_from_slice(&[
            self.modifiers.encode(),
            flags,
            u8::try_from(self.key.len()).ok()?,
            u8::try_from(self.code.len()).ok()?,
        ]);
        record.extend_from_slice(&length.to_be_bytes());
        record.extend_from_slice(self.key.as_bytes());
        record.extend_from_slice(self.code.as_bytes());
        record.extend_from_slice(clipboard.unwrap_or_default().as_bytes());
        Some(record)
    }
}

fn function_key(key: &str) -> bool {
    key.strip_prefix('F')
        .filter(|number| !number.starts_with('0'))
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=35).contains(&number))
}

/// Navigation, modifier bits, flags, key length and code length (one byte
/// each) and the clipboard length as a big-endian u32 (`u32::MAX` for none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageKeyPressHeader {
    pub navigation: u64,
    modifiers: PageKeyModifiers,
    flags: u8,
    key: u8,
    code: u8,
    clipboard: Option<u32>,
}

impl PageKeyPressHeader {
    pub fn decode(header: [u8; PAGE_KEY_PRESS_HEADER_BYTES]) -> Option<Self> {
        let clipboard = u32::from_be_bytes(header[12..].try_into().ok()?);
        let header = Self {
            navigation: u64::from_be_bytes(header[..8].try_into().ok()?),
            modifiers: PageKeyModifiers::decode(header[8])?,
            flags: header[9],
            key: header[10],
            code: header[11],
            clipboard: (clipboard != NO_CLIPBOARD).then_some(clipboard),
        };
        (header.navigation != 0
            && header.flags <= REPEAT | ANSWER
            && header.key != 0
            && usize::from(header.code) <= MAX_CODE_BYTES
            && header
                .clipboard
                .is_none_or(|length| length as usize <= MAX_PAGE_CLIPBOARD_BYTES))
        .then_some(header)
    }

    pub fn payload_len(self) -> usize {
        usize::from(self.key)
            + usize::from(self.code)
            + self.clipboard.map_or(0, |length| length as usize)
    }

    pub fn decode_press(self, payload: Vec<u8>) -> Result<PageKeyPress, InvalidPageKeyPress> {
        if payload.len() != self.payload_len() {
            return Err(InvalidPageKeyPress);
        }
        let payload = String::from_utf8(payload).map_err(|_| InvalidPageKeyPress)?;
        let part = |text: &str, at: usize| {
            text.split_at_checked(at)
                .map(|(part, rest)| (part.to_owned(), rest.to_owned()))
                .ok_or(InvalidPageKeyPress)
        };
        let (key, rest) = part(&payload, usize::from(self.key))?;
        let (code, clipboard) = part(&rest, usize::from(self.code))?;
        let press = PageKeyPress {
            modifiers: self.modifiers,
            repeat: self.flags & REPEAT != 0,
            answer: self.flags & ANSWER != 0,
            key,
            code,
            clipboard: self.clipboard.map(|_| clipboard),
        };
        press.valid().then_some(press).ok_or(InvalidPageKeyPress)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidPageKeyPress;

impl fmt::Display for InvalidPageKeyPress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid page key press")
    }
}

impl Error for InvalidPageKeyPress {}

/// What became of a delivered press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKeyUse {
    /// Nobody waited, or the page did not finish in time.
    Unknown = 0,
    /// The page cancelled the press or acted on it.
    Used = 1,
    /// The page handled it and left it alone.
    Unused = 2,
    /// The page handled it, but what it copied is over the bound.
    CopyTooLarge = 3,
}

impl PageKeyUse {
    pub fn decode(value: u8) -> Option<Self> {
        [Self::Unknown, Self::Used, Self::Unused, Self::CopyTooLarge]
            .into_iter()
            .find(|used| *used as u8 == value)
    }
}

/// The length that follows `PageKeyUse` in an Ok reply.
pub fn encode_copied_len(copied: Option<&str>) -> Option<[u8; 4]> {
    Some(
        match copied {
            Some(text) if text.len() <= MAX_PAGE_CLIPBOARD_BYTES => {
                u32::try_from(text.len()).ok()?
            }
            Some(_) => return None,
            None => NO_CLIPBOARD,
        }
        .to_be_bytes(),
    )
}

/// `Some(None)` when the page copied nothing, `None` for an invalid length.
pub fn decode_copied_len(length: u32) -> Option<Option<usize>> {
    match length {
        NO_CLIPBOARD => Some(None),
        length => Some(length as usize)
            .filter(|length| *length <= MAX_PAGE_CLIPBOARD_BYTES)
            .map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: &str, code: &str) -> PageKeyPress {
        PageKeyPress {
            modifiers: PageKeyModifiers::default(),
            repeat: false,
            answer: false,
            key: key.into(),
            code: code.into(),
            clipboard: None,
        }
    }

    fn decode(record: &[u8]) -> Option<(u64, PageKeyPress)> {
        let (header, payload) = record.split_first_chunk::<PAGE_KEY_PRESS_HEADER_BYTES>()?;
        let header = PageKeyPressHeader::decode(*header)?;
        Some((
            header.navigation,
            header.decode_press(payload.to_vec()).ok()?,
        ))
    }

    #[test]
    fn a_key_press_keeps_its_modifiers_repeat_key_code_and_clipboard() {
        let command = PageKeyModifiers {
            command: true,
            ..PageKeyModifiers::default()
        };
        let every = PageKeyModifiers {
            shift: true,
            control: true,
            option: true,
            command: true,
        };
        for sent in [
            press("Escape", "Escape"),
            press("PageDown", "PageDown"),
            press("F12", "F12"),
            press("Copy", ""),
            PageKeyPress {
                modifiers: command,
                answer: true,
                clipboard: Some("é\n日本".into()),
                ..press("v", "KeyV")
            },
            PageKeyPress {
                clipboard: Some(String::new()),
                ..press("Paste", "")
            },
            PageKeyPress {
                modifiers: every,
                repeat: true,
                ..press("˚", "KeyK")
            },
        ] {
            let record = sent.encode(7).unwrap();
            assert_eq!(decode(&record), Some((7, sent)));
        }
        let record = PageKeyPress {
            modifiers: command,
            ..press("c", "KeyC")
        }
        .encode(0x0102_0304_0506_0708)
        .unwrap();
        assert_eq!(
            record,
            b"\x01\x02\x03\x04\x05\x06\x07\x08\x08\x00\x01\x04\xff\xff\xff\xffcKeyC"
        );
    }

    #[test]
    fn a_malformed_key_press_is_refused_on_both_sides() {
        for key in ["", "ab", "\n", "Fn", "F0", "F01", "F36", "Undo"] {
            assert_eq!(press(key, "").encode(1), None, "{key:?}");
        }
        assert_eq!(press("a", "Key A").encode(1), None);
        assert_eq!(press("a", &"A".repeat(25)).encode(1), None);
        assert_eq!(press("a", "KeyA").encode(0), None);
        let mut picked = press("Paste", "");
        picked.modifiers.shift = true;
        assert_eq!(picked.encode(1), None);
        for (key, modifiers) in [
            ("a", PageKeyModifiers::default()),
            (
                "c",
                PageKeyModifiers {
                    command: true,
                    ..PageKeyModifiers::default()
                },
            ),
            ("Copy", PageKeyModifiers::default()),
        ] {
            let lent = PageKeyPress {
                modifiers,
                clipboard: Some("private".into()),
                ..press(key, "")
            };
            assert_eq!(lent.encode(1), None, "{key} must not carry the clipboard");
        }

        let valid = press("a", "KeyA").encode(1).unwrap();
        let changed = |index: usize, value: u8| {
            let mut record = valid.clone();
            record[index] = value;
            decode(&record)
        };
        assert!(decode(&valid).is_some());
        assert_eq!(changed(7, 0), None, "navigation zero");
        assert_eq!(changed(8, 16), None, "unknown modifier");
        assert_eq!(changed(9, 4), None, "unknown flag");
        assert_eq!(changed(10, 0), None, "empty key");
        assert_eq!(changed(11, 25), None, "oversized code");
        assert_eq!(changed(11, 3), None, "lengths differ from the payload");
        assert_eq!(changed(12, 0x7f), None, "oversized clipboard");
        assert_eq!(changed(16, 0xff), None, "not UTF-8");
        assert_eq!(changed(17, b' '), None, "not a code");
        // The boundary between key and code splits a character.
        let mut split = press("é", "").encode(1).unwrap();
        split[10..12].copy_from_slice(&[1, 1]);
        assert_eq!(decode(&split), None);
    }

    #[test]
    fn a_debugged_key_press_shows_neither_the_key_nor_the_clipboard() {
        let mut secret = press("q", "KeyQ");
        secret.clipboard = Some("hunter2".into());
        let shown = format!("{secret:?}");
        assert!(
            !shown.contains("hunter2") && !shown.contains("KeyQ"),
            "{shown}"
        );
    }

    #[test]
    fn a_reply_tells_no_copy_from_an_empty_one() {
        let length = |copied| encode_copied_len(copied).map(u32::from_be_bytes);
        assert_eq!(decode_copied_len(length(None).unwrap()), Some(None));
        assert_eq!(decode_copied_len(length(Some("")).unwrap()), Some(Some(0)));
        assert_eq!(decode_copied_len(length(Some("é")).unwrap()), Some(Some(2)));
        assert_eq!(decode_copied_len(MAX_PAGE_CLIPBOARD_BYTES as u32 + 1), None);
        assert_eq!(PageKeyUse::decode(2), Some(PageKeyUse::Unused));
        assert_eq!(PageKeyUse::decode(3), Some(PageKeyUse::CopyTooLarge));
        assert_eq!(PageKeyUse::decode(4), None);
    }
}
