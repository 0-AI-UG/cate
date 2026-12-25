//! Keys as macOS and Chromium number them, and the edits macOS binds to them.
use cate_protocol::browser_host::PageKeyModifiers;

pub(super) struct Physical {
    pub(super) mac: i32,
    pub(super) windows: i32,
    pub(super) text: Option<String>,
}

impl Physical {
    /// What AppKit has as the character of the key.
    pub(super) fn character(&self) -> u16 {
        match self.mac {
            36 => 0x0d,
            48 => 0x09,
            51 => 0x7f,
            53 => 0x1b,
            117 => 0xf728,
            115 => 0xf729,
            119 => 0xf72b,
            116 => 0xf72c,
            121 => 0xf72d,
            123 => 0xf702,
            124 => 0xf703,
            125 => 0xf701,
            126 => 0xf700,
            _ if (0x70..0x88).contains(&self.windows) && self.text.is_none() => {
                0xf704 + (self.windows - 0x70) as u16
            }
            _ => self
                .text
                .as_ref()
                .and_then(|text| text.encode_utf16().next())
                .unwrap_or_default(),
        }
    }
}

/// `code`, the key of a Mac keyboard and the key of a Windows one.
const KEYS: &[(&str, i32, i32)] = &[
    ("KeyA", 0, 0x41),
    ("KeyB", 11, 0x42),
    ("KeyC", 8, 0x43),
    ("KeyD", 2, 0x44),
    ("KeyE", 14, 0x45),
    ("KeyF", 3, 0x46),
    ("KeyG", 5, 0x47),
    ("KeyH", 4, 0x48),
    ("KeyI", 34, 0x49),
    ("KeyJ", 38, 0x4a),
    ("KeyK", 40, 0x4b),
    ("KeyL", 37, 0x4c),
    ("KeyM", 46, 0x4d),
    ("KeyN", 45, 0x4e),
    ("KeyO", 31, 0x4f),
    ("KeyP", 35, 0x50),
    ("KeyQ", 12, 0x51),
    ("KeyR", 15, 0x52),
    ("KeyS", 1, 0x53),
    ("KeyT", 17, 0x54),
    ("KeyU", 32, 0x55),
    ("KeyV", 9, 0x56),
    ("KeyW", 13, 0x57),
    ("KeyX", 7, 0x58),
    ("KeyY", 16, 0x59),
    ("KeyZ", 6, 0x5a),
    ("Digit0", 29, 0x30),
    ("Digit1", 18, 0x31),
    ("Digit2", 19, 0x32),
    ("Digit3", 20, 0x33),
    ("Digit4", 21, 0x34),
    ("Digit5", 23, 0x35),
    ("Digit6", 22, 0x36),
    ("Digit7", 26, 0x37),
    ("Digit8", 28, 0x38),
    ("Digit9", 25, 0x39),
    ("Minus", 27, 0xbd),
    ("Equal", 24, 0xbb),
    ("BracketLeft", 33, 0xdb),
    ("BracketRight", 30, 0xdd),
    ("Backslash", 42, 0xdc),
    ("Semicolon", 41, 0xba),
    ("Quote", 39, 0xde),
    ("Comma", 43, 0xbc),
    ("Period", 47, 0xbe),
    ("Slash", 44, 0xbf),
    ("Backquote", 50, 0xc0),
    ("Space", 49, 0x20),
    ("Enter", 36, 0x0d),
    ("Tab", 48, 0x09),
    ("Backspace", 51, 0x08),
    ("Delete", 117, 0x2e),
    ("Escape", 53, 0x1b),
    ("ArrowLeft", 123, 0x25),
    ("ArrowUp", 126, 0x26),
    ("ArrowRight", 124, 0x27),
    ("ArrowDown", 125, 0x28),
    ("Home", 115, 0x24),
    ("End", 119, 0x23),
    ("PageUp", 116, 0x21),
    ("PageDown", 121, 0x22),
    ("F1", 122, 0x70),
    ("F2", 120, 0x71),
    ("F3", 99, 0x72),
    ("F4", 118, 0x73),
    ("F5", 96, 0x74),
    ("F6", 97, 0x75),
    ("F7", 98, 0x76),
    ("F8", 100, 0x77),
    ("F9", 101, 0x78),
    ("F10", 109, 0x79),
    ("F11", 103, 0x7a),
    ("F12", 111, 0x7b),
    ("F13", 105, 0x7c),
    ("F14", 107, 0x7d),
    ("F15", 113, 0x7e),
    ("F16", 106, 0x7f),
    ("F17", 64, 0x80),
    ("F18", 79, 0x81),
    ("F19", 80, 0x82),
    ("F20", 90, 0x83),
];

pub(super) fn physical(key: &str, code: &str) -> Physical {
    let (mac, windows) = KEYS
        .iter()
        .find(|(name, ..)| *name == code || code.is_empty() && *name == key)
        .map_or((0, 0), |(_, mac, windows)| (*mac, *windows));
    let one = key.chars().nth(1).is_none();
    let text = match key {
        "Enter" => Some("\r".into()),
        _ => one.then(|| key.to_owned()),
    };
    Physical { mac, windows, text }
}

/// The `code` of an ASCII character on a US keyboard.
pub(super) fn code(character: char) -> String {
    if character.is_ascii_alphabetic() {
        return format!("Key{}", character.to_ascii_uppercase());
    }
    if character.is_ascii_digit() {
        return format!("Digit{character}");
    }
    if let Some(digit) = ")!@#$%^&*(".find(character) {
        return format!("Digit{digit}");
    }
    match character {
        ' ' => "Space",
        '-' | '_' => "Minus",
        '=' | '+' => "Equal",
        '[' | '{' => "BracketLeft",
        ']' | '}' => "BracketRight",
        '\\' | '|' => "Backslash",
        ';' | ':' => "Semicolon",
        '\'' | '"' => "Quote",
        ',' | '<' => "Comma",
        '.' | '>' => "Period",
        '/' | '?' => "Slash",
        '`' | '~' => "Backquote",
        _ => "",
    }
    .into()
}

