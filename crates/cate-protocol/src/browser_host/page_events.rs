//! The mouse in a web page and what the page shows outside its picture.

use super::PageKeyModifiers;
use crate::browser_password_rpc::Secret;
use serde::{Deserialize, Serialize};

/// Web navigation, an event count byte (`1..=MAX_PAGE_MOUSE_EVENTS`) and that
/// many `PageMouse` records, which reach the page in order. Replies with one
/// frame status byte. Part of the page events level.
pub const MOUSE_PAGE: u8 = 38;
/// Web navigation. Ok is followed by a big-endian u32 length and a `PageState`
/// as JSON. Part of the page events level.
pub const PAGE_STATE: u8 = 39;
/// Web navigation, a big-endian u32 length and a `PageAnswer` as JSON. Replies
/// with one frame status byte; `Stale` when the page no longer waits for that
/// request. Part of the page events level.
pub const ANSWER_PAGE_REQUEST: u8 = 40;
/// The big-endian u64 number of a page that another one opened: the selected
/// empty slot takes it. Replies with one frame status byte; `Stale` when it is
/// gone. Part of the page events level.
pub const TAKE_OPENED_PAGE: u8 = 41;
/// The big-endian u64 navigation whose page stops loading. Replies with one
/// frame status byte. Part of the page events level.
pub const STOP_PAGE: u8 = 42;
/// A big-endian slot ID, zero for the implicit page, and a byte: 1 while the
/// person can see the page. A hidden page goes on but draws nothing. Replies
/// with one frame status byte. Part of the page events level.
pub const SHOW_PAGE: u8 = 43;
/// A big-endian u16 length and a `PageProxy` as JSON, for a host whose pages
/// use this device's network themselves. What is open ends. Replies with one
/// frame status byte. Part of the page events level.
pub const SET_PAGE_PROXY: u8 = 44;
/// A big-endian slot ID. Ok is followed by a big-endian u32 length and the title
/// of its loaded page as a JSON string, or `null`; no picture is needed. Part of
/// the page events level.
pub const PAGE_TITLE: u8 = 49;
/// Files the person drags over a page, drops there or pastes: the big-endian
/// u64 navigation, a `PageFilesUse` byte, big-endian u16 x and y, and the files
/// as in `ANSWER_PAGE_FILES`. While they are over the page they are empty.
/// Replies with one frame status byte. Part of the page events level.
pub const GIVE_PAGE_FILES: u8 = 48;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageFilesUse {
    Over = 0,
    Leave = 1,
    Drop = 2,
    /// For the next press that pastes.
    Paste = 3,
    /// One picture without a file, for the next press that pastes.
    PastePicture = 4,
}

impl PageFilesUse {
    #[must_use]
    pub const fn decode(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Over,
            1 => Self::Leave,
            2 => Self::Drop,
            3 => Self::Paste,
            4 => Self::PastePicture,
            _ => return None,
        })
    }
}

/// A big-endian u16 length and the UTF-8 path of an existing folder: pages save
/// their files there from now on, and nowhere before. Replies with one frame
/// status byte. Part of the page events level.
pub const SAVE_DOWNLOADS_IN: u8 = 45;
/// Ok is followed by a big-endian u32 length and the `PageDownload`s of all
/// pages as JSON, oldest first. Part of the page events level.
pub const PAGE_DOWNLOADS: u8 = 46;
/// The big-endian u64 number of a download that shall end. Replies with one
/// frame status byte; `Stale` when it is not on its way. Part of the page
/// events level.
pub const CANCEL_PAGE_DOWNLOAD: u8 = 47;

/// A navigation, a length and an address the page's browser is to download.
pub const DOWNLOAD_PAGE: u8 = 50;
/// A navigation, a big-endian u32 length and a `LoginCommand` as JSON. Ok is
/// followed by a big-endian u32 length and a `LoginReply` as JSON. Part of the
/// page events level.
pub const LOGIN_PAGE: u8 = 51;
pub const MAX_PAGE_LOGIN_BYTES: usize = 64 * 1024;

