//! Bootstrap and status records for the browser host's private control pipes.

mod key_press;
mod page_events;
mod pdf_interaction;
pub use key_press::{
    InvalidPageKeyPress, MAX_PAGE_CLIPBOARD_BYTES, PAGE_KEY_PRESS_HEADER_BYTES, PageEditCommand,
    PageKeyModifiers, PageKeyPress, PageKeyPressHeader, PageKeyUse, decode_copied_len,
    encode_copied_len,
};
pub use page_events::{
    ANSWER_PAGE_REQUEST, CANCEL_PAGE_DOWNLOAD, DOWNLOAD_PAGE, GIVE_PAGE_FILES, LOGIN_PAGE,
    LoginCommand, LoginReply, MAX_OPENED_PAGES, MAX_PAGE_ANSWER_BYTES, MAX_PAGE_CHOICE_CHARS,
    MAX_PAGE_CHOICES, MAX_PAGE_LOGIN_BYTES, MAX_PAGE_MESSAGE_CHARS, MAX_PAGE_MOUSE_EVENTS,
    MAX_PAGE_PROXY_BYTES, MAX_PAGE_STATE_BYTES, MOUSE_PAGE, OpenedPage, PAGE_DOWNLOADS,
    PAGE_MOUSE_BYTES, PAGE_STATE, PAGE_TITLE, PageAnswer, PageArea, PageAsk, PageChoice,
    PageDownload, PageDownloadState, PageFilesUse, PageLoad, PageLogin, PageMouse, PageMouseAction,
    PageMouseButton, PageProxy, PageProxyLogin, PageReply, PageRequest, PageState, PageSubmitted,
    SAVE_DOWNLOADS_IN, SET_PAGE_PROXY, SHOW_PAGE, STOP_PAGE, TAKE_OPENED_PAGE, page_text,
};
pub use pdf_interaction::{
    MAX_PDF_INTERACTION_PAYLOAD_BYTES, PdfInteractionRequest, PdfInteractionTarget,
};

