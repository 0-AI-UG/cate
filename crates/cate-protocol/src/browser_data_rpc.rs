use crate::{BulkHandle, DocumentSnapshot};
use cate_model::{
    BrowserPanelState, BrowserTab, BrowserTabOperation, BrowserTitleLease, EpochId, PanelId,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_URL_BYTES: usize = 8192;
const MAX_TITLE_BYTES: usize = 1024;
const MAX_DOWNLOAD_URL_BYTES: usize = 4096;
pub const MAX_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_BUFFERED_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_DOWNLOADS: usize = 64;

crate::rpc::methods! {
    include [];
    Bookmarks, BOOKMARKS, "browserData.bookmarks", () => Vec<BrowserBookmark>, Workspace, 5000;
    AddBookmark, ADD_BOOKMARK, "browserData.addBookmark", BookmarkDraft => (), Workspace, 5000;
    RemoveBookmark, REMOVE_BOOKMARK, "browserData.removeBookmark", BookmarkUrl => (), Workspace, 5000;
    PrepareDownload, PREPARE_DOWNLOAD, "browserData.prepareDownload", DownloadUpload => BulkHandle, Workspace, 5000;
    CommitDownload, COMMIT_DOWNLOAD, "browserData.commitDownload", BulkHandle => BrowserDownload, Workspace, 5000;
    Downloads, DOWNLOADS, "browserData.downloads", () => Vec<BrowserDownload>, Workspace, 5000;
    OpenDownload, OPEN_DOWNLOAD, "browserData.openDownload", DownloadId => BulkHandle, Workspace, 5000;
    RemoveDownload, REMOVE_DOWNLOAD, "browserData.removeDownload", DownloadId => (), Workspace, 5000;
    PollDownloads, POLL_DOWNLOADS, "browserData.pollDownloads", DownloadPoll => Option<DownloadSnapshot>, Workspace, 30000;
    PollBookmarks, POLL_BOOKMARKS, "browserData.pollBookmarks", BookmarkPoll => Option<BookmarkSnapshot>, Workspace, 30000;
    ClaimPage, CLAIM_PAGE, "browserData.claimPage", BrowserPageTarget => PageDriverLease, Workspace, 5000;
    ReleasePage, RELEASE_PAGE, "browserData.releasePage", PageDriverLease => (), Workspace, 5000;
    ReportPageTitle, REPORT_PAGE_TITLE, "browserData.reportPageTitle", PageTitleReport => (), Workspace, 5000;
    NextPageOperation, NEXT_PAGE_OPERATION, "browserData.nextPageOperation", DrivenPages => Option<PageOperation>, Workspace, 30000;
    ReportPageOperation, REPORT_PAGE_OPERATION, "browserData.reportPageOperation", PageOperationReport => (), Workspace, 5000;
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

/// At most this many pages per driving connection (the host's page slots).
pub const MAX_DRIVEN_PAGES: usize = crate::browser_host::MAX_RETAINED_PAGE_SLOTS;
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrivenPages {
    pub pages: Vec<DrivenPage>,
}

impl DrivenPages {
    pub fn valid(&self) -> bool {
        let mut panels = BTreeSet::new();
        self.pages.len() <= MAX_DRIVEN_PAGES
            && self
                .pages
                .iter()
                .all(|page| page.tab != 0 && panels.insert(&page.panel))
    }
}

/// A named key `cate browser press` sends to the focused element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PageKeyName {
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
    Back,
    Forward,
    Reload,
    /// A single primary-button click.
    Click {
        at: PagePoint,
    },
    /// Text for the focused element. No control characters.
    Type {
        text: String,
    },
    Press {
        key: PageKeyName,
    },
    /// A wheel scroll, at the viewport center unless `at` is given.
    Scroll {
        at: Option<PagePoint>,
        delta_x: i32,
        delta_y: i32,
    },
}

impl PageAction {
    pub fn valid(&self) -> bool {
        let delta = -crate::browser_host::MAX_PAGE_SCROLL_DELTA
            ..=crate::browser_host::MAX_PAGE_SCROLL_DELTA;
        match self {
            Self::Type { text } => {
                (1..=MAX_PAGE_TYPE_BYTES).contains(&text.len())
                    && !text.chars().any(char::is_control)
            }
            Self::Scroll {
                delta_x, delta_y, ..
            } => {
                (*delta_x != 0 || *delta_y != 0)
                    && delta.contains(delta_x)
                    && delta.contains(delta_y)
            }
            Self::Back | Self::Forward | Self::Reload | Self::Click { .. } | Self::Press { .. } => {
                true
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
