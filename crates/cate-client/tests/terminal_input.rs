use cate_client::{
    TerminalEncodingError as Error, TerminalInputEvent as Input, TerminalKey as Key,
    TerminalKeyEvent as Event, TerminalKeyPhase as Phase, encode_terminal_input as encode,
    terminal_modifiers::*,
};
use cate_protocol::terminal_screen::modes as m;
fn event(key: Key) -> Event<'static> {
    Event {
        key,
        modifiers: 0,
        phase: Phase::Press,
        text: None,
        shifted: None,
        base_layout: None,
    }
}
#[test]
fn legacy_keys_follow_cursor_function_control_and_keypad_modes() {
    for (k, normal, app) in [
        (Key::Up, "\x1b[A", "\x1bOA"),
        (Key::End, "\x1b[F", "\x1bOF"),
        (Key::Function(3), "\x1bOR", "\x1bOR"),
        (Key::Function(12), "\x1b[24~", "\x1b[24~"),
    ] {
        assert_eq!(encode(0, Input::Key(event(k))).unwrap(), normal.as_bytes());
        assert_eq!(
            encode(m::APP_CURSOR, Input::Key(event(k))).unwrap(),
            app.as_bytes()
        );
    }
    let mut e = event(Key::Function(3));
    e.modifiers = CONTROL | SHIFT;
    assert_eq!(encode(0, Input::Key(e)).unwrap(), b"\x1b[1;6R");
    e = event(Key::Character('c'));
    e.modifiers = CONTROL | ALT;
    assert_eq!(encode(0, Input::Key(e)).unwrap(), b"\x1b\x03");
    e = event(Key::Character('a'));
    e.modifiers = SHIFT;
    e.shifted = Some('A');
    assert_eq!(encode(0, Input::Key(e)).unwrap(), b"A");
    e = event(Key::Tab);
    e.modifiers = SHIFT;
    assert_eq!(encode(0, Input::Key(e)).unwrap(), b"\x1b[Z");
    for (n, c, suffix) in [
        (57399, b'0', b'p'),
        (57409, b'.', b'n'),
        (57410, b'/', b'o'),
        (57414, b'\r', b'M'),
        (57416, b',', b'l'),
    ] {
        let e = event(Key::Functional(n));
        assert_eq!(encode(0, Input::Key(e)).unwrap(), [c]);
        assert_eq!(
            encode(m::APP_KEYPAD, Input::Key(e)).unwrap(),
            [27, b'O', suffix]
        );
        assert_eq!(
            encode(
                m::APP_KEYPAD,
                Input::Key(Event {
                    modifiers: NUM_LOCK,
                    ..e
                })
            )
            .unwrap(),
            [c]
        );
    }
}
#[test]
fn kitty_enhancements_preserve_alternates_modifiers_events_and_associated_text() {
    let modes = m::DISAMBIGUATE_ESC_CODES
        | m::REPORT_EVENT_TYPES
        | m::REPORT_ALTERNATE_KEYS
        | m::REPORT_ALL_KEYS_AS_ESC
        | m::REPORT_ASSOCIATED_TEXT;
    let mut e = event(Key::Character('a'));
    e.modifiers = SHIFT | CONTROL | CAPS_LOCK;
    e.shifted = Some('A');
    e.base_layout = Some('q');
    e.text = Some("Aλ");
    assert_eq!(
        encode(modes, Input::Key(e)).unwrap(),
        b"\x1b[97:65:113;70:1;65:955u"
    );
    e.phase = Phase::Release;
    assert_eq!(
        encode(modes, Input::Key(e)).unwrap(),
        b"\x1b[97:65:113;70:3u"
    );
    e.phase = Phase::Repeat;
    assert_eq!(
        encode(modes, Input::Key(e)).unwrap(),
        b"\x1b[97:65:113;70:2;65:955u"
    );
    e = event(Key::Character('c'));
    e.modifiers = CONTROL;
    assert_eq!(
        encode(m::DISAMBIGUATE_ESC_CODES, Input::Key(e)).unwrap(),
        b"\x1b[99;5u"
    );
    e = event(Key::Enter);
    assert_eq!(
        encode(
            m::DISAMBIGUATE_ESC_CODES | m::REPORT_EVENT_TYPES,
            Input::Key(e)
        )
        .unwrap(),
        b"\r"
    );
    e.phase = Phase::Release;
    assert!(
        encode(
            m::DISAMBIGUATE_ESC_CODES | m::REPORT_EVENT_TYPES,
            Input::Key(e)
        )
        .unwrap()
        .is_empty()
    );
    e = event(Key::Function(3));
    assert_eq!(encode(modes, Input::Key(e)).unwrap(), b"\x1b[13;1:1~");
    e = event(Key::Functional(57414));
    assert_eq!(
        encode(m::DISAMBIGUATE_ESC_CODES, Input::Key(e)).unwrap(),
        b"\x1b[57414u"
    );
}