const OPEN: &[u8; 8] = b"CATEB\0\x05H";
/// Version of the private Browser control stream, independent of workspace RPC.
pub const BOOTSTRAP_VERSION: u8 = OPEN[6];
pub const NONCE_BYTES: usize = 32;
pub const RECORD_BYTES: usize = OPEN.len() + NONCE_BYTES;
pub const QUERY_RENDERER: u8 = 1;
pub const OPEN_PDF: u8 = 2;
pub const READ_PDF_RESOURCE: u8 = 3;
pub const CLOSE_PDF: u8 = 4;
pub const OPEN_DIAGRAM: u8 = 5;
pub const READ_DIAGRAM_RESOURCE: u8 = 6;
pub const CLOSE_DIAGRAM: u8 = 7;
pub const PROBE_SURFACE: u8 = 8;
pub const PULL_PROBE_FRAME: u8 = 9;
pub const RELEASE_PROBE_FRAME: u8 = 10;
pub const PULL_PAGE_FRAME: u8 = 11;
pub const PULL_CHANGED_PAGE_FRAME: u8 = 12;
pub const SCROLL_PAGE: u8 = 13;
pub const CLICK_PAGE: u8 = 14;
pub const ADOPT_PAGE_FRAME: u8 = 15;
pub const KEY_PAGE: u8 = 16;
/// Uses PageFrameRequest followed by the exact PDF capture token.
pub const PULL_PDF_FRAME: u8 = 17;
pub const PULL_CHANGED_PDF_FRAME: u8 = 18;
/// Takes no payload. An Ok status is followed by an allocated, nonzero
/// big-endian slot ID. All other statuses have no payload.
pub const OPEN_PAGE_SLOT: u8 = 19;
/// Takes a big-endian slot ID and replies with one frame status byte.
/// Zero selects the implicit page used for PDF rendering.
pub const SELECT_PAGE_SLOT: u8 = 20;
/// Takes a nonzero big-endian slot ID and replies with one frame status byte.
/// Zero is stale because the implicit page cannot be retired this way.
pub const RETIRE_PAGE_SLOT: u8 = 21;
/// Takes the selected web page's admitted navigation as a big-endian u64.
/// Replies with one frame status byte and leaves its navigation unchanged.
pub const RELOAD_PAGE: u8 = 22;
/// PDF capture and navigation followed by the two endpoints in viewport pixels.
pub const SELECT_PDF_TEXT: u8 = 23;
/// PDF capture and navigation. Ok is followed by a u32 length and UTF-8 text.
pub const COPY_PDF_TEXT: u8 = 24;
/// PDF capture and navigation followed by one point. Navigation carries a URL.
pub const CLICK_PDF_LINK: u8 = 25;
/// Web navigation and last observed favicon revision.
pub const GET_PAGE_FAVICON: u8 = 26;
/// Web navigation. Ok is followed by the one-byte history availability mask.
pub const GET_PAGE_HISTORY: u8 = 27;
/// Web navigation followed by a one-byte traversal direction.
pub const TRAVERSE_PAGE_HISTORY: u8 = 28;
/// Web navigation followed by a big-endian u16: device pixels per CSS pixel in
/// thousandths (`MIN_PAGE_SCALE_MILLIS..=MAX_PAGE_SCALE_MILLIS`). Replies with
/// one frame status byte. The slot keeps the scale across navigations and
/// reloads. Navigation 0 sets it for the slot's next frame, also before the
/// slot has a page.
pub const SET_PAGE_ZOOM: u8 = 29;
/// Like `RELOAD_PAGE`, after clearing the host's in-memory HTTP cache.
pub const FORCE_RELOAD_PAGE: u8 = 30;
/// Web navigation, a big-endian u32 length and a UTF-8 script. Ok is followed
/// by a big-endian u32 length and the UTF-8 JSON encoding of the result, in
/// which DOM references are null. A script error or an oversized result
/// replies `Unavailable` and a script still running after four seconds
/// replies `Busy`, both without payload.
pub const EVALUATE_PAGE_SCRIPT: u8 = 31;
/// Web navigation. Ok is followed by big-endian u16 width and height and
/// `width * height * 4` bytes of unpremultiplied RGBA, the viewport as the
/// page last painted it. Part of the page controls level.
pub const CAPTURE_PAGE: u8 = 32;
/// A `PageClickRequest` record followed by one `PagePointer` byte: move the
/// primary pointer there, or press or release it. Replies with one frame
/// status byte. Part of the page controls level.
pub const POINTER_PAGE: u8 = 33;
/// Web navigation and a flags byte (`PAGE_CONTROL_*`). Ok is followed by a
/// big-endian u32 length and UTF-8 JSON: `{"control": null | {"kind":
/// "alert"|"confirm"|"prompt", "message", "default"} | {"kind": "files",
/// "multiple", "accept": [..]}, "console": [{"at", "level", "text",
/// "source"}, ..], "network": null | [{"at", "method", "url", "type",
/// "status", "error", "durationMs"}, ..]}`, the newest
/// `MAX_PAGE_CONSOLE_MESSAGES` of each that the page kept since it started.
/// The clear flags forget them after the reply. Part of the page controls
/// level.
/// The reply also has `keep`, true while the page loads, downloads, sounds or
/// belongs to a popup.
pub const PAGE_CONTROL: u8 = 34;
/// Web navigation, an accept byte (1 OK, 0 Cancel), a big-endian u32 length
/// and the UTF-8 prompt answer (length `u32::MAX` keeps the default).
/// Replies with one frame status byte; `Stale` when no dialog is pending.
pub const ANSWER_PAGE_DIALOG: u8 = 35;
/// Web navigation and a file count byte (0 dismisses the chooser). Each file
/// is a big-endian u16 name length, the UTF-8 name, a big-endian u32 length
/// and the bytes. The host stores them in its own private folder and gives
/// their paths to the pending file chooser. Replies with one frame status
/// byte; `Stale` when no chooser is pending.
pub const ANSWER_PAGE_FILES: u8 = 36;
/// A `PageKeyPressHeader` and its payload. Ok is followed by one `PageKeyUse`
/// byte and the text the page put on the clipboard while it handled the
/// press: a big-endian u32 length (`u32::MAX` for none) and UTF-8 bytes.
/// Every bootstrap version 5 host with page keyboard input takes it.
pub const PRESS_PAGE_KEY: u8 = 37;
/// Web navigation, a big-endian u32 frame number from `PAGE_FRAMES`, then as
/// `EVALUATE_PAGE_SCRIPT`, run in that frame's document. Part of the page
/// controls level.
pub const EVALUATE_FRAME_SCRIPT: u8 = 52;
/// Web navigation, a big-endian u32 length and a JavaScript function, which
/// is called on the element of every child frame, in the document holding it,
/// with that document's frame number (0 for the main frame). Ok is followed
/// by a big-endian u32 length and `[{"frame", "parent", "owner": <what the
/// function returned>}, ..]`, parents before their frames. Part of the page
/// controls level.
pub const PAGE_FRAMES: u8 = 53;
/// Console messages, and requests, a page keeps for `PAGE_CONTROL`.
pub const MAX_PAGE_CONSOLE_MESSAGES: usize = 500;
/// The longest text of one of them.
pub const MAX_PAGE_LOG_TEXT_CHARS: usize = 2000;
pub const PAGE_CONTROL_CLEAR_CONSOLE: u8 = 1;
/// Ask for the requests too.
pub const PAGE_CONTROL_NETWORK: u8 = 2;
pub const PAGE_CONTROL_CLEAR_NETWORK: u8 = 4;
/// Files and total bytes one `ANSWER_PAGE_FILES` may carry.
pub const MAX_PAGE_FILES: usize = 16;
pub const MAX_PAGE_FILES_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PAGE_FILE_NAME_BYTES: usize = 255;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagePointer {
    Move = 0,
    Down = 1,
    Up = 2,
}