/// What the desktop does with a login field of a page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LoginCommand {
    /// Finds the sign-in field of the page, or the one at `at` in its
    /// viewport, for a fill that follows.
    Resolve { at: Option<(u16, u16)> },
    /// Fills `field` if its document still has `origin`.
    Fill {
        field: u64,
        origin: String,
        username: String,
        password: Secret,
    },
    /// Fills the empty new password fields of the main document.
    Signup {
        at: Option<(u16, u16)>,
        origin: String,
        password: Secret,
    },
    /// Input of an agent is about to be sent (`on`), or has been. A login the
    /// page sends off in between is the agent's. Turning it off is answered
    /// once the page has handled the input and told of what it sent off.
    AgentInput { on: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LoginReply {
    Field {
        field: u64,
        origin: String,
    },
    /// `password` is false on a step that asks for the username alone.
    Filled {
        password: bool,
        fields: u8,
    },
    /// One of the `browser-login-` or `browser-signup-` codes.
    Refused {
        code: String,
    },
    Done,
}

/// A login field the person or page put the keyboard in, where the page shows
/// it in CSS pixels of its viewport.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageLogin {
    pub field: u64,
    /// Another one each time the field asks again.
    pub asked: u64,
    /// Of the document that holds the field.
    pub origin: String,
    pub left: i32,
    pub bottom: i32,
    pub viewport_width: u16,
    pub viewport_height: u16,
}

/// A login a page sent off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageSubmitted {
    /// Grows with every one of a page.
    pub sequence: u64,
    pub origin: String,
    pub username: String,
    pub password: Secret,
    pub username_element: String,
    pub password_element: String,
    /// The page sent it off while it was given an agent's input.
    pub agent: bool,
}
pub const MAX_PAGE_PROXY_BYTES: usize = 16 * 1024;
/// How many pages of one page may wait for a slot.
pub const MAX_OPENED_PAGES: usize = 8;
pub const MAX_PAGE_ANSWER_BYTES: usize = 64 * 1024;
pub const MAX_PAGE_MOUSE_EVENTS: usize = 64;
pub const PAGE_MOUSE_BYTES: usize = 7;
pub const MAX_PAGE_STATE_BYTES: usize = 1024 * 1024;

/// How pages that use this device's network themselves reach the web.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum PageProxy {
    /// As the system says.
    #[default]
    System,
    Script {
        url: String,
    },
    /// Rules and exceptions in Chromium's form, without the login.
    Fixed {
        servers: String,
        bypass: String,
        login: Option<PageProxyLogin>,
    },
}

/// Only for the proxy at this address.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageProxyLogin {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub password: String,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMouseButton {
    Left = 0,
    Middle = 1,
    Right = 2,
    Back = 3,
    Forward = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageMouseAction {
    Move,
    Down(PageMouseButton),
    Up(PageMouseButton),
    /// The pointer left the page.
    Leave,
}

/// One mouse event in physical page pixels with the modifiers held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageMouse {
    pub action: PageMouseAction,
    pub modifiers: PageKeyModifiers,
    pub x: u16,
    pub y: u16,
}

impl PageMouse {
    pub fn encode(self) -> [u8; PAGE_MOUSE_BYTES] {
        let (action, button) = match self.action {
            PageMouseAction::Move => (0, 0),
            PageMouseAction::Down(button) => (1, button as u8),
            PageMouseAction::Up(button) => (2, button as u8),
            PageMouseAction::Leave => (3, 0),
        };
        let (x, y) = (self.x.to_be_bytes(), self.y.to_be_bytes());
        [
            action,
            button,
            self.modifiers.encode(),
            x[0],
            x[1],
            y[0],
            y[1],
        ]
    }

    pub fn decode(record: [u8; PAGE_MOUSE_BYTES]) -> Option<Self> {
        let button = match record[1] {
            0 => PageMouseButton::Left,
            1 => PageMouseButton::Middle,
            2 => PageMouseButton::Right,
            3 => PageMouseButton::Back,
            4 => PageMouseButton::Forward,
            _ => return None,
        };
        Some(Self {
            action: match record[0] {
                0 => PageMouseAction::Move,
                1 => PageMouseAction::Down(button),
                2 => PageMouseAction::Up(button),
                3 => PageMouseAction::Leave,
                _ => return None,
            },
            modifiers: PageKeyModifiers::decode(record[2])?,
            x: u16::from_be_bytes([record[3], record[4]]),
            y: u16::from_be_bytes([record[5], record[6]]),
        })
    }
}

/// What a page shows outside its picture.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageState {
    /// The CSS name of the pointer shape.
    pub cursor: String,
    pub request: Option<PageRequest>,
    pub load: PageLoad,
    /// Pages it opened that wait for a slot.
    pub opened: Vec<OpenedPage>,
    /// It closed itself.
    pub closed: bool,
    pub login: Option<PageLogin>,
    /// Told once.
    pub submitted: Option<PageSubmitted>,
}

