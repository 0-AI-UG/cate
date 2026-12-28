use crate::browser_password_rpc::{
    MAX_PASSWORD_BYTES, MAX_USERNAME_BYTES, Secret, secure_login_origin,
};
use crate::{BulkHandle, DocumentSnapshot};
use cate_model::{
    BrowserPanelState, BrowserTab, BrowserTabOperation, BrowserTitleLease, EpochId, PanelId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
mod press_key;
pub use press_key::PagePress;

const MAX_URL_BYTES: usize = 8192;
const MAX_TITLE_BYTES: usize = 1024;
pub const MAX_DOWNLOAD_URL_BYTES: usize = 4096;
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_BUFFERED_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DOWNLOADS: usize = 64;

crate::rpc::methods! {
    include [];
    Bookmarks, BOOKMARKS, "browserData.bookmarks", () => Vec<BrowserBookmark>, Workspace, 5000;
    AddBookmark, ADD_BOOKMARK, "browserData.addBookmark", BookmarkDraft => (), Workspace, 5000;
    RemoveBookmark, REMOVE_BOOKMARK, "browserData.removeBookmark", BookmarkUrl => (), Workspace, 5000;
    PrepareDownload, PREPARE_DOWNLOAD, "browserData.prepareDownload", DownloadUpload => BulkHandle, Workspace, 5000;
    CommitDownload, COMMIT_DOWNLOAD, "browserData.commitDownload", BulkHandle => BrowserDownload, Workspace, 60000;
    Downloads, DOWNLOADS, "browserData.downloads", () => Vec<BrowserDownload>, Workspace, 5000;
    OpenDownload, OPEN_DOWNLOAD, "browserData.openDownload", DownloadId => BulkHandle, Workspace, 60000;
    RemoveDownload, REMOVE_DOWNLOAD, "browserData.removeDownload", DownloadId => (), Workspace, 5000;
    PollDownloads, POLL_DOWNLOADS, "browserData.pollDownloads", DownloadPoll => Option<DownloadSnapshot>, Workspace, 30000;
    PollBookmarks, POLL_BOOKMARKS, "browserData.pollBookmarks", BookmarkPoll => Option<BookmarkSnapshot>, Workspace, 30000;
    ClaimPage, CLAIM_PAGE, "browserData.claimPage", BrowserPageTarget => PageDriverLease, Workspace, 5000;
    ReleasePage, RELEASE_PAGE, "browserData.releasePage", PageDriverLease => (), Workspace, 5000;
    ReportPageTitle, REPORT_PAGE_TITLE, "browserData.reportPageTitle", PageTitleReport => (), Workspace, 5000;
    NextPageOperation, NEXT_PAGE_OPERATION, "browserData.nextPageOperation", DrivenPages => Option<PageOperation>, Workspace, 30000;
    ReportPageOperation, REPORT_PAGE_OPERATION, "browserData.reportPageOperation", PageOperationReport => (), Workspace, 5000;
    ReportPageResult, REPORT_PAGE_RESULT, "browserData.reportPageResult", PageResultReport => (), Workspace, 5000;
    PrepareFileUpload, PREPARE_FILE_UPLOAD, "browserData.prepareFileUpload", FileUploadPath => FileUpload, Workspace, 5000;
}

/// The largest file `cate browser upload` hands to a page.
pub const MAX_UPLOAD_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Files one `cate browser upload` may choose.
pub const MAX_UPLOAD_FILES: usize = 16;
const MAX_UPLOAD_PATH_BYTES: usize = 4096;

/// A workspace file a page driver asks for to fill a page's file input:
/// relative to the workspace root, or absolute inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileUploadPath {
    pub path: String,
}
impl FileUploadPath {
    pub fn valid(&self) -> bool {
        valid_upload_path(&self.path)
    }
}

fn valid_upload_path(path: &str) -> bool {
    (1..=MAX_UPLOAD_PATH_BYTES).contains(&path.len()) && !path.chars().any(char::is_control)
}