impl PagePointer {
    pub fn decode(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Move),
            1 => Some(Self::Down),
            2 => Some(Self::Up),
            _ => None,
        }
    }
}

/// The largest viewport side `CAPTURE_PAGE` returns.
pub const MAX_PAGE_CAPTURE_SIDE: u16 = 4096;
pub const MIN_PAGE_ZOOM_MILLIS: u16 = 250;
pub const MAX_PAGE_ZOOM_MILLIS: u16 = 5000;
/// Device pixels per CSS pixel in thousandths: the zoom, the display's scale
/// and the size the page is drawn at together.
pub const MIN_PAGE_SCALE_MILLIS: u16 = 100;
pub const MAX_PAGE_SCALE_MILLIS: u16 = 10_000;
pub const MAX_PAGE_SCRIPT_BYTES: usize = 64 * 1024;
/// The host waits for the promise of a script that starts with this, within
/// its own time limit. Any other script's value is taken as it is.
pub const AWAITED_SCRIPT: &str = "new Promise";
pub const MAX_PAGE_SCRIPT_RESULT_BYTES: usize = 1024 * 1024;
pub const MAX_PDF_COPY_BYTES: usize = 64 * 1024;
pub const PAGE_FAVICON_SIDE: u32 = 32;
pub const PAGE_FAVICON_BYTES: usize = PAGE_FAVICON_SIDE as usize * PAGE_FAVICON_SIDE as usize * 4;
/// In the number of the slot that the host names on its events: not only the
/// picture is new, but what `PAGE_STATE` and the other questions tell.
pub const PAGE_STATE_NEWS: u64 = 1 << 63;
/// Named instead of a slot: `PAGE_DOWNLOADS` has something new.
pub const PAGE_DOWNLOADS_NEWS: u64 = u64::MAX;
pub const PAGE_SLOT_BYTES: usize = 8;
/// The pages one host keeps, also those of tabs behind others. As many tabs as
/// four full Browser panels have.
pub const MAX_RETAINED_PAGE_SLOTS: usize = 128;
pub const PAGE_SCROLL_BYTES: usize = 20;
pub const PAGE_CLICK_BYTES: usize = 12;
pub const PAGE_KEY_HEADER_BYTES: usize = 11;
pub const MAX_PAGE_KEY_TEXT_BYTES: usize = 64;
pub const MAX_PAGE_SCROLL_DELTA: i32 = 16_384;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageHistoryDirection {
    Back = 1,
    Forward = 2,
}

impl PageHistoryDirection {
    pub fn decode(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Back),
            2 => Some(Self::Forward),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageHistoryState {
    pub back: bool,
    pub forward: bool,
}

impl PageHistoryState {
    pub fn encode(self) -> u8 {
        u8::from(self.back) | (u8::from(self.forward) << 1)
    }

    pub fn decode(value: u8) -> Option<Self> {
        (value <= 3).then_some(Self {
            back: value & 1 != 0,
            forward: value & 2 != 0,
        })
    }
}

/// An empty observation clears the tab title.
pub fn valid_page_title(title: &str) -> bool {
    title.is_empty() || cate_model::valid_browser_title(title)
}

/// A complete key press directed to the current page's focused element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageKey {
    Text(String),
    Enter,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

impl PageKey {
    pub fn encode(&self, navigation: u64) -> Option<([u8; PAGE_KEY_HEADER_BYTES], &[u8])> {
        let (kind, bytes) = match self {
            Self::Text(text) if valid_page_key_text(text) => (1, text.as_bytes()),
            Self::Text(_) => return None,
            Self::Enter => (2, &[][..]),
            Self::Backspace => (3, &[][..]),
            Self::Delete => (4, &[][..]),
            Self::Tab => (5, &[][..]),
            Self::Left => (6, &[][..]),
            Self::Right => (7, &[][..]),
            Self::Up => (8, &[][..]),
            Self::Down => (9, &[][..]),
            Self::Home => (10, &[][..]),
            Self::End => (11, &[][..]),
        };
        if navigation == 0 {
            return None;
        }
        let mut header = [0; PAGE_KEY_HEADER_BYTES];
        header[..8].copy_from_slice(&navigation.to_be_bytes());
        header[8] = kind;
        header[9..].copy_from_slice(&u16::try_from(bytes.len()).ok()?.to_be_bytes());
        Some((header, bytes))
    }
}

pub fn valid_page_key_text(text: &str) -> bool {
    (1..=MAX_PAGE_KEY_TEXT_BYTES).contains(&text.len()) && !text.chars().any(char::is_control)
}

/// Navigation, key kind, and UTF-8 payload length in big endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageKeyHeader {
    pub navigation: u64,
    pub kind: u8,
    pub len: u16,
}

