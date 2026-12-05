use std::process::{Command, Output};

fn browser_press(key: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cate"))
        .args(["browser", "press", key])
        .env_clear()
        .output()
        .unwrap()
}

#[test]
fn the_browser_press_command_names_unsupported_keys_before_contacting_the_runtime() {
    for key in ["Hyper+a", "F13"] {
        let output = browser_press(key);

        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(key), "{diagnostic}");
        assert!(!diagnostic.contains("workspace runtime"), "{diagnostic}");
        assert!(!diagnostic.contains("CATE_SOCKET"), "{diagnostic}");
    }
}

#[test]
#[ignore = "gap: browser-press-text-and-shortcut-grammar"]
fn browser_press_admits_named_text_and_modified_keys() {
    for key in ["enter", "Enter", "Shift+1", "Ctrl+a"] {
        let output = browser_press(key);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{key}: {diagnostic}");
        assert!(diagnostic.contains("CATE_SOCKET"), "{key}: {diagnostic}");
    }
}

#[test]
#[ignore = "gap: browser-press-editing-and-page-keys"]
fn browser_press_admits_editing_shortcuts_and_page_keys() {
    for key in ["enter", "cmd+a", "Meta+a", "PageDown", "Shift+PageUp"] {
        let output = browser_press(key);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{key}: {diagnostic}");
        assert!(diagnostic.contains("CATE_SOCKET"), "{key}: {diagnostic}");
    }
}

#[test]
#[ignore = "gap: browser-press-key-error-kinds"]
fn browser_press_distinguishes_unsupported_modifiers_from_unsupported_keys() {
    for (key, reason) in [
        ("Hyper+a", "unsupported-key-modifier:Hyper"),
        ("F13", "unsupported-key:F13"),
    ] {
        let output = browser_press(key);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{key}: {diagnostic}");
        assert!(diagnostic.contains(reason), "{key}: {diagnostic}");
    }
}
