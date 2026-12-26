//! The keys of a web page that are more than typed text: what a keystroke is
//! in the DOM, the clipboard it may use and what the app does with a key the
//! page leaves alone.
use super::page_requests::{page_takes, say_too_much};
use super::{BrowserCanvasDemand, WorkspaceCanvas, page_key};
use crate::native_ui::worker::{GivenFiles, PagePicked, PagePressed, PageStroke, Request};
use cate_model::PanelId;
use cate_protocol::browser_host::{
    MAX_PAGE_CLIPBOARD_BYTES, MAX_PAGE_FILES_BYTES, PageEditCommand, PageFilesUse, PageKey,
    PageKeyModifiers, PageKeyPress, PageKeyUse,
};
use gpui_kit::{
    Action, App, ClipboardEntry, ClipboardItem, Context, Keystroke, Modifiers, PromptLevel, Window,
};
use std::sync::Arc;
use tokio::sync::oneshot;

const PASTE_TOO_LARGE: &str = "The copied text is too long to paste into a web page.";
const COPY_TOO_LARGE: &str = "The web page copied more text than the clipboard can take.";

/// Where a keystroke goes that no app shortcut has.
#[derive(Debug, PartialEq)]
pub(super) enum PageRoute {
    Typed(PageKey),
    Press(Box<PageKeyPress>),
    /// Option with a character key. macOS decides whether it types its
    /// character now or starts an accent.
    Option(Box<PageKeyPress>),
    /// macOS keeps its own keys.
    System,
}

/// `held` are the modifiers really down: GPUI takes Shift off a key that has
/// another character with it.
pub(super) fn route(stroke: &Keystroke, held: Modifiers, repeat: bool) -> PageRoute {
    if let Some(key) = page_key(stroke) {
        return PageRoute::Typed(key);
    }
    let modifiers = stroke.modifiers;
    if modifiers.function
        || (modifiers.platform && stroke.key == "`")
        || (modifiers.platform && modifiers.control && matches!(stroke.key.as_str(), "f" | "space"))
    {
        return PageRoute::System;
    }
    let shift = modifiers.shift || held.shift;
    let (key, code) = match named_key(&stroke.key) {
        Some(named) => named,
        None => {
            let mut characters = stroke.key.chars();
            let (Some(character), None) = (characters.next(), characters.next()) else {
                return PageRoute::System;
            };
            // A Mac browser names the plain letter while Command is down.
            let key = if modifiers.shift && !modifiers.platform {
                character.to_uppercase().collect()
            } else {
                character.to_string()
            };
            (key, code(character))
        }
    };
    let press = PageKeyPress {
        modifiers: PageKeyModifiers {
            shift,
            control: modifiers.control,
            option: modifiers.alt,
            command: modifiers.platform,
        },
        repeat,
        answer: false,
        key,
        code,
        clipboard: None,
    };
    if !press.valid() {
        return PageRoute::System;
    }
    let types_text = modifiers.alt
        && !modifiers.control
        && !modifiers.platform
        && press.key.chars().nth(1).is_none()
        && stroke.key_char.is_some();
    if types_text {
        PageRoute::Option(Box::new(press))
    } else {
        PageRoute::Press(Box::new(press))
    }
}

/// A named key's DOM `key` and `code`.
fn named_key(name: &str) -> Option<(String, String)> {
    let dom = match name {
        "space" => return Some((" ".into(), "Space".into())),
        "enter" => "Enter",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "tab" => "Tab",
        "escape" => "Escape",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        _ => {
            let number = name.strip_prefix('f')?;
            if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let key = format!("F{number}");
            return Some((key.clone(), key));
        }
    };
    Some((dom.into(), dom.into()))
}