/// What macOS makes of a key in a text field. Chromium learns it with the
/// key, as it gets no key from AppKit here.
pub(super) fn commands(key: &str, held: PageKeyModifiers) -> &'static [&'static str] {
    let held = (held.shift, held.control, held.option, held.command);
    const NONE: (bool, bool, bool, bool) = (false, false, false, false);
    const SHIFT: (bool, bool, bool, bool) = (true, false, false, false);
    const CONTROL: (bool, bool, bool, bool) = (false, true, false, false);
    const OPTION: (bool, bool, bool, bool) = (false, false, true, false);
    const COMMAND: (bool, bool, bool, bool) = (false, false, false, true);
    const SHIFT_OPTION: (bool, bool, bool, bool) = (true, false, true, false);
    const SHIFT_COMMAND: (bool, bool, bool, bool) = (true, false, false, true);
    match (key.to_ascii_lowercase().as_str(), held) {
        ("a", COMMAND) => &["selectAll"],
        ("z", COMMAND) => &["undo"],
        ("z", SHIFT_COMMAND) => &["redo"],
        ("a", CONTROL) => &["moveToBeginningOfParagraph"],
        ("e", CONTROL) => &["moveToEndOfParagraph"],
        ("b", CONTROL) | ("arrowleft", NONE) => &["moveLeft"],
        ("f", CONTROL) | ("arrowright", NONE) => &["moveRight"],
        ("p", CONTROL) | ("arrowup", NONE) => &["moveUp"],
        ("n", CONTROL) | ("arrowdown", NONE) => &["moveDown"],
        ("d", CONTROL) | ("delete", NONE | SHIFT) => &["deleteForward"],
        ("h", CONTROL) | ("backspace", NONE | SHIFT) => &["deleteBackward"],
        ("k", CONTROL) => &["deleteToEndOfParagraph"],
        ("t", CONTROL) => &["transpose"],
        ("arrowleft", SHIFT) => &["moveLeftAndModifySelection"],
        ("arrowright", SHIFT) => &["moveRightAndModifySelection"],
        ("arrowup", SHIFT) => &["moveUpAndModifySelection"],
        ("arrowdown", SHIFT) => &["moveDownAndModifySelection"],
        ("arrowleft", OPTION) => &["moveWordLeft"],
        ("arrowright", OPTION) => &["moveWordRight"],
        ("arrowup", OPTION) => &["moveBackward", "moveToBeginningOfParagraph"],
        ("arrowdown", OPTION) => &["moveForward", "moveToEndOfParagraph"],
        ("arrowleft", SHIFT_OPTION) => &["moveWordLeftAndModifySelection"],
        ("arrowright", SHIFT_OPTION) => &["moveWordRightAndModifySelection"],
        ("arrowup", SHIFT_OPTION) => &["moveParagraphBackwardAndModifySelection"],
        ("arrowdown", SHIFT_OPTION) => &["moveParagraphForwardAndModifySelection"],
        ("arrowleft", COMMAND) => &["moveToLeftEndOfLine"],
        ("arrowright", COMMAND) => &["moveToRightEndOfLine"],
        ("arrowup", COMMAND) => &["moveToBeginningOfDocument"],
        ("arrowdown", COMMAND) => &["moveToEndOfDocument"],
        ("arrowleft", SHIFT_COMMAND) => &["moveToLeftEndOfLineAndModifySelection"],
        ("arrowright", SHIFT_COMMAND) => &["moveToRightEndOfLineAndModifySelection"],
        ("arrowup", SHIFT_COMMAND) => &["moveToBeginningOfDocumentAndModifySelection"],
        ("arrowdown", SHIFT_COMMAND) => &["moveToEndOfDocumentAndModifySelection"],
        ("backspace", OPTION) => &["deleteWordBackward"],
        ("backspace", COMMAND) => &["deleteToBeginningOfLine"],
        ("delete", OPTION) => &["deleteWordForward"],
        ("home", NONE) => &["scrollToBeginningOfDocument"],
        ("end", NONE) => &["scrollToEndOfDocument"],
        ("home", SHIFT) => &["moveToBeginningOfDocumentAndModifySelection"],
        ("end", SHIFT) => &["moveToEndOfDocumentAndModifySelection"],
        ("pageup", NONE) => &["scrollPageUp"],
        ("pagedown", NONE) => &["scrollPageDown"],
        ("pageup", SHIFT) => &["pageUpAndModifySelection"],
        ("pagedown", SHIFT) => &["pageDownAndModifySelection"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_has_its_number_its_text_and_its_edit() {
        let key = physical("A", "KeyA");
        assert_eq!((key.mac, key.windows, key.character()), (0, 0x41, 0x41));
        assert_eq!(physical("ArrowUp", "ArrowUp").text, None);
        assert_eq!(physical("ArrowUp", "ArrowUp").character(), 0xf700);
        assert_eq!(physical("F5", "F5").character(), 0xf708);
        assert_eq!(physical("Enter", "Enter").text.as_deref(), Some("\r"));
        let held = PageKeyModifiers {
            option: true,
            shift: true,
            ..PageKeyModifiers::default()
        };
        assert_eq!(
            commands("ArrowLeft", held),
            ["moveWordLeftAndModifySelection"]
        );
        assert!(commands("b", held).is_empty());
    }
}
