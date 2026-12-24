//! How keys are written, the same in menus, hover labels and dialogs
//! (Electron `shortcutParts` and `Keys`). The key of an action is read from
//! the keymap whenever it is drawn, so it follows Settings › Shortcuts.

use super::{ActiveCateTheme, ui_px};
use gpui_kit::{Action, App, AsKeystroke, Div, Keystroke, SharedString, div, prelude::*};

/// The keys shown beside a label.
#[derive(Debug)]
pub(super) enum Keys {
    /// Of this action, as it is bound now.
    Of(Box<dyn Action>),
    /// A key the view itself handles.
    Fixed(&'static str),
}

impl Clone for Keys {
    fn clone(&self) -> Self {
        match self {
            Self::Of(action) => Self::Of(action.boxed_clone()),
            Self::Fixed(chord) => Self::Fixed(chord),
        }
    }
}

impl Keys {
    /// One entry per key cap; none while the action has no key.
    pub fn parts(&self, cx: &App) -> Vec<String> {
        let mac = cfg!(target_os = "macos");
        match self {
            // Wherever the keyboard is: the key is the action's, not the focus's.
            Self::Of(action) => cx
                .key_bindings()
                .borrow()
                .bindings_for_action(action.as_ref())
                .next_back()
                .into_iter()
                .flat_map(|binding| binding.keystrokes())
                .flat_map(|key| parts(key.as_keystroke(), mac))
                .collect(),
            Self::Fixed(chord) => Keystroke::parse(chord)
                .map(|key| parts(&key, mac))
                .unwrap_or_default(),
        }
    }

    /// The same in one word.
    pub fn label(&self, cx: &App) -> Option<String> {
        let parts = self.parts(cx);
        let between = if cfg!(target_os = "macos") { "" } else { "+" };
        (!parts.is_empty()).then(|| parts.join(between))
    }
}

fn parts(key: &Keystroke, mac: bool) -> Vec<String> {
    let held = &key.modifiers;
    let modifiers: &[(bool, &str)] = if mac {
        &[
            (held.control, "⌃"),
            (held.alt, "⌥"),
            (held.shift, "⇧"),
            (held.platform, "⌘"),
        ]
    } else {
        // Command and Control are one key on these keyboards.
        &[
            (held.platform || held.control, "Ctrl"),
            (held.alt, "Alt"),
            (held.shift, "Shift"),
        ]
    };
    let name = match (key.key.as_str(), mac) {
        ("escape", _) => "Esc",
        ("enter", true) => "↩",
        ("backspace", true) => "⌫",
        ("left", true) => "←",
        ("right", true) => "→",
        ("up", true) => "↑",
        ("down", true) => "↓",
        (name, _) => name,
    };
    // `TAB` and `SPACE` on a Mac, `Tab` and `Space` elsewhere.
    let name = if mac && name != "Esc" {
        name.to_uppercase()
    } else {
        let (first, rest) = name.split_at(name.chars().next().map_or(0, char::len_utf8));
        first.to_uppercase() + rest
    };
    let held = modifiers.iter().filter(|(held, _)| *held);
    held.map(|(_, name)| (*name).to_owned())
        .chain([name])
        .collect()
}

/// The key `action` is bound to now, in one word.
pub(in crate::native_ui) fn keys_of(action: Box<dyn Action>, cx: &App) -> Option<String> {
    Keys::Of(action).label(cx)
}

/// A key cap (Electron `Kbd`): a quiet tinted chip.
pub(in crate::native_ui) fn kbd(key: impl Into<SharedString>, cx: &App) -> Div {
    let theme = &cx.cate().app;
    div()
        .flex_none()
        .h(ui_px(18.0))
        .min_w(ui_px(18.0))
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded(ui_px(4.0))
        .bg(theme.text_primary.opacity(0.09))
        .text_size(ui_px(10.5))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(theme.text_primary)
        .child(key.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_written_as_on_the_keyboard_of_the_person() {
        let written = |chord: &'static str, mac| parts(&Keystroke::parse(chord).unwrap(), mac);
        for (chord, on_mac, elsewhere) in [
            ("cmd-t", &["⌘", "T"][..], &["Ctrl", "T"][..]),
            ("cmd-shift-r", &["⇧", "⌘", "R"], &["Ctrl", "Shift", "R"]),
            (
                "ctrl-alt-shift-cmd-left",
                &["⌃", "⌥", "⇧", "⌘", "←"],
                &["Ctrl", "Alt", "Shift", "Left"],
            ),
            ("escape", &["Esc"], &["Esc"]),
            ("alt-cmd-enter", &["⌥", "⌘", "↩"], &["Ctrl", "Alt", "Enter"]),
            ("tab", &["TAB"], &["Tab"]),
        ] {
            assert_eq!(written(chord, true), on_mac);
            assert_eq!(written(chord, false), elsewhere);
        }
    }
}
