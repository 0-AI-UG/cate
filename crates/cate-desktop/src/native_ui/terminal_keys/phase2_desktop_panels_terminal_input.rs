use super::{key_down, paste_shortcut};
use cate_client::encode_terminal_input;
use gpui_kit::{KeyDownEvent, Keystroke, Modifiers};

#[test]
fn macos_control_v_stays_a_terminal_byte_while_command_v_selects_clipboard_paste() {
    let press = |modifiers| KeyDownEvent {
        keystroke: Keystroke {
            key: "v".into(),
            key_char: None,
            modifiers,
        },
        is_held: false,
        prefer_character_input: false,
    };
    let control = press(Modifiers {
        control: true,
        ..Default::default()
    });
    assert!(!paste_shortcut(&control));
    let input = key_down(true, &control, 0).unwrap();
    assert_eq!(encode_terminal_input(0, input.as_event()).unwrap(), [0x16]);

    let command = press(Modifiers {
        platform: true,
        ..Default::default()
    });
    assert!(paste_shortcut(&command));
    assert!(key_down(true, &command, 0).is_none());
}