impl PageKeyHeader {
    pub fn decode(header: [u8; PAGE_KEY_HEADER_BYTES]) -> Option<Self> {
        let request = Self {
            navigation: u64::from_be_bytes(header[..8].try_into().ok()?),
            kind: header[8],
            len: u16::from_be_bytes(header[9..].try_into().ok()?),
        };
        (request.navigation != 0 && request.valid_length()).then_some(request)
    }

    pub fn decode_key(self, bytes: &[u8]) -> Option<PageKey> {
        if self.navigation == 0 || bytes.len() != usize::from(self.len) || !self.valid_length() {
            return None;
        }
        Some(match self.kind {
            1 => PageKey::Text(
                std::str::from_utf8(bytes)
                    .ok()
                    .filter(|text| valid_page_key_text(text))?
                    .to_owned(),
            ),
            2 => PageKey::Enter,
            3 => PageKey::Backspace,
            4 => PageKey::Delete,
            5 => PageKey::Tab,
            6 => PageKey::Left,
            7 => PageKey::Right,
            8 => PageKey::Up,
            9 => PageKey::Down,
            10 => PageKey::Home,
            11 => PageKey::End,
            _ => return None,
        })
    }

    fn valid_length(self) -> bool {
        match self.kind {
            1 => (1..=MAX_PAGE_KEY_TEXT_BYTES).contains(&usize::from(self.len)),
            2..=11 => self.len == 0,
            _ => false,
        }
    }
}

/// A complete primary click in physical page pixels. Replies have no payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageClickRequest {
    pub navigation: u64,
    pub x: u16,
    pub y: u16,
}

impl PageClickRequest {
    pub fn encode(self) -> Option<[u8; PAGE_CLICK_BYTES]> {
        if self.navigation == 0 {
            return None;
        }
        let mut record = [0; PAGE_CLICK_BYTES];
        record[..8].copy_from_slice(&self.navigation.to_be_bytes());
        record[8..10].copy_from_slice(&self.x.to_be_bytes());
        record[10..].copy_from_slice(&self.y.to_be_bytes());
        Some(record)
    }

    pub fn decode(record: [u8; PAGE_CLICK_BYTES]) -> Option<Self> {
        let request = Self {
            navigation: u64::from_be_bytes(record[..8].try_into().ok()?),
            x: u16::from_be_bytes(record[8..10].try_into().ok()?),
            y: u16::from_be_bytes(record[10..].try_into().ok()?),
        };
        (request.navigation != 0).then_some(request)
    }
}

/// One wheel event in physical page pixels. Positive deltas increase the
/// document offset. Integers use big endian and replies have no payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageScrollRequest {
    pub navigation: u64,
    pub x: u16,
    pub y: u16,
    pub delta_x: i32,
    pub delta_y: i32,
}

impl PageScrollRequest {
    pub fn encode(self) -> Option<[u8; PAGE_SCROLL_BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut record = [0; PAGE_SCROLL_BYTES];
        record[..8].copy_from_slice(&self.navigation.to_be_bytes());
        record[8..10].copy_from_slice(&self.x.to_be_bytes());
        record[10..12].copy_from_slice(&self.y.to_be_bytes());
        record[12..16].copy_from_slice(&self.delta_x.to_be_bytes());
        record[16..].copy_from_slice(&self.delta_y.to_be_bytes());
        Some(record)
    }

    pub fn decode(record: [u8; PAGE_SCROLL_BYTES]) -> Option<Self> {
        let request = Self {
            navigation: u64::from_be_bytes(record[..8].try_into().ok()?),
            x: u16::from_be_bytes(record[8..10].try_into().ok()?),
            y: u16::from_be_bytes(record[10..12].try_into().ok()?),
            delta_x: i32::from_be_bytes(record[12..16].try_into().ok()?),
            delta_y: i32::from_be_bytes(record[16..].try_into().ok()?),
        };
        request.valid().then_some(request)
    }

    fn valid(self) -> bool {
        let limit = -MAX_PAGE_SCROLL_DELTA..=MAX_PAGE_SCROLL_DELTA;
        self.navigation != 0
            && (self.delta_x != 0 || self.delta_y != 0)
            && limit.contains(&self.delta_x)
            && limit.contains(&self.delta_y)
    }
}

/// The macOS page-surface mode takes a navigation generation (u64), width
/// and height (u16), URL length (u16), then the HTTP(S) URL bytes. All
/// integers are big endian. It uses the same sequenced success and release
/// records as the transport probe. The changed-only opcode may return a
/// single Unchanged byte without issuing a frame sequence or Mach grant.
/// A retired generation, or a new URL for the active generation, returns
/// Stale with no frame sequence or grant.
/// Navigation carries a big-endian u16 URL length and the committed URL
/// bytes, with no sequence or grant. Adoption uses the same request header
/// and requires that exact URL and the next generation.
pub const PAGE_FRAME_HEADER_BYTES: usize = 14;
pub const MAX_PAGE_URL_BYTES: usize = cate_model::MAX_BROWSER_URL_BYTES;

