use cate_client::{
    TerminalEncodingError as Error, TerminalInputEvent as Input, TerminalMouseAction as Action,
    TerminalMouseButton as Button, TerminalMouseEvent as Mouse, TerminalWheelDirection as Wheel,
    encode_terminal_input as encode, terminal_modifiers::*,
};
use cate_protocol::terminal_screen::modes as m;
fn mouse(action: Action) -> Mouse {
    Mouse {
        row: 1,
        col: 2,
        modifiers: 0,
        action,
    }
}
fn bytes(modes: u32, action: Action) -> Vec<u8> {
    encode(modes, Input::Mouse(mouse(action))).unwrap()
}
#[test]
fn x10_reports_only_unmodified_button_presses() {
    let event = Mouse {
        modifiers: SHIFT | ALT | CONTROL,
        ..mouse(Action::Press(Button::Middle))
    };
    assert_eq!(
        encode(m::MOUSE_X10, Input::Mouse(event)).unwrap(),
        b"\x1b[M!#\""
    );
    for action in [
        Action::Release(Button::Left),
        Action::Wheel(Wheel::Up),
        Action::Motion {
            held: Some(Button::Left),
        },
    ] {
        assert!(bytes(m::MOUSE_X10, action).is_empty());
    }
    // The wheel moves the cursor on the alternate screen, as without tracking.
    let pager = m::MOUSE_X10 | m::ALT_SCREEN | m::ALTERNATE_SCROLL;
    assert_eq!(bytes(pager, Action::Wheel(Wheel::Up)), b"\x1b[A");
}
#[test]
fn mouse_buttons_releases_modifiers_and_wheels_use_the_selected_encoding() {
    let mode = m::MOUSE_REPORT_CLICK;
    assert_eq!(bytes(mode, Action::Press(Button::Left)), b"\x1b[M #\"");
    assert_eq!(bytes(mode, Action::Release(Button::Right)), b"\x1b[M##\"");
    let event = Mouse {
        modifiers: SHIFT | ALT | CONTROL,
        ..mouse(Action::Press(Button::Middle))
    };
    assert_eq!(encode(mode, Input::Mouse(event)).unwrap(), b"\x1b[M=#\"");
    assert_eq!(
        encode(mode | m::SGR_MOUSE, Input::Mouse(event)).unwrap(),
        b"\x1b[<29;3;2M"
    );
    assert_eq!(
        bytes(mode | m::SGR_MOUSE, Action::Release(Button::Right)),
        b"\x1b[<2;3;2m"
    );
    for (direction, code) in [
        (Wheel::Up, 64),
        (Wheel::Down, 65),
        (Wheel::Left, 66),
        (Wheel::Right, 67),
    ] {
        assert_eq!(
            bytes(mode | m::SGR_MOUSE, Action::Wheel(direction)),
            format!("\x1b[<{code};3;2M").as_bytes()
        );
    }
    assert_eq!(
        bytes(mode | m::SGR_MOUSE, Action::Press(Button::Extra(8))),
        b"\x1b[<128;3;2M"
    );
    assert_eq!(
        bytes(mode | m::SGR_MOUSE, Action::Release(Button::Extra(11))),
        b"\x1b[<131;3;2m"
    );
}
#[test]
fn motion_and_disabled_tracking_do_not_invent_application_input() {
    for mode in [0, m::MOUSE_REPORT_CLICK] {
        assert!(
            bytes(
                mode,
                Action::Motion {
                    held: Some(Button::Left)
                }
            )
            .is_empty()
        );
    }
    assert!(bytes(m::MOUSE_DRAG, Action::Motion { held: None }).is_empty());
    assert_eq!(
        bytes(
            m::MOUSE_DRAG | m::SGR_MOUSE,
            Action::Motion {
                held: Some(Button::Right)
            }
        ),
        b"\x1b[<34;3;2M"
    );
    assert_eq!(
        bytes(
            m::MOUSE_MOTION | m::SGR_MOUSE,
            Action::Motion { held: None }
        ),
        b"\x1b[<35;3;2M"
    );
    for action in [
        Action::Press(Button::Left),
        Action::Release(Button::Left),
        Action::Wheel(Wheel::Up),
    ] {
        assert!(bytes(m::SGR_MOUSE, action).is_empty());
    }
}
#[test]
fn coordinates_have_checked_encoding_limits_without_wrapping_or_clamping() {
    let event = Mouse {
        row: 222,
        col: 222,
        ..mouse(Action::Press(Button::Left))
    };
    assert_eq!(
        encode(m::MOUSE_REPORT_CLICK, Input::Mouse(event)).unwrap(),
        [27, b'[', b'M', 32, 255, 255]
    );
    assert_eq!(
        encode(
            m::MOUSE_REPORT_CLICK,
            Input::Mouse(Mouse { col: 223, ..event })
        ),
        Err(Error::CoordinateOutOfRange)
    );
    let mode = m::MOUSE_REPORT_CLICK | m::UTF8_MOUSE;
    assert_eq!(
        encode(
            mode,
            Input::Mouse(Mouse {
                col: 199,
                row: 1,
                ..event
            })
        )
        .unwrap(),
        "\x1b[M è\"".as_bytes()
    );
    let result = encode(
        mode,
        Input::Mouse(Mouse {
            col: 2014,
            row: 2014,
            ..event
        }),
    )
    .unwrap();
    assert_eq!(result, "\x1b[M \u{7ff}\u{7ff}".as_bytes());
    assert_eq!(
        encode(mode, Input::Mouse(Mouse { col: 2015, ..event })),
        Err(Error::CoordinateOutOfRange)
    );
    assert_eq!(
        encode(
            m::MOUSE_REPORT_CLICK | m::SGR_MOUSE,
            Input::Mouse(Mouse {
                col: u16::MAX,
                row: u16::MAX,
                ..event
            })
        )
        .unwrap(),
        b"\x1b[<0;65536;65536M"
    );
    for mode in [
        m::MOUSE_REPORT_CLICK | m::MOUSE_DRAG,
        m::SGR_MOUSE | m::UTF8_MOUSE,
    ] {
        assert_eq!(encode(mode, Input::Mouse(event)), Err(Error::InvalidEvent));
    }
    assert_eq!(
        bytes(
            m::MOUSE_MOTION | m::UTF8_MOUSE,
            Action::Motion {
                held: Some(Button::Extra(11))
            }
        ),
        "\x1b[M\u{c3}#\"".as_bytes()
    );
}
#[test]
fn alternate_scroll_reuses_cursor_and_keyboard_modes_only_for_vertical_steps() {
    let mode = m::ALT_SCREEN | m::ALTERNATE_SCROLL;
    assert_eq!(bytes(mode, Action::Wheel(Wheel::Up)), b"\x1b[A");
    assert_eq!(
        bytes(mode | m::APP_CURSOR, Action::Wheel(Wheel::Down)),
        b"\x1bOB"
    );
    assert_eq!(
        bytes(
            mode | m::REPORT_ALL_KEYS_AS_ESC | m::REPORT_EVENT_TYPES,
            Action::Wheel(Wheel::Up)
        ),
        b"\x1b[1;1:1A"
    );
    assert!(bytes(mode, Action::Wheel(Wheel::Left)).is_empty());
    assert!(
        encode(
            mode,
            Input::Mouse(Mouse {
                modifiers: SHIFT,
                ..mouse(Action::Wheel(Wheel::Up))
            })
        )
        .unwrap()
        .is_empty()
    );
    assert!(bytes(m::ALT_SCREEN, Action::Wheel(Wheel::Up)).is_empty());
    assert!(bytes(m::ALTERNATE_SCROLL, Action::Wheel(Wheel::Up)).is_empty());
    assert_eq!(
        bytes(
            mode | m::MOUSE_REPORT_CLICK | m::SGR_MOUSE,
            Action::Wheel(Wheel::Up)
        ),
        b"\x1b[<64;3;2M"
    );
}
#[test]
fn mouse_modifier_space_and_invalid_buttons_remain_explicit_and_bounded() {
    for modifiers in 0..=u8::MAX {
        for action in [
            Action::Press(Button::Left),
            Action::Release(Button::Right),
            Action::Motion { held: None },
            Action::Wheel(Wheel::Right),
        ] {
            let event = Mouse {
                modifiers,
                ..mouse(action)
            };
            let result = encode(m::MOUSE_MOTION | m::SGR_MOUSE, Input::Mouse(event));
            if modifiers & (SUPER | HYPER) != 0 {
                assert_eq!(result, Err(Error::UnsupportedModifiers));
            } else {
                let b = result.unwrap();
                assert!(b.len() < 32);
                assert!(b.starts_with(b"\x1b[<"));
            }
        }
    }
    for b in [0, 1, 3, 4, 7, 12, u8::MAX] {
        assert_eq!(
            encode(
                m::MOUSE_REPORT_CLICK,
                Input::Mouse(mouse(Action::Press(Button::Extra(b))))
            ),
            Err(Error::InvalidEvent)
        );
    }
}