/// A file a page gives to the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDownload {
    pub id: u64,
    /// The slot of the page it came from.
    pub slot: u64,
    pub url: String,
    pub filename: String,
    pub path: String,
    pub received: u64,
    /// Zero while the site does not say.
    pub total: u64,
    pub state: PageDownloadState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageDownloadState {
    Progressing,
    Completed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageLoad {
    Loading,
    #[default]
    Done,
    /// Stopped before the page arrived.
    Stopped,
    /// The reason, as a sentence for the person.
    Failed(String),
    Crashed,
}

/// A page that a link or `window.open` opened in a new window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenedPage {
    pub id: u64,
    pub url: String,
}

pub const MAX_PAGE_MESSAGE_CHARS: usize = 10_000;
pub const MAX_PAGE_CHOICES: usize = 1000;
pub const MAX_PAGE_CHOICE_CHARS: usize = 150;

/// What a page asks the person for. It waits until it gets a `PageAnswer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    /// Another one for each request of a page.
    pub id: u64,
    pub ask: PageAsk,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum PageAsk {
    Alert {
        message: String,
    },
    Confirm {
        message: String,
    },
    Prompt {
        message: String,
        text: String,
    },
    Files {
        multiple: bool,
    },
    Select {
        at: PageArea,
        choices: Vec<PageChoice>,
        multiple: bool,
    },
    Color {
        at: PageArea,
        /// `#rrggbb`.
        value: String,
    },
    /// The value of a date field, `yyyy-mm-dd` with `Thh:mm` for its time, or
    /// empty.
    Date {
        at: PageArea,
        value: String,
        time: bool,
    },
}

/// Part of the page in physical page pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// An option of a dropdown, or without an `id` the heading of a group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageChoice {
    pub id: Option<u32>,
    pub label: String,
    pub enabled: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageAnswer {
    pub id: u64,
    pub reply: PageReply,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageReply {
    /// Cancel, or closed without a choice.
    Dismiss,
    Accept,
    /// The text of a prompt, the `#rrggbb` of a color or the value of a date.
    Text(String),
    Choose(Vec<u32>),
}

/// Text from a page for a label or message: bounded, without control
/// characters except line breaks and tabs.
pub fn page_text(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_dropdown_of_a_page_fits_its_state() {
        let label = page_text(&"\u{0}\"\u{1F600}".repeat(400), MAX_PAGE_CHOICE_CHARS);
        assert_eq!(label.chars().count(), MAX_PAGE_CHOICE_CHARS);
        let choice = PageChoice {
            id: Some(u32::MAX),
            label,
            enabled: false,
            selected: false,
        };
        let at = PageArea {
            x: i32::MIN,
            y: i32::MIN,
            width: i32::MAX,
            height: i32::MAX,
        };
        let state = PageState {
            cursor: "vertical-text".into(),
            request: Some(PageRequest {
                id: u64::MAX,
                ask: PageAsk::Select {
                    at,
                    choices: vec![choice; MAX_PAGE_CHOICES],
                    multiple: false,
                },
            }),
            load: PageLoad::Failed("x".repeat(1024)),
            opened: vec![
                OpenedPage {
                    id: u64::MAX,
                    url: "x".repeat(8 * 1024),
                };
                MAX_OPENED_PAGES
            ],
            closed: false,
            login: None,
            submitted: None,
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.len() <= MAX_PAGE_STATE_BYTES);
        assert_eq!(serde_json::from_str::<PageState>(&json).unwrap(), state);
    }

    #[test]
    fn mouse_events_keep_their_button_modifiers_and_place() {
        for action in [
            PageMouseAction::Move,
            PageMouseAction::Down(PageMouseButton::Right),
            PageMouseAction::Up(PageMouseButton::Forward),
            PageMouseAction::Leave,
        ] {
            let event = PageMouse {
                action,
                modifiers: PageKeyModifiers {
                    shift: true,
                    command: true,
                    ..PageKeyModifiers::default()
                },
                x: 700,
                y: 3,
            };
            assert_eq!(PageMouse::decode(event.encode()), Some(event));
        }
        assert_eq!(PageMouse::decode([4, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(PageMouse::decode([1, 5, 0, 0, 0, 0, 0]), None);
        assert_eq!(PageMouse::decode([1, 0, 16, 0, 0, 0, 0]), None);
    }
}