#[test]
fn kitty_paired_releases_use_press_eligibility_and_current_modifiers() {
    let modes = m::DISAMBIGUATE_ESC_CODES | m::REPORT_EVENT_TYPES;
    let mut pressed = event(Key::Character('c'));
    pressed.modifiers = CONTROL;
    assert_eq!(encode(modes, Input::Key(pressed)).unwrap(), b"\x1b[99;5:1u");
    let release = Input::KeyRelease {
        pressed,
        modifiers: 0,
    };
    assert_eq!(encode(modes, release).unwrap(), b"\x1b[99;1:3u");
    assert!(
        encode(m::DISAMBIGUATE_ESC_CODES, release)
            .unwrap()
            .is_empty()
    );

    // Adding a modifier after an ordinary text press cannot invent a pair.
    pressed.modifiers = 0;
    assert_eq!(encode(modes, Input::Key(pressed)).unwrap(), b"c");
    assert!(
        encode(
            modes,
            Input::KeyRelease {
                pressed,
                modifiers: CONTROL,
            },
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn committed_text_paste_and_focus_are_distinct_bounded_intents() {
    assert!(
        encode(m::REPORT_ALL_KEYS_AS_ESC, Input::Text(""))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        encode(0, Input::Text("e\u{301}界")).unwrap(),
        "e\u{301}界".as_bytes()
    );
    assert_eq!(
        encode(m::REPORT_ALL_KEYS_AS_ESC, Input::Text("e\u{301}界")).unwrap(),
        b"\x1b[0;1;101:769:30028u"
    );
    assert_eq!(
        encode(m::REPORT_ALL_KEYS_AS_ESC, Input::Text("λ")).unwrap(),
        b"\x1b[0;1;955u"
    );
    assert_eq!(
        encode(
            m::BRACKETED_PASTE,
            Input::Paste("a\r\nb\nc\r\x1b[201~\x03\u{9b}Z\0\t")
        )
        .unwrap(),
        b"\x1b[200~a\rb\rc\r[201~Z\t\x1b[201~"
    );
    assert!(encode(0, Input::Focus(true)).unwrap().is_empty());
    assert_eq!(
        encode(m::FOCUS_IN_OUT, Input::Focus(false)).unwrap(),
        b"\x1b[O"
    );
    assert_eq!(encode(0, Input::Text("\x1b[3~")), Err(Error::InvalidEvent));
    let max = "x".repeat(cate_protocol::terminal_rpc::MAX_INPUT_BYTES);
    assert!(encode(0, Input::Paste(&max)).is_ok());
    assert_eq!(
        encode(m::BRACKETED_PASTE, Input::Paste(&max)),
        Err(Error::TooLarge)
    );
    assert_eq!(
        encode(m::REPORT_ALL_KEYS_AS_ESC, Input::Text(&max)),
        Err(Error::TooLarge)
    );
}
#[test]
fn invalid_keys_and_unsupported_legacy_modifiers_cannot_silently_send_text() {
    for key in [
        Key::Function(0),
        Key::Function(36),
        Key::Functional(57364),
        Key::Functional(57455),
        Key::Character('\0'),
    ] {
        assert_eq!(encode(0, Input::Key(event(key))), Err(Error::InvalidEvent));
    }
    let mut e = event(Key::Character('a'));
    e.modifiers = SUPER;
    assert_eq!(encode(0, Input::Key(e)), Err(Error::UnsupportedModifiers));
    e.modifiers = SHIFT;
    assert_eq!(encode(0, Input::Key(e)), Err(Error::InvalidEvent));
    e = event(Key::Functional(57441));
    assert!(encode(0, Input::Key(e)).unwrap().is_empty());
    e.phase = Phase::Release;
    assert!(encode(0, Input::Key(e)).unwrap().is_empty());
    assert_eq!(
        encode(1 << 31, Input::Focus(true)),
        Err(Error::InvalidEvent)
    );
}
#[test]
fn every_keyboard_flag_combination_has_bounded_deterministic_event_encoding() {
    let flags = [
        m::DISAMBIGUATE_ESC_CODES,
        m::REPORT_EVENT_TYPES,
        m::REPORT_ALTERNATE_KEYS,
        m::REPORT_ALL_KEYS_AS_ESC,
        m::REPORT_ASSOCIATED_TEXT,
    ];
    for bits in 0..32 {
        let modes = flags
            .iter()
            .enumerate()
            .filter(|(i, _)| bits & (1 << i) != 0)
            .fold(0, |a, (_, f)| a | f);
        for modifiers in 0..=u8::MAX {
            for phase in [Phase::Press, Phase::Repeat, Phase::Release] {
                for key in [
                    Key::Character('a'),
                    Key::Up,
                    Key::Enter,
                    Key::Function(3),
                    Key::Functional(57414),
                    Key::Functional(57441),
                ] {
                    let e = Event {
                        key,
                        modifiers,
                        phase,
                        text: Some("A"),
                        shifted: Some('A'),
                        base_layout: Some('a'),
                    };
                    let a = encode(modes, Input::Key(e));
                    let b = encode(modes, Input::Key(e));
                    assert_eq!(a, b);
                    if let Ok(bytes) = a {
                        assert!(bytes.len() <= cate_protocol::terminal_rpc::MAX_INPUT_BYTES);
                    }
                }
            }
        }
    }
}

#[test]
fn modified_basic_keys_send_legacy_csi_u_outside_kitty_modes() {
    for (key, modifiers, expected) in [
        (Key::Enter, SHIFT, &b"\x1b[13;2u"[..]),
        (Key::Enter, ALT, b"\x1b[13;3u"),
        (Key::Enter, CONTROL | CAPS_LOCK, b"\x1b[13;5u"),
        (Key::Tab, CONTROL, b"\x1b[9;5u"),
        (Key::Tab, CONTROL | SHIFT, b"\x1b[9;6u"),
        (Key::Tab, SHIFT, b"\x1b[Z"),
        (Key::Backspace, CONTROL, b"\x1b[127;5u"),
        (Key::Escape, SHIFT, b"\x1b[27;2u"),
        (Key::Enter, 0, b"\r"),
        (Key::Enter, CAPS_LOCK, b"\r"),
        (Key::Backspace, 0, b"\x7f"),
    ] {
        let mut e = event(key);
        e.modifiers = modifiers;
        assert_eq!(encode(0, Input::Key(e)).unwrap(), expected, "{key:?}");
        e.phase = Phase::Repeat;
        assert_eq!(encode(0, Input::Key(e)).unwrap(), expected, "{key:?}");
    }
    // Kitty keyboard modes keep their own encoding.
    let mut e = event(Key::Enter);
    e.modifiers = SHIFT;
    assert_eq!(
        encode(m::DISAMBIGUATE_ESC_CODES, Input::Key(e)).unwrap(),
        b"\r"
    );
}