/// The DOM `code` of a character on a US keyboard. GPUI does not report the
/// physical key, so on another layout this is where the character would be.
pub(in crate::native_ui) fn code(character: char) -> String {
    let character = character.to_ascii_lowercase();
    if character.is_ascii_lowercase() {
        return format!("Key{}", character.to_ascii_uppercase());
    }
    if character.is_ascii_digit() {
        return format!("Digit{character}");
    }
    const SHIFTED_DIGITS: &str = ")!@#$%^&*(";
    if let Some(digit) = SHIFTED_DIGITS.find(character) {
        return format!("Digit{digit}");
    }
    match character {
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

/// What an Edit menu item does in a page. Cut, Copy and Paste act without a
/// key, as Electron's menu roles do.
pub(super) fn edit_press(command: PageEditCommand) -> PageKeyPress {
    PageKeyPress {
        modifiers: PageKeyModifiers::default(),
        repeat: false,
        answer: false,
        key: command.name().into(),
        code: String::new(),
        clipboard: None,
    }
}

/// Select All in the Edit menu.
pub(super) fn select_all_press() -> PageKeyPress {
    PageKeyPress {
        modifiers: PageKeyModifiers {
            command: true,
            ..PageKeyModifiers::default()
        },
        key: "a".into(),
        code: "KeyA".into(),
        ..edit_press(PageEditCommand::Copy)
    }
}

/// Whether the app runs the key now. `None` means that the page never got it.
/// A page that did not answer in time may still use the key.
fn app_runs(used: Option<PageKeyUse>) -> bool {
    matches!(used, None | Some(PageKeyUse::Unused))
}

fn after_press(
    pressed: Option<PagePressed>,
    fallback: Option<Box<dyn Action>>,
    window: &mut Window,
    cx: &mut App,
) {
    let used = pressed.as_ref().map(|pressed| pressed.used);
    if let Some(text) = pressed.and_then(|pressed| pressed.copied) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
    if used == Some(PageKeyUse::CopyTooLarge) {
        say(COPY_TOO_LARGE, window, cx);
    }
    if app_runs(used)
        && let Some(action) = fallback
    {
        window.dispatch_action(action, cx);
    }
}

/// The files or the picture the person copied last.
fn copied_files(item: &ClipboardItem) -> Option<(PageFilesUse, GivenFiles)> {
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some((
            PageFilesUse::Paste,
            GivenFiles::Paths(paths.paths().to_vec()),
        )),
        ClipboardEntry::Image(image) => Some((
            PageFilesUse::PastePicture,
            GivenFiles::Picture(
                image.format.mime_type().rsplit('/').next()?.to_owned(),
                Arc::new(image.bytes.clone()),
            ),
        )),
        ClipboardEntry::String(_) => None,
    })
}

fn say(message: &str, window: &mut Window, cx: &mut App) {
    drop(window.prompt(PromptLevel::Warning, message, None, &["OK"], cx));
}

/// Delete in the Edit menu.
pub(super) fn delete_press() -> PageKeyPress {
    PageKeyPress {
        key: "Delete".into(),
        code: "Delete".into(),
        ..edit_press(PageEditCommand::Cut)
    }
}

impl WorkspaceCanvas {
    pub(super) fn send_page_stroke(
        &mut self,
        panel: &PanelId,
        demand: BrowserCanvasDemand,
        key: PageStroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(focus) = self.browser_keyboard_focus(panel, window, cx) {
            let _ = self.requests.try_send(Request::BrowserPageKey {
                folder: self.folder.clone(),
                demand,
                key,
                focus,
            });
        }
    }

