//! `cate browser press`: the key as the browser host takes it, and the
//! clipboard an agent's shortcuts use instead of the person's.
use crate::native_ui::canvas::key_code;
use cate_desktop::{DesktopBrowserPageSource, FrameDemand, PageLaunch, PageScrollOutcome};
use cate_protocol::{
    browser_data_rpc::PagePress,
    browser_host::{PageKeyModifiers, PageKeyPress},
};
use std::{
    io,
    sync::{Arc, Mutex},
};

/// What the last copy or cut of an agent took. It never reaches the system
/// clipboard, and a paste of an agent never reads that one.
#[derive(Clone, Default)]
pub(super) struct AgentClipboard(Arc<Mutex<Option<String>>>);

impl AgentClipboard {
    fn text(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn store(&self, text: String) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(text);
    }
}

pub(super) async fn press(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    press: PagePress,
    clipboard: &AgentClipboard,
) -> io::Result<PageScrollOutcome> {
    if let Some(pages) = page_scroll(&press) {
        let script = format!("scrollBy(0, {pages} * innerHeight); true");
        return Ok(match source.evaluate(launch, frame, script).await? {
            Ok(_) => PageScrollOutcome::Applied,
            Err(outcome) => outcome,
        });
    }
    let mut press = host_press(&press);
    if press.pastes() {
        press.clipboard = clipboard.text();
    }
    let sent = source.press(launch, frame, press);
    Ok(
        match super::semantic::delivering(source, launch, frame, sent).await? {
            Ok((_, copied)) => {
                if let Some(text) = copied {
                    clipboard.store(text);
                }
                PageScrollOutcome::Applied
            }
            Err(outcome) => outcome,
        },
    )
}

/// Page Up and Page Down alone scroll the page by a screen.
fn page_scroll(press: &PagePress) -> Option<i8> {
    if press.shift || press.control || press.alt || press.meta {
        return None;
    }
    match press.key.as_str() {
        "PageUp" => Some(-1),
        "PageDown" => Some(1),
        _ => None,
    }
}

/// The host waits until the page has handled the press.
fn host_press(press: &PagePress) -> PageKeyPress {
    let mut characters = press.key.chars();
    let (key, code) = match (characters.next(), characters.next()) {
        (Some(character), None) => {
            // A Mac browser names the plain letter while Command is down.
            let typed = if press.shift && !press.meta {
                shifted(character)
            } else {
                character
            };
            (typed.to_string(), key_code(character))
        }
        _ if press.key == "Space" => (" ".into(), "Space".into()),
        _ => (press.key.clone(), press.key.clone()),
    };
    PageKeyPress {
        modifiers: PageKeyModifiers {
            shift: press.shift,
            control: press.control,
            option: press.alt,
            command: press.meta,
        },
        repeat: false,
        answer: true,
        key,
        code,
        clipboard: None,
    }
}

/// What Shift types on a US keyboard.
fn shifted(character: char) -> char {
    const PLAIN: &str = "1234567890-=[]\\;',./`";
    const SHIFTED: &str = "!@#$%^&*()_+{}|:\"<>?~";
    PLAIN
        .find(character)
        .and_then(|at| SHIFTED[at..].chars().next())
        .unwrap_or_else(|| character.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(spec: &str) -> PageKeyPress {
        let press = host_press(&spec.parse().unwrap());
        assert!(press.valid() && press.answer && press.clipboard.is_none());
        press
    }

    #[test]
    fn keys_reach_the_page_with_the_character_they_type() {
        for (spec, key, code) in [
            ("Enter", "Enter", "Enter"),
            ("Space", " ", "Space"),
            ("a", "a", "KeyA"),
            ("Shift+a", "A", "KeyA"),
            ("Shift+1", "!", "Digit1"),
            ("Shift+/", "?", "Slash"),
            ("Meta+Shift+z", "z", "KeyZ"),
            ("Shift+ArrowDown", "ArrowDown", "ArrowDown"),
        ] {
            let press = pressed(spec);
            assert_eq!((press.key.as_str(), press.code.as_str()), (key, code));
            assert_eq!(press.modifiers.shift, spec.contains("Shift"));
        }
    }

    #[test]
    fn only_the_page_keys_alone_scroll_by_a_screen() {
        let pages = |spec: &str| page_scroll(&spec.parse().unwrap());
        assert_eq!(pages("PageDown"), Some(1));
        assert_eq!(pages("PageUp"), Some(-1));
        assert_eq!(pages("Shift+PageUp"), None);
        assert_eq!(pages("Enter"), None);
    }

    #[test]
    fn an_agents_copy_is_what_its_next_paste_inserts() {
        assert!(pressed("Meta+c").copies() && pressed("Meta+x").copies());
        assert!(pressed("Meta+v").pastes());
        let (page, other_page) = {
            let clipboard = AgentClipboard::default();
            (clipboard.clone(), clipboard)
        };
        assert_eq!(page.text(), None);
        page.store("copied".into());
        assert_eq!(other_page.text().as_deref(), Some("copied"));
    }
}