pub fn valid_page_navigation_url(url: &str) -> bool {
    url.len() <= MAX_PAGE_URL_BYTES
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
        && url.split_once("://").is_some_and(|(scheme, rest)| {
            matches!(scheme, "http" | "https")
                && rest
                    .split(['/', '?', '#'])
                    .next()
                    .is_some_and(|authority| !authority.is_empty() && !authority.contains('@'))
        })
}

/// The icons a page may name for its tab, and be redirected to: any https
/// address, or http of the page's own origin, for a local server. Both are
/// addresses as a browser writes them.
pub fn page_icon_allowed(page: &str, icon: &str) -> bool {
    fn authority(url: &str) -> Option<&str> {
        url.strip_prefix("http://")?.split(['/', '?', '#']).next()
    }
    valid_page_navigation_url(icon)
        && (icon.starts_with("https://")
            || authority(page).is_some_and(|page| authority(icon) == Some(page)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageFrameRequest {
    pub navigation: u64,
    pub width: u16,
    pub height: u16,
    pub url_bytes: u16,
}

impl PageFrameRequest {
    pub fn encode(self) -> Option<[u8; PAGE_FRAME_HEADER_BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut header = [0; PAGE_FRAME_HEADER_BYTES];
        header[..8].copy_from_slice(&self.navigation.to_be_bytes());
        header[8..10].copy_from_slice(&self.width.to_be_bytes());
        header[10..12].copy_from_slice(&self.height.to_be_bytes());
        header[12..].copy_from_slice(&self.url_bytes.to_be_bytes());
        Some(header)
    }

    pub fn decode(header: [u8; PAGE_FRAME_HEADER_BYTES]) -> Option<Self> {
        let request = Self {
            navigation: u64::from_be_bytes(header[..8].try_into().ok()?),
            width: u16::from_be_bytes(header[8..10].try_into().ok()?),
            height: u16::from_be_bytes(header[10..12].try_into().ok()?),
            url_bytes: u16::from_be_bytes(header[12..].try_into().ok()?),
        };
        request.valid().then_some(request)
    }

    fn valid(self) -> bool {
        self.navigation != 0
            && (1..=cate_model::MAX_BROWSER_VIEWPORT_SIDE).contains(&self.width)
            && (1..=cate_model::MAX_BROWSER_VIEWPORT_SIDE).contains(&self.height)
            && (1..=MAX_PAGE_URL_BYTES).contains(&usize::from(self.url_bytes))
    }
}

/// Private control for the isolated GPU transport. Pull returns a
/// status byte and, on success, a nonzero big-endian u64 frame sequence.
/// Release takes that sequence and returns one status byte.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeFrameStatus {
    Ok = 0,
    Unavailable = 1,
    Busy = 2,
    Stale = 3,
    Unchanged = 4,
    Navigation = 5,
    /// Same sequence record as Ok, with a successful main-document outcome.
    DocumentLoaded = 6,
    /// A successful main document with sequence, u16 byte count, and UTF-8 title.
    DocumentTitle = 7,
}

impl ProbeFrameStatus {
    pub fn decode(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Ok),
            1 => Some(Self::Unavailable),
            2 => Some(Self::Busy),
            3 => Some(Self::Stale),
            4 => Some(Self::Unchanged),
            5 => Some(Self::Navigation),
            6 => Some(Self::DocumentLoaded),
            7 => Some(Self::DocumentTitle),
            _ => None,
        }
    }
}
pub const DIAGRAM_ORIGIN_BYTES: usize = "cate-diagram://".len() + 32;
pub const MAX_DIAGRAM_SOURCE_BYTES: u32 = 32 * 1024;
pub const MAX_DIAGRAM_URL_BYTES: usize = 1024;
pub const MAX_DIAGRAM_CHUNK_BYTES: u32 = 1024 * 1024;

