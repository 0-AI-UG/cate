use super::{key_down, key_down_with_option, paste_shortcut};
use crate::native_ui::terminal_settings;
use cate_client::encode_terminal_input;
use cate_desktop::TerminalPreferences;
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

#[test]
#[ignore = "gap: terminal-inherited-editor-font-size"]
fn terminal_settings_feed_the_native_option_key_contrast_and_inherited_font() {
    let preferences = TerminalPreferences {
        option_is_meta: false,
        contrast: 7.0,
        ..Default::default()
    };
    let option_e = KeyDownEvent {
        keystroke: Keystroke {
            key: "e".into(),
            key_char: Some("é".into()),
            modifiers: Modifiers {
                alt: true,
                ..Default::default()
            },
        },
        is_held: false,
        prefer_character_input: false,
    };
    let input = key_down_with_option(true, &option_e, 0, preferences.option_is_meta).unwrap();
    assert_eq!(
        encode_terminal_input(0, input.as_event()).unwrap(),
        "é".as_bytes()
    );

    let paired = terminal_settings::contrasted([70; 3], [30; 3], preferences.contrast);
    let lower = terminal_settings::contrasted([70; 3], [30; 3], 4.5);
    assert!(paired[0] > lower[0]);
    assert!(paired.iter().all(|channel| *channel == paired[0]));
    assert!(!preferences.cursor_blink);
    assert_eq!(
        terminal_settings::font_size(&preferences),
        f32::from(cate_desktop::EditorPreferences::default().font_size),
        "the view currently resolves inherited terminal size independently of the editor"
    );
}

#[test]
#[ignore = "gap: terminal-inherited-editor-font-size"]
fn zero_terminal_font_size_resolves_to_the_configured_editor_size() {
    let editor = cate_desktop::EditorPreferences {
        font_size: 15,
        ..Default::default()
    };
    let mut terminal = TerminalPreferences {
        font_size: 14,
        ..Default::default()
    };
    assert_eq!(terminal_settings::font_size(&terminal), 14.0);
    terminal.font_size = 0;
    assert_eq!(
        terminal_settings::font_size(&terminal),
        f32::from(editor.font_size),
        "zero terminal font size inherits the configured editor size"
    );
}