    /// Presses a key in the page, with the person's clipboard text when they
    /// paste. `fallback` runs when the page leaves the key alone or never
    /// gets it.
    pub(super) fn press_page_key(
        &mut self,
        panel: &PanelId,
        demand: BrowserCanvasDemand,
        mut press: PageKeyPress,
        fallback: Option<Box<dyn Action>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if press.pastes() {
            let copied = cx.read_from_clipboard();
            if let Some((used, files)) = copied.as_ref().and_then(copied_files) {
                if !match &files {
                    GivenFiles::Paths(paths) => page_takes(paths),
                    GivenFiles::Picture(_, bytes) => bytes.len() <= MAX_PAGE_FILES_BYTES,
                } {
                    return say_too_much(window, cx);
                }
                let _ = self.requests.try_send(Request::BrowserPageAnswer {
                    folder: self.folder.clone(),
                    demand: demand.clone(),
                    id: 0,
                    picked: PagePicked::Given(used, (0, 0), files),
                });
            }
            let text = copied.and_then(|item| item.text());
            if text
                .as_ref()
                .is_some_and(|text| text.len() > MAX_PAGE_CLIPBOARD_BYTES)
            {
                say(PASTE_TOO_LARGE, window, cx);
                return;
            }
            press.clipboard = text;
        }
        press.answer = fallback.is_some();
        let (reply, answer) = oneshot::channel();
        let reply = (press.answer || press.copies()).then_some(reply);
        if reply.is_some() {
            cx.spawn_in(window, async move |_, cx| {
                // A request that is never sent drops its sender too.
                let pressed = answer.await.ok();
                let _ = cx.update(|window, cx| after_press(pressed, fallback, window, cx));
            })
            .detach();
        }
        let press = PageStroke::Press(Box::new(press), reply);
        self.send_page_stroke(panel, demand, press, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(chord: &'static str) -> PageKeyPress {
        let stroke = Keystroke::parse(chord).unwrap();
        match route(&stroke, stroke.modifiers, false) {
            PageRoute::Press(press) => *press,
            other => panic!("{chord} went to {other:?}"),
        }
    }

    fn held(press: &PageKeyPress) -> String {
        let held = press.modifiers;
        [
            (held.shift, "shift"),
            (held.control, "control"),
            (held.option, "option"),
            (held.command, "command"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect::<Vec<_>>()
        .join("+")
    }

    #[test]
    fn keys_with_modifiers_and_keys_without_text_reach_the_page_as_presses() {
        for (chord, modifiers, key, code) in [
            ("cmd-a", "command", "a", "KeyA"),
            ("cmd-c", "command", "c", "KeyC"),
            ("cmd-x", "command", "x", "KeyX"),
            ("cmd-v", "command", "v", "KeyV"),
            ("cmd-z", "command", "z", "KeyZ"),
            ("shift-cmd-z", "shift+command", "z", "KeyZ"),
            ("shift-cmd-f", "shift+command", "f", "KeyF"),
            ("cmd-s", "command", "s", "KeyS"),
            ("cmd-/", "command", "/", "Slash"),
            ("ctrl-a", "control", "a", "KeyA"),
            ("ctrl-shift-a", "shift+control", "A", "KeyA"),
            ("ctrl-space", "control", " ", "Space"),
            ("alt-cmd-t", "option+command", "t", "KeyT"),
            ("cmd-left", "command", "ArrowLeft", "ArrowLeft"),
            ("cmd-backspace", "command", "Backspace", "Backspace"),
            ("alt-right", "option", "ArrowRight", "ArrowRight"),
            ("alt-backspace", "option", "Backspace", "Backspace"),
            ("shift-left", "shift", "ArrowLeft", "ArrowLeft"),
            ("shift-tab", "shift", "Tab", "Tab"),
            ("shift-enter", "shift", "Enter", "Enter"),
            ("escape", "", "Escape", "Escape"),
            ("pageup", "", "PageUp", "PageUp"),
            ("pagedown", "", "PageDown", "PageDown"),
            ("f5", "", "F5", "F5"),
        ] {
            let press = pressed(chord);
            assert_eq!(
                (
                    held(&press).as_str(),
                    press.key.as_str(),
                    press.code.as_str()
                ),
                (modifiers, key, code),
                "{chord}"
            );
            assert!(press.clipboard.is_none() && !press.repeat);
        }
    }

    #[test]
    fn a_shifted_character_keeps_the_shift_that_gpui_takes_off() {
        let stroke = Keystroke::parse("cmd-+").unwrap();
        let held_down = Modifiers {
            shift: true,
            platform: true,
            ..Modifiers::default()
        };
        let PageRoute::Press(press) = route(&stroke, held_down, true) else {
            panic!("Command-Plus is a press");
        };
        assert_eq!(held(&press), "shift+command");
        assert_eq!((press.key.as_str(), press.code.as_str()), ("+", "Equal"));
        assert!(press.repeat);
    }

    #[test]
    fn typed_text_is_not_a_press_and_macos_keeps_its_own_keys() {
        let mut typed = Keystroke::parse("shift-a").unwrap();
        typed.key_char = Some("A".into());
        assert_eq!(
            route(&typed, typed.modifiers, false),
            PageRoute::Typed(PageKey::Text("A".into()))
        );
        assert_eq!(
            route(
                &Keystroke::parse("left").unwrap(),
                Modifiers::default(),
                false
            ),
            PageRoute::Typed(PageKey::Left)
        );
        for chord in ["cmd-`", "ctrl-cmd-f", "ctrl-cmd-space", "fn-e"] {
            let stroke = Keystroke::parse(chord).unwrap();
            assert_eq!(
                route(&stroke, stroke.modifiers, false),
                PageRoute::System,
                "{chord}"
            );
        }
        let mut accent = Keystroke::parse("alt-e").unwrap();
        accent.key_char = Some("´".into());
        assert!(matches!(
            route(&accent, accent.modifiers, false),
            PageRoute::Option(press) if press.code == "KeyE"
        ));
    }

    #[test]
    fn edit_menu_commands_carry_no_key_and_the_app_runs_only_what_a_page_left_alone() {
        for command in [
            PageEditCommand::Cut,
            PageEditCommand::Copy,
            PageEditCommand::Paste,
        ] {
            let press = edit_press(command);
            assert!(press.valid());
            assert_eq!(press.edit_command(), Some(command));
        }
        assert!(select_all_press().valid() && select_all_press().edit_command().is_none());
        assert!(app_runs(None) && app_runs(Some(PageKeyUse::Unused)));
        assert!(!app_runs(Some(PageKeyUse::Used)));
        assert!(!app_runs(Some(PageKeyUse::Unknown)));
    }
}