/// Diagram controls use big-endian integers. Open takes the kind, a u32
/// length, and UTF-8 source. Success returns a status and fixed-width origin.
/// Read takes the initiating origin, a u16 URL length, the URL, a u64 offset,
/// and a u32 maximum chunk length. Success adds MIME, total length (u64),
/// chunk length (u32), and bytes. Close takes the origin being released and
/// returns a single status byte.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramKind {
    Mermaid = 1,
    MathJax = 2,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramStatus {
    Ok = 0,
    Unavailable = 1,
    Denied = 2,
    InvalidRange = 3,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramMime {
    PlainText = 1,
    JavaScript = 2,
}
pub const MAX_PDF_DOCUMENT_BYTES: u64 = 1024 * 1024 * 1024;
/// Workspace compatibility recorded by the reviewed browser hosts before
/// Files added its PDF capture RPC. The browser control wire is stable.
pub const PRE_PDF_CAPTURE_WORKSPACE_COMPATIBILITY: u32 = 181;
pub const MAX_PDF_RESOURCE_CHUNK: u32 = 1024 * 1024;
pub const MAX_PDF_URL_BYTES: usize = 1024;
pub const PDF_ORIGIN_BYTES: usize = "cate-pdf://".len() + 32;

/// The native origin adapter must apply these headers to every PDF response.
pub const PDF_ORIGIN_HEADERS: [(&str, &str); 4] = [
    (
        "content-security-policy",
        concat!(
            "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; ",
            "connect-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; ",
            "font-src 'self' blob: data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    ),
    ("referrer-policy", "no-referrer"),
    ("x-content-type-options", "nosniff"),
    ("cache-control", "no-store"),
];

/// Private PDF control framing after the browser bootstrap.
///
/// Open takes a big-endian u64 length and that many snapshot bytes. Success
/// returns a status byte and the fixed-width origin. Read takes an initiator
/// origin, a navigation bit (0 or 1), a big-endian u16 URL length, the URL, a
/// big-endian u64 offset and a big-endian u32 maximum chunk length. A successful
/// Read returns a status byte, MIME byte, resource length (u64), chunk length
/// (u32), and chunk bytes. Close takes the fixed-width origin being released
/// and returns a single status byte.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfStatus {
    Ok = 0,
    Unavailable = 1,
    Denied = 2,
    InvalidRange = 3,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfMime {
    Pdf = 1,
    Html,
    JavaScript,
    Css,
    Svg,
    Gif,
    Wasm,
    Json,
    CharacterMap,
    Fluent,
    TrueType,
    Type1,
    Icc,
}

impl PdfMime {
    pub fn decode(value: u8) -> Option<Self> {
        [
            Self::Pdf,
            Self::Html,
            Self::JavaScript,
            Self::Css,
            Self::Svg,
            Self::Gif,
            Self::Wasm,
            Self::Json,
            Self::CharacterMap,
            Self::Fluent,
            Self::TrueType,
            Self::Type1,
            Self::Icc,
        ]
        .into_iter()
        .find(|mime| *mime as u8 == value)
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Html => "text/html; charset=utf-8",
            Self::JavaScript => "text/javascript; charset=utf-8",
            Self::Css => "text/css; charset=utf-8",
            Self::Svg => "image/svg+xml",
            Self::Gif => "image/gif",
            Self::Wasm => "application/wasm",
            Self::Json => "application/json",
            Self::CharacterMap | Self::Fluent | Self::Type1 | Self::Icc => {
                "application/octet-stream"
            }
            Self::TrueType => "font/ttf",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapStatus {
    Accepted,
    ProfileBusy,
    ProfileUnavailable,
}

impl BootstrapStatus {
    fn code(self) -> u8 {
        match self {
            Self::Accepted => b'A',
            Self::ProfileBusy => b'B',
            Self::ProfileUnavailable => b'E',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererStatus {
    Unavailable,
    PageUpdates,
    PageScroll,
    PageClick,
    PageNavigation,
    PageKeyboard,
    PageHistory,
    PageTitles,
    PagePdf,
    PageSlots,
    PageSlotsPdf,
    PageSlotsReload,
    PageSlotsPdfReload,
    /// Adds page zoom, force reload and script evaluation.
    PageSlotsControls,
    PageSlotsPdfControls,
    /// Adds the whole mouse and the state a page shows outside its picture.
    PageEvents,
    PagePdfEvents,
}

impl RendererStatus {
    pub fn encode(self) -> u8 {
        match self {
            Self::Unavailable => 1,
            Self::PageUpdates => 2,
            Self::PageScroll => 3,
            Self::PageClick => 4,
            Self::PageNavigation => 5,
            Self::PageKeyboard => 6,
            Self::PageHistory => 7,
            Self::PageTitles => 8,
            Self::PagePdf => 9,
            Self::PageSlots => 10,
            Self::PageSlotsPdf => 11,
            Self::PageSlotsReload => 12,
            Self::PageSlotsPdfReload => 13,
            Self::PageSlotsControls => 14,
            Self::PageSlotsPdfControls => 15,
            Self::PageEvents => 16,
            Self::PagePdfEvents => 17,
        }
    }

    pub fn decode(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Unavailable),
            2 => Some(Self::PageUpdates),
            3 => Some(Self::PageScroll),
            4 => Some(Self::PageClick),
            5 => Some(Self::PageNavigation),
            6 => Some(Self::PageKeyboard),
            7 => Some(Self::PageHistory),
            8 => Some(Self::PageTitles),
            9 => Some(Self::PagePdf),
            10 => Some(Self::PageSlots),
            11 => Some(Self::PageSlotsPdf),
            12 => Some(Self::PageSlotsReload),
            13 => Some(Self::PageSlotsPdfReload),
            14 => Some(Self::PageSlotsControls),
            15 => Some(Self::PageSlotsPdfControls),
            16 => Some(Self::PageEvents),
            17 => Some(Self::PagePdfEvents),
            _ => None,
        }
    }

    pub fn supports_page_updates(self) -> bool {
        self != Self::Unavailable
    }

    pub fn supports_page_scroll(self) -> bool {
        matches!(
            self,
            Self::PageScroll
                | Self::PageClick
                | Self::PageNavigation
                | Self::PageKeyboard
                | Self::PageHistory
                | Self::PageTitles
                | Self::PagePdf
                | Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_page_click(self) -> bool {
        matches!(
            self,
            Self::PageClick
                | Self::PageNavigation
                | Self::PageKeyboard
                | Self::PageHistory
                | Self::PageTitles
                | Self::PagePdf
                | Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_page_navigation(self) -> bool {
        matches!(
            self,
            Self::PageNavigation
                | Self::PageKeyboard
                | Self::PageHistory
                | Self::PageTitles
                | Self::PagePdf
                | Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_page_keyboard(self) -> bool {
        matches!(
            self,
            Self::PageKeyboard
                | Self::PageHistory
                | Self::PageTitles
                | Self::PagePdf
                | Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_document_outcomes(self) -> bool {
        matches!(
            self,
            Self::PageHistory
                | Self::PageTitles
                | Self::PagePdf
                | Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_document_titles(self) -> bool {
        matches!(
            self,
            Self::PageTitles
                | Self::PagePdf
                | Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_pdf_frames(self) -> bool {
        matches!(
            self,
            Self::PagePdf
                | Self::PageSlotsPdf
                | Self::PageSlotsPdfReload
                | Self::PageSlotsPdfControls
                | Self::PagePdfEvents
        )
    }

    pub fn supports_page_slots(self) -> bool {
        matches!(
            self,
            Self::PageSlots
                | Self::PageSlotsPdf
                | Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    pub fn supports_page_reload(self) -> bool {
        matches!(
            self,
            Self::PageSlotsReload
                | Self::PageSlotsPdfReload
                | Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    /// `SET_PAGE_ZOOM`, `FORCE_RELOAD_PAGE`, `EVALUATE_PAGE_SCRIPT`,
    /// `CAPTURE_PAGE`, `POINTER_PAGE`, `PAGE_CONTROL`, `ANSWER_PAGE_DIALOG`
    /// and `ANSWER_PAGE_FILES`.
    pub fn supports_page_controls(self) -> bool {
        matches!(
            self,
            Self::PageSlotsControls
                | Self::PageSlotsPdfControls
                | Self::PageEvents
                | Self::PagePdfEvents
        )
    }

    /// `MOUSE_PAGE`, `PAGE_STATE`, `ANSWER_PAGE_REQUEST`,
    /// `TAKE_OPENED_PAGE`, `STOP_PAGE` and `SHOW_PAGE`.
    pub fn supports_page_events(self) -> bool {
        matches!(self, Self::PageEvents | Self::PagePdfEvents)
    }
}

/// Encodes a page zoom factor for `SET_PAGE_ZOOM`.
pub fn page_zoom_millis(factor: f64) -> Option<u16> {
    let millis = (factor * 1000.0).round();
    (f64::from(MIN_PAGE_ZOOM_MILLIS)..=f64::from(MAX_PAGE_ZOOM_MILLIS))
        .contains(&millis)
        .then_some(millis as u16)
}

/// Decodes a `SET_PAGE_ZOOM` value into the page's scale.
pub fn page_zoom_factor(millis: u16) -> Option<f32> {
    (MIN_PAGE_SCALE_MILLIS..=MAX_PAGE_SCALE_MILLIS)
        .contains(&millis)
        .then(|| f32::from(millis) / 1000.0)
}

pub fn hello(nonce: [u8; NONCE_BYTES]) -> [u8; RECORD_BYTES] {
    let mut record = [0; RECORD_BYTES];
    record[..OPEN.len()].copy_from_slice(OPEN);
    record[OPEN.len()..].copy_from_slice(&nonce);
    record
}

/// Acceptance confirms the control channel and profile lock. Renderer status
/// is queried separately.
pub fn bootstrap_reply(
    mut record: [u8; RECORD_BYTES],
    status: BootstrapStatus,
) -> Option<[u8; RECORD_BYTES]> {
    if !record.starts_with(OPEN) {
        return None;
    }
    record[OPEN.len() - 1] = status.code();
    Some(record)
}

pub fn bootstrap_status(
    opening: [u8; RECORD_BYTES],
    reply: [u8; RECORD_BYTES],
) -> Option<BootstrapStatus> {
    [
        BootstrapStatus::Accepted,
        BootstrapStatus::ProfileBusy,
        BootstrapStatus::ProfileUnavailable,
    ]
    .into_iter()
    .find(|status| bootstrap_reply(opening, *status) == Some(reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_stage_of_the_previous_version_is_refused_before_any_command() {
        let opening = hello([7; NONCE_BYTES]);
        assert_eq!(BOOTSTRAP_VERSION, 5);
        let mut old = opening;
        old[6] = 4;
        assert_eq!(bootstrap_reply(old, BootstrapStatus::Accepted), None);
        let mut answered = bootstrap_reply(opening, BootstrapStatus::Accepted).unwrap();
        answered[6] = 4;
        assert_eq!(bootstrap_status(opening, answered), None);
    }

    #[test]
    fn retained_page_slot_wire_records_are_additive() {
        assert_eq!(
            [
                OPEN_PAGE_SLOT,
                SELECT_PAGE_SLOT,
                RETIRE_PAGE_SLOT,
                RELOAD_PAGE
            ],
            [19, 20, 21, 22]
        );
        assert_eq!(PAGE_SLOT_BYTES, 0_u64.to_be_bytes().len());
        for (byte, status) in [
            (1, RendererStatus::Unavailable),
            (2, RendererStatus::PageUpdates),
            (3, RendererStatus::PageScroll),
            (4, RendererStatus::PageClick),
            (5, RendererStatus::PageNavigation),
            (6, RendererStatus::PageKeyboard),
            (7, RendererStatus::PageHistory),
            (8, RendererStatus::PageTitles),
            (9, RendererStatus::PagePdf),
            (10, RendererStatus::PageSlots),
            (11, RendererStatus::PageSlotsPdf),
            (12, RendererStatus::PageSlotsReload),
            (13, RendererStatus::PageSlotsPdfReload),
            (14, RendererStatus::PageSlotsControls),
            (15, RendererStatus::PageSlotsPdfControls),
            (16, RendererStatus::PageEvents),
            (17, RendererStatus::PagePdfEvents),
        ] {
            assert_eq!(status.encode(), byte);
            assert_eq!(RendererStatus::decode(byte), Some(status));
            assert_eq!(status.supports_page_slots(), byte >= 10);
            assert_eq!(status.supports_page_reload(), byte >= 12);
            assert_eq!(status.supports_page_controls(), byte >= 14);
            assert_eq!(status.supports_page_events(), byte >= 16);
            assert_eq!(
                status.supports_pdf_frames(),
                [9, 11, 13, 15, 17].contains(&byte)
            );
        }
        assert_eq!(RendererStatus::decode(0), None);
        assert_eq!(RendererStatus::decode(18), None);
        assert_eq!(
            [
                SET_PAGE_ZOOM,
                FORCE_RELOAD_PAGE,
                EVALUATE_PAGE_SCRIPT,
                CAPTURE_PAGE,
                POINTER_PAGE,
                PAGE_CONTROL,
                ANSWER_PAGE_DIALOG,
                ANSWER_PAGE_FILES,
                MOUSE_PAGE,
                PAGE_STATE,
                ANSWER_PAGE_REQUEST,
                TAKE_OPENED_PAGE,
                STOP_PAGE
            ],
            [29, 30, 31, 32, 33, 34, 35, 36, 38, 39, 40, 41, 42]
        );
    }

    #[test]
    fn page_zoom_round_trips_the_shared_zoom_range_in_thousandths() {
        assert_eq!(page_zoom_millis(1.0), Some(1000));
        assert_eq!(page_zoom_millis(0.25), Some(250));
        assert_eq!(page_zoom_millis(5.0), Some(5000));
        assert_eq!(page_zoom_millis(1.1), Some(1100));
        assert_eq!(page_zoom_millis(0.2), None);
        assert_eq!(page_zoom_millis(5.1), None);
        assert_eq!(page_zoom_millis(f64::NAN), None);
        assert_eq!(page_zoom_factor(1500), Some(1.5));
        assert_eq!(page_zoom_factor(99), None);
        assert_eq!(page_zoom_factor(10_001), None);
    }

    #[test]
    fn page_slots_preserve_website_capabilities_and_negotiate_pdf_separately() {
        for status in [
            RendererStatus::PageSlots,
            RendererStatus::PageSlotsPdf,
            RendererStatus::PageSlotsReload,
            RendererStatus::PageSlotsPdfReload,
            RendererStatus::PageSlotsControls,
            RendererStatus::PageSlotsPdfControls,
            RendererStatus::PageEvents,
            RendererStatus::PagePdfEvents,
        ] {
            assert!(status.supports_page_updates());
            assert!(status.supports_page_scroll());
            assert!(status.supports_page_click());
            assert!(status.supports_page_navigation());
            assert!(status.supports_page_keyboard());
            assert!(status.supports_document_outcomes());
            assert!(status.supports_document_titles());
        }
        assert!(!RendererStatus::PageSlots.supports_pdf_frames());
        assert!(RendererStatus::PageSlotsPdf.supports_pdf_frames());
        assert!(!RendererStatus::PageSlotsReload.supports_pdf_frames());
        assert!(RendererStatus::PageSlotsPdfReload.supports_pdf_frames());
        assert!(RendererStatus::PagePdf.supports_pdf_frames());
        assert!(!RendererStatus::PagePdf.supports_page_slots());
    }
}
