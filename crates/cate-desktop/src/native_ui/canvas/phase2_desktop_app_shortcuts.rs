use super::{PlainKey, plain_key};
use crate::native_ui::terminal_keys::key_down;
use cate_client::encode_terminal_input;
use cate_model::interaction::{CanvasAction, canvas_action};
use gpui_kit::{KeyDownEvent, Keystroke, Modifiers};

fn key(key: &str, modifiers: Modifiers) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke {
            key: key.into(),
            key_char: None,
            modifiers,
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
fn forward_delete_is_a_panel_selection_action_only_outside_terminal_focus() {
    let press = key("delete", Modifiers::default());
    assert_eq!(
        plain_key("delete", false, false),
        Some(PlainKey::CloseSelection)
    );
    assert!(key_down(false, &press, 0).is_none());
    let terminal = key_down(true, &press, 0).unwrap();
    assert_eq!(
        encode_terminal_input(0, terminal.as_event()).unwrap(),
        b"\x1b[3~"
    );
}

#[test]
fn command_backspace_is_a_canvas_delete_that_yields_to_the_shell_line_editor() {
    let canvas = canvas_action("backspace", true, false, false, false).unwrap();
    assert_eq!(canvas.action, CanvasAction::DeleteNode);
    assert!(canvas.yields_to_keyboard_owner);

    let press = key(
        "backspace",
        Modifiers {
            platform: true,
            ..Default::default()
        },
    );
    let shell = key_down(true, &press, 0).unwrap();
    assert_eq!(encode_terminal_input(0, shell.as_event()).unwrap(), b"\x15");
}