/// The file's name and size, and a grant to read its bytes once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileUpload {
    pub name: String,
    pub size: u64,
    pub handle: BulkHandle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserBookmark {
    pub url: String,
    pub title: String,
    pub added_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserPage {
    pub url: String,
    pub title: String,
}
impl BrowserPage {
    pub fn valid(&self) -> bool {
        valid_page(&self.url, &self.title)
    }
}
pub use BrowserPage as BookmarkDraft;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserUrl {
    pub url: String,
}
impl BrowserUrl {
    pub fn valid(&self) -> bool {
        valid_url(&self.url)
    }
}
pub use BrowserUrl as BookmarkUrl;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarkSnapshot {
    pub cursor: String,
    pub bookmarks: Vec<BrowserBookmark>,
}
impl BookmarkSnapshot {
    pub fn valid(&self) -> bool {
        valid_browser_data_cursor(&self.cursor) && valid_bookmarks(&self.bookmarks)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookmarkPoll {
    pub after: Option<String>,
}

pub fn valid_browser_data_cursor(cursor: &str) -> bool {
    cursor.len() == 64
        && cursor
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn valid_bookmarks(bookmarks: &[BrowserBookmark]) -> bool {
    let mut urls = BTreeSet::new();
    bookmarks.iter().all(|bookmark| {
        valid_page(&bookmark.url, &bookmark.title) && urls.insert(bookmark.url.as_str())
    })
}

pub(crate) fn valid_page(url: &str, title: &str) -> bool {
    valid_url(url) && valid_title(title)
}

pub(crate) fn valid_title(title: &str) -> bool {
    title.len() <= MAX_TITLE_BYTES
}

fn valid_url(url: &str) -> bool {
    if url.len() > MAX_URL_BYTES
        || url.eq_ignore_ascii_case("cate://newtab")
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Some((scheme, target)) = url.split_once(':') else {
        return false;
    };
    !target.is_empty()
        && !scheme.eq_ignore_ascii_case("about")
        && scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
}

/// A logical browser tab at an exact workspace document revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserPageTarget {
    pub panel: PanelId,
    pub tab: u64,
    pub navigation: u64,
    pub epoch: EpochId,
    pub sequence: u64,
}

impl BrowserPageTarget {
    pub fn capture(snapshot: &DocumentSnapshot, panel: &PanelId, tab: u64) -> Option<Self> {
        let tab = find_tab(snapshot, panel, tab)?;
        Some(Self {
            panel: panel.clone(),
            tab: tab.id,
            navigation: tab.navigation,
            epoch: snapshot.epoch.clone(),
            sequence: snapshot.sequence,
        })
    }

    pub fn tab_at(&self, snapshot: &DocumentSnapshot) -> Option<BrowserTab> {
        if self.epoch != snapshot.epoch || self.sequence != snapshot.sequence {
            return None;
        }
        find_tab(snapshot, &self.panel, self.tab).filter(|tab| tab.navigation == self.navigation)
    }
}

fn find_tab(snapshot: &DocumentSnapshot, panel: &PanelId, tab: u64) -> Option<BrowserTab> {
    let state = BrowserPanelState::from_panel(snapshot.document.panels.get(panel)?).ok()?;
    state.tabs.into_iter().find(|candidate| candidate.id == tab)
}

pub use BrowserPageTarget as DownloadOrigin;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageDriverLease {
    pub target: BrowserPageTarget,
    pub generation: u64,
}

impl PageDriverLease {
    pub fn valid(&self) -> bool {
        self.target.tab != 0 && self.generation != 0
    }

    pub fn title_operation(&self, title: Option<String>) -> BrowserTabOperation {
        BrowserTabOperation::SetTitle {
            tab: self.target.tab,
            expected_navigation: self.target.navigation,
            lease: Some(BrowserTitleLease {
                epoch: self.target.epoch.clone(),
                sequence: self.target.sequence,
                generation: self.generation,
            }),
            title,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageTitleReport {
    pub lease: PageDriverLease,
    pub title: Option<String>,
}

impl PageTitleReport {
    pub fn valid(&self) -> bool {
        self.lease.valid()
            && self
                .title
                .as_deref()
                .is_none_or(cate_model::valid_browser_title)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadUpload {
    pub upload: u64,
    pub url: String,
    pub filename: String,
    pub length: u64,
    pub sha256: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<PageDriverLease>,
}
impl DownloadUpload {
    pub fn valid(&self) -> bool {
        self.upload != 0
            && valid_download_metadata(&self.url, &self.filename)
            && self.lease.as_ref().is_none_or(PageDriverLease::valid)
    }

    pub fn origin(&self) -> Option<&DownloadOrigin> {
        self.lease.as_ref().map(|lease| &lease.target)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserDownload {
    pub id: String,
    pub url: String,
    pub filename: String,
    pub length: u64,
    pub sha256: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<DownloadOrigin>,
    pub completed_at: u64,
}
impl BrowserDownload {
    pub fn valid(&self) -> bool {
        valid_download_id(&self.id)
            && valid_download_metadata(&self.url, &self.filename)
            && self.length <= MAX_DOWNLOAD_BYTES
            && self.origin.as_ref().is_none_or(|origin| origin.tab != 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadId {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadPoll {
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadSnapshot {
    pub cursor: String,
    pub downloads: Vec<BrowserDownload>,
}
impl DownloadSnapshot {
    pub fn valid(&self) -> bool {
        valid_browser_data_cursor(&self.cursor) && valid_downloads(&self.downloads)
    }
}

pub fn valid_downloads(records: &[BrowserDownload]) -> bool {
    let mut ids = BTreeSet::new();
    records.len() <= MAX_DOWNLOADS
        && records
            .iter()
            .all(|record| record.valid() && ids.insert(record.id.as_str()))
}

pub fn valid_download_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_download_metadata(url: &str, filename: &str) -> bool {
    url.len() <= MAX_DOWNLOAD_URL_BYTES
        && valid_url(url)
        && !filename.trim().is_empty()
        && filename.len() <= 255
        && filename != "."
        && filename != ".."
        && !filename
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

/// At most this many pages per driving connection.
pub const MAX_DRIVEN_PAGES: usize = 8;
/// At most this many tabs a driving connection could render when asked.
pub const MAX_PARKED_PAGES: usize = 64;
/// `cate browser type` text bound. The desktop sends it in host-sized chunks.
pub const MAX_PAGE_TYPE_BYTES: usize = 4096;
/// How long the runtime holds `browserData.nextPageOperation` open.
pub const PAGE_OPERATION_POLL_MS: u64 = 25_000;

/// A Browser tab a driving connection renders, at a navigation generation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DrivenPage {
    pub panel: PanelId,
    pub tab: u64,
    pub navigation: u64,
}

/// The pages this connection renders now. Each poll replaces the previous
/// declaration; the runtime then routes page operations for them here.
/// `parked` are tabs it does not render but loads for an operation; a tab
/// another connection renders goes to that one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrivenPages {
    pub pages: Vec<DrivenPage>,
    pub parked: Vec<DrivenPage>,
}

impl DrivenPages {
    pub fn valid(&self) -> bool {
        let mut panels = BTreeSet::new();
        self.pages.len() <= MAX_DRIVEN_PAGES
            && self.parked.len() <= MAX_PARKED_PAGES
            && self
                .pages
                .iter()
                .chain(&self.parked)
                .all(|page| page.tab != 0 && panels.insert(&page.panel))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

/// The farthest one `cate browser scroll` goes: 100 viewports.
pub const MAX_SCROLL_MILLIPAGES: u32 = 100_000;

/// A viewport coordinate in page CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PagePoint {
    pub x: u16,
    pub y: u16,
}

/// One page operation the current browser host can perform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageAction {
    /// What the page shows after an action, once it has settled: the changes
    /// since the last observation of its document, or with `full`, or where
    /// that is another document, the whole tree. `cate browser` asks it after
    /// every action.
    Observe {
        full: bool,
    },
    /// Fill a saved login into the sign-in form of `target`, or the one the
    /// page shows. What a caller asks; the runtime turns it into `FindLogin`
    /// and `FillLogin`, so that no password passes through the caller.
    Login {
        target: Option<PageTarget>,
        username: Option<String>,
    },
    /// Fill a password into the sign-up form and save it as the site's
    /// login. Without `password` the runtime makes one up.
    Signup {
        target: Option<PageTarget>,
        username: String,
        password: Option<Secret>,
    },
    /// The runtime's alone: which login field there is, and of which origin.
    /// Its result is the JSON of a `LoginReply`.
    FindLogin {
        target: Option<PageTarget>,
    },
    /// The runtime's alone: fill the field `FindLogin` named.
    FillLogin {
        field: u64,
        origin: String,
        username: String,
        password: Secret,
    },
    /// The runtime's alone: fill the empty password fields of the sign-up.
    FillSignup {
        target: Option<PageTarget>,
        origin: String,
        password: Secret,
    },
    Back,
    Forward,
    Reload,
    /// A click at a viewport point.
    Click {
        at: PagePoint,
        #[serde(default)]
        options: PageClick,
    },
    /// Text for the focused element. No control characters.
    Type {
        text: String,
    },
    Press {
        press: PagePress,
    },
    /// A wheel scroll by thousandths of the viewport, over `target` or the
    /// viewport's center.
    Scroll {
        direction: ScrollDirection,
        millipages: u32,
        target: Option<PageTarget>,
    },
    /// The page's accessibility tree with element ids, or only `element` and
    /// what is inside it. With `baseline`, also the lines that changed since
    /// that earlier observation.
    Snapshot {
        element: Option<u32>,
        baseline: Option<String>,
    },
    /// The elements a semantic locator matches, with their ids.
    Find {
        locator: PageLocator,
    },
    /// Click an element (scrolled into view first).
    ClickElement {
        target: PageTarget,
        #[serde(default)]
        options: PageClick,
    },
    /// Replace a field's text with real typing. Empty text clears it.
    Fill {
        target: PageTarget,
        text: String,
    },
    /// One attribute of an element.
    Attribute {
        target: PageTarget,
        name: String,
    },
    /// Wait until the page shows `text` or an element reaches `state`.
    Wait {
        condition: PageWait,
        timeout_ms: u32,
    },
    /// Select an exact occurrence of `text` inside an element, optionally
    /// pinned by the text directly before and after it.
    SelectText {
        target: PageTarget,
        text: String,
        prefix: Option<String>,
        suffix: Option<String>,
        /// Put the caret there instead of selecting the text.
        cursor: Option<SelectionCursor>,
    },
    /// An image of the viewport.
    Screenshot,
    /// Move the pointer over an element.
    Hover {
        target: PageTarget,
    },
    /// Check or uncheck a checkbox or radio button.
    Check {
        target: PageTarget,
        checked: bool,
    },
    /// Choose options of a select by label or value (several for a
    /// multiple select).
    Select {
        target: PageTarget,
        values: Vec<String>,
    },
    /// Press at `from`, move and release at `to`.
    Drag {
        from: PagePoint,
        to: PagePoint,
    },
    /// Choose workspace files for a file input, the control that opens the
    /// file chooser, or the chooser an earlier action opened (no target).
    /// With `drop`, drop them on the target instead.
    Upload {
        target: Option<PageTarget>,
        files: Vec<String>,
        drop: bool,
    },
    /// Answer the alert, confirm or prompt the page waits on.
    Dialog {
        accept: bool,
        text: Option<String>,
    },
    /// Save `url`, relative to the page's address, or the page itself.
    Download {
        url: Option<String>,
    },
    /// The files the panel's pages save on the machine that shows them.
    Downloads,
    /// The page's newest console messages.
    Console {
        level: PageConsoleLevel,
        limit: u16,
        clear: bool,
    },
    /// The page's newest network requests.
    Network {
        failed: bool,
        filter: Option<String>,
        limit: u16,
        clear: bool,
    },
}

/// How `cate browser click` presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageClick {
    pub button: PageClickButton,
    /// 2 for a double click.
    pub count: u8,
    /// How long to wait for the element.
    pub timeout_ms: Option<u32>,
}

impl Default for PageClick {
    fn default() -> Self {
        Self {
            button: PageClickButton::Left,
            count: 1,
            timeout_ms: None,
        }
    }
}

impl PageClick {
    pub fn valid(&self) -> bool {
        (1..=3).contains(&self.count) && self.timeout_ms.is_none_or(|ms| ms <= MAX_PAGE_WAIT_MS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageClickButton {
    Left,
    Middle,
    Right,
}

/// Which console messages `cate browser console` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageConsoleLevel {
    All,
    Error,
    Warning,
}

/// The most log entries one console or network read returns.
pub const MAX_PAGE_LOG_ENTRIES: u16 = 500;
/// Options one `cate browser select` may choose.
pub const MAX_PAGE_SELECT_VALUES: usize = 64;

/// Role and accessible name as a snapshot prints them. The role matches in
/// any case; the name matches as contained text in any case, or the whole
/// name with `exact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageLocator {
    pub role: Option<String>,
    pub name: Option<String>,
    pub exact: bool,
}

impl PageLocator {
    pub fn valid(&self) -> bool {
        let part = |value: &Option<String>| {
            value.as_ref().is_none_or(|value| {
                (1..=MAX_PAGE_LOCATOR_BYTES).contains(&value.len())
                    && !value.chars().any(char::is_control)
            })
        };
        (self.role.is_some() || self.name.is_some()) && part(&self.role) && part(&self.name)
    }
}

/// An element by its snapshot id, or by a locator that must match exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SelectionCursor {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageTarget {
    Element {
        id: u32,
    },
    Locator {
        locator: PageLocator,
    },
    /// The element at a viewport point.
    Point {
        at: PagePoint,
    },
}

impl PageTarget {
    pub fn valid(&self) -> bool {
        match self {
            Self::Element { id } => *id != 0,
            Self::Locator { locator } => locator.valid(),
            Self::Point { .. } => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageElementState {
    Visible,
    Hidden,
    Enabled,
    Disabled,
    Checked,
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageWait {
    Text {
        text: String,
    },
    /// The address matches `pattern`, in which `*` stands for any text.
    Url {
        pattern: String,
    },
    Element {
        target: PageTarget,
        state: PageElementState,
    },
}

/// `cate browser` locator, attribute and observation text bound.
pub const MAX_PAGE_LOCATOR_BYTES: usize = 512;
/// The longest `cate browser wait`. It stays inside the report deadline.
pub const MAX_PAGE_WAIT_MS: u32 = 8000;
/// Text a page operation returns (a snapshot, matches or an attribute).
pub const MAX_PAGE_RESULT_TEXT_BYTES: usize = 512 * 1024;
/// Encoded screenshot bytes. The base64 form stays under the control bound.
pub const MAX_PAGE_IMAGE_BYTES: usize = 640 * 1024;
/// A failed semantic operation's explanation.
pub const MAX_PAGE_FAILURE_BYTES: usize = 4096;

fn bounded_text(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len()) && !text.chars().any(char::is_control)
}

fn login_username(username: &str) -> bool {
    username.len() <= MAX_USERNAME_BYTES && !username.chars().any(char::is_control)
}

fn login_password(password: &Secret) -> bool {
    !password.0.is_empty() && password.0.len() <= MAX_PASSWORD_BYTES
}

impl PageAction {
    pub fn valid(&self) -> bool {
        match self {
            Self::Observe { .. } => true,
            Self::Login { target, username } => {
                target.as_ref().is_none_or(PageTarget::valid)
                    && username.as_deref().is_none_or(login_username)
            }
            Self::Signup {
                target,
                username,
                password,
            } => {
                target.as_ref().is_none_or(PageTarget::valid)
                    && !username.is_empty()
                    && login_username(username)
                    && password.as_ref().is_none_or(login_password)
            }
            Self::FindLogin { target } => target.as_ref().is_none_or(PageTarget::valid),
            Self::FillLogin {
                origin,
                username,
                password,
                ..
            } => {
                secure_login_origin(origin).is_some()
                    && login_username(username)
                    && login_password(password)
            }
            Self::FillSignup {
                target,
                origin,
                password,
            } => {
                target.as_ref().is_none_or(PageTarget::valid)
                    && secure_login_origin(origin).is_some()
                    && login_password(password)
            }
            Self::Type { text } => {
                (1..=MAX_PAGE_TYPE_BYTES).contains(&text.len())
                    && !text.chars().any(char::is_control)
            }
            Self::Scroll {
                millipages, target, ..
            } => {
                (1..=MAX_SCROLL_MILLIPAGES).contains(millipages)
                    && target.as_ref().is_none_or(PageTarget::valid)
            }
            Self::Press { press } => press.valid(),
            Self::Click { options, .. } => options.valid(),
            Self::Download { url } => url
                .as_deref()
                .is_none_or(|url| bounded_text(url, MAX_DOWNLOAD_URL_BYTES)),
            Self::Back
            | Self::Forward
            | Self::Reload
            | Self::Downloads
            | Self::Screenshot
            | Self::Drag { .. } => true,
            Self::Hover { target } | Self::Check { target, .. } => target.valid(),
            Self::Select { target, values } => {
                target.valid()
                    && (1..=MAX_PAGE_SELECT_VALUES).contains(&values.len())
                    && values
                        .iter()
                        .all(|value| bounded_text(value, MAX_PAGE_LOCATOR_BYTES))
            }
            Self::Upload {
                target,
                files,
                drop,
            } => {
                target.as_ref().is_none_or(PageTarget::valid)
                    && (target.is_some() || !drop)
                    && (1..=MAX_UPLOAD_FILES).contains(&files.len())
                    && files.iter().all(|file| valid_upload_path(file))
            }
            Self::Dialog { text, .. } => text
                .as_deref()
                .is_none_or(|text| text.len() <= MAX_PAGE_TYPE_BYTES && !text.contains('\0')),
            Self::Console { limit, .. } => (1..=MAX_PAGE_LOG_ENTRIES).contains(limit),
            Self::Network { filter, limit, .. } => {
                (1..=MAX_PAGE_LOG_ENTRIES).contains(limit)
                    && filter
                        .as_deref()
                        .is_none_or(|filter| bounded_text(filter, MAX_PAGE_LOCATOR_BYTES))
            }
            Self::Snapshot { element, baseline } => {
                *element != Some(0)
                    && baseline
                        .as_deref()
                        .is_none_or(|id| bounded_text(id, MAX_PAGE_LOCATOR_BYTES))
            }
            Self::Find { locator } => locator.valid(),
            Self::ClickElement { target, options } => target.valid() && options.valid(),
            Self::Fill { target, text } => {
                target.valid()
                    && text.len() <= MAX_PAGE_TYPE_BYTES
                    && !text.chars().any(char::is_control)
            }
            Self::Attribute { target, name } => {
                target.valid()
                    && bounded_text(name, MAX_PAGE_LOCATOR_BYTES)
                    && !name.contains(char::is_whitespace)
            }
            Self::Wait {
                condition,
                timeout_ms,
            } => {
                (1..=MAX_PAGE_WAIT_MS).contains(timeout_ms)
                    && match condition {
                        PageWait::Text { text } => bounded_text(text, MAX_PAGE_LOCATOR_BYTES),
                        PageWait::Url { pattern } => bounded_text(pattern, MAX_PAGE_LOCATOR_BYTES),
                        PageWait::Element { target, .. } => target.valid(),
                    }
            }
            Self::SelectText {
                target,
                text,
                prefix,
                suffix,
                cursor: _,
            } => {
                let affix = |value: &Option<String>| {
                    value
                        .as_deref()
                        .is_none_or(|value| bounded_text(value, MAX_PAGE_LOCATOR_BYTES))
                };
                target.valid()
                    && bounded_text(text, MAX_PAGE_TYPE_BYTES)
                    && affix(prefix)
                    && affix(suffix)
            }
        }
    }
}

/// An operation the runtime routes to the connection that drives `page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageOperation {
    pub id: u64,
    pub page: DrivenPage,
    pub action: PageAction,
}

impl PageOperation {
    pub fn valid(&self) -> bool {
        self.id != 0 && self.page.tab != 0 && self.action.valid()
    }
}

/// What the driving client did with a page operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageOperationOutcome {
    /// The browser host accepted the input.
    Done,
    /// The page no longer shows that navigation, or the viewport changed.
    Stale,
    /// The page has no running renderer (not shown, or the host is unavailable).
    NoRenderer,
    /// The host was busy or out of range (for example a click outside the viewport).
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageOperationReport {
    pub id: u64,
    pub outcome: PageOperationOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageImageFormat {
    Png,
    Jpeg,
}

/// What a reading page operation returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageResult {
    Text {
        text: String,
    },
    /// Base64 image bytes.
    Image {
        format: PageImageFormat,
        width: u16,
        height: u16,
        data: String,
    },
}

impl PageResult {
    /// An image result, when the encoded bytes fit the bound.
    pub fn image(format: PageImageFormat, width: u16, height: u16, bytes: &[u8]) -> Option<Self> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let result = Self::Image {
            format,
            width,
            height,
            data: STANDARD.encode(bytes),
        };
        (bytes.len() <= MAX_PAGE_IMAGE_BYTES && result.valid()).then_some(result)
    }

    /// The encoded bytes of an image result.
    pub fn image_bytes(&self) -> Option<Vec<u8>> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        match self {
            Self::Image { data, .. } => STANDARD.decode(data).ok(),
            Self::Text { .. } => None,
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Text { text } => text.len() <= MAX_PAGE_RESULT_TEXT_BYTES,
            Self::Image {
                width,
                height,
                data,
                ..
            } => {
                *width != 0
                    && *height != 0
                    && !data.is_empty()
                    && data.len() <= MAX_PAGE_IMAGE_BYTES.div_ceil(3) * 4
            }
        }
    }
}

/// The result of a page operation that returns data or can fail with an
/// explanation (a locator that matched nothing, say).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageOperationResult {
    Done { result: Option<PageResult> },
    Failed { message: String },
}

impl PageOperationResult {
    pub fn valid(&self) -> bool {
        match self {
            Self::Done { result } => result.as_ref().is_none_or(PageResult::valid),
            Self::Failed { message } => {
                !message.is_empty() && message.len() <= MAX_PAGE_FAILURE_BYTES
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageResultReport {
    pub id: u64,
    pub result: PageOperationResult,
}

#[cfg(test)]
mod page_operation_tests {
    use super::*;

    #[test]
    fn semantic_page_actions_are_bounded() {
        let locator = |role: Option<&str>, name: Option<&str>| PageLocator {
            role: role.map(str::to_owned),
            name: name.map(str::to_owned),
            exact: false,
        };
        assert!(!locator(None, None).valid());
        assert!(locator(Some("button"), None).valid());
        assert!(!locator(Some(""), None).valid());
        assert!(!locator(None, Some(&"x".repeat(MAX_PAGE_LOCATOR_BYTES + 1))).valid());
        assert!(!PageTarget::Element { id: 0 }.valid());
        assert!(
            PageAction::Fill {
                target: PageTarget::Element { id: 3 },
                text: String::new(),
            }
            .valid()
        );
        assert!(
            !PageAction::Wait {
                condition: PageWait::Text {
                    text: "Saved".into()
                },
                timeout_ms: MAX_PAGE_WAIT_MS + 1,
            }
            .valid()
        );
        assert!(
            !PageAction::Attribute {
                target: PageTarget::Element { id: 3 },
                name: "data x".into(),
            }
            .valid()
        );
        assert!(
            !PageAction::Snapshot {
                element: Some(0),
                baseline: None,
            }
            .valid()
        );
    }

    #[test]
    fn the_largest_image_result_fits_a_control_reply() {
        let bytes = vec![7; MAX_PAGE_IMAGE_BYTES];
        let image = PageResult::image(PageImageFormat::Png, 1, 1, &bytes).unwrap();
        assert_eq!(image.image_bytes().unwrap(), bytes);
        assert!(
            PageResult::image(PageImageFormat::Png, 1, 1, &[0; MAX_PAGE_IMAGE_BYTES + 1]).is_none()
        );
        let json = serde_json::to_vec(&PageResultReport {
            id: u64::MAX,
            result: PageOperationResult::Done {
                result: Some(image),
            },
        })
        .unwrap();
        assert!(
            json.len() + 512 < crate::MAX_CONTROL_BYTES,
            "{}",
            json.len()
        );
        let text = PageResult::Text {
            text: "x".repeat(MAX_PAGE_RESULT_TEXT_BYTES),
        };
        assert!(text.valid());
    }
}
