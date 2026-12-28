use super::browser_history::{BrowserHistory, HistoryNavigation};
use crate::native_ui::browser_downloads::LocalDownload;
use crate::native_ui::browser_favicons::FaviconObservation;
use crate::native_ui::browser_tabs::web_url;
use crate::native_ui::layout_session::edit_browser_panel;
use cate_client::{DocumentConnectionId, LocalEditId};
use cate_desktop::{
    BrowserDownloadFile, BrowserPagePull, DesktopBrowserPageSource, DesktopPdfPreview,
    DesktopWorkspaceConnection, DesktopWorkspaces, FrameDemand, LoopbackDial, MacosPageImport,
    PageConnector, PageLaunch, PageNews, PageScrollOutcome, PageSetup, PageSources,
    PdfInteractionOutcome, PdfPageAction, SavedByPage, browser_page_error_context,
    prepare_browser_download_file,
};
use cate_model::{
    BrowserPanelState, BrowserTabOperation, Document, EpochId, MAX_BROWSER_VIEWPORT_SIDE,
    Operation, PanelId,
};
use cate_protocol::{
    browser_data_rpc::PageOperationOutcome,
    browser_data_rpc::PageOperationResult,
    browser_host::{LoginCommand, PageLogin, PageSubmitted},
    browser_host::{
        MAX_PAGE_FILES, MAX_PAGE_FILES_BYTES, MAX_PAGE_MOUSE_EVENTS, MAX_PAGE_SCALE_MILLIS,
        MAX_PAGE_SCROLL_DELTA, MAX_RETAINED_PAGE_SLOTS, MIN_PAGE_SCALE_MILLIS, OpenedPage,
        PageAnswer, PageDownloadState, PageFilesUse, PageHistoryDirection, PageHistoryState,
        PageKey, PageKeyPress, PageKeyUse, PageMouse, PageMouseAction, PageReply, PageState,
        page_zoom_millis, valid_page_key_text,
    },
    browser_password_rpc::{LoginDraft, SaveOffer, SavedLogin, Secret},
    file_rpc::{FilePath, FileSourcePage},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    future::pending,
    io::{self, Write},
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};

pub(in crate::native_ui) use login_form::AutofillOffer;

const PASSWORD_RPC_DEADLINE: Duration = Duration::from_secs(2);
const SHOW_DEADLINE: Duration = Duration::from_secs(5);
/// Between attempts while another window has the host.
const BUSY_RETRY: Duration = Duration::from_millis(60);
const AUTOMATION_DRAW_GRACE: Duration = Duration::from_secs(120);
const BUSY_RETRY_LIMIT: u8 = 8;
/// As many as a window's request queue holds, so a slow page loses no typing.
const MAX_PENDING_KEYS: usize = 1024;
const MAX_PENDING_MOUSE: usize = 1024;
const MAX_PENDING_ANSWERS: usize = 16;
const MAX_ARRIVING_PAGES: usize = 16;
/// Between attempts while the host still shows a frame or handles a press.
const BUSY_KEY_RETRY: Duration = Duration::from_millis(15);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native_ui) struct BrowserCanvasDemand {
    pub attachment: u64,
    pub panel: PanelId,
    pub tab: u64,
    pub navigation: u64,
    pub generation: u64,
    pub width: u16,
    pub height: u16,
    /// Device pixels per CSS pixel before the page's zoom, in thousandths.
    pub scale: u16,
}

impl BrowserCanvasDemand {
    fn frame(&self, host: u64) -> FrameDemand {
        FrameDemand {
            attachment: self.attachment,
            panel: self.panel.clone(),
            tab: self.tab,
            navigation: self.navigation,
            viewport: self.generation,
            host,
        }
    }

    fn contains(&self, x: u16, y: u16) -> bool {
        x < self.width && y < self.height
    }

    pub(in crate::native_ui) fn trace(&self, event: fmt::Arguments<'_>) {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        static REMAINING: AtomicU32 = AtomicU32::new(192);
        if !*ENABLED.get_or_init(|| {
            crate::native_ui::settings::development_flag("CATE_BROWSER_FRAME_TRACE")
        }) || REMAINING
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                remaining.checked_sub(1)
            })
            .is_err()
        {
            return;
        }
        let _ = writeln!(
            io::stderr().lock(),
            "[browser-frame] attachment={} tab={} navigation={} viewport={} {event}",
            self.attachment,
            self.tab,
            self.navigation,
            self.generation
        );
    }
}

pub(in crate::native_ui) struct BrowserFrameImport {
    pub demand: BrowserCanvasDemand,
    pub import: MacosPageImport,
    /// Whether it is shown.
    pub reply: oneshot::Sender<bool>,
}

pub(in crate::native_ui) enum BrowserUpdate {
    Frame(BrowserFrameImport),
    History {
        demand: BrowserCanvasDemand,
        history: PageHistoryState,
    },
    Favicon {
        demand: BrowserCanvasDemand,
        url: String,
        observation: Option<FaviconObservation>,
    },
    State {
        demand: BrowserCanvasDemand,
        state: Box<PageState>,
    },
    PdfInteraction {
        demand: BrowserCanvasDemand,
        outcome: PdfInteractionOutcome,
    },
    /// An agent acted on the page, with its pointer there if it has a place.
    Agent {
        demand: BrowserCanvasDemand,
        at: Option<(u16, u16)>,
    },
    Autofill {
        demand: BrowserCanvasDemand,
        offer: AutofillOffer,
    },
    /// Ask whether to save the login of this number.
    SaveQuestion {
        sequence: u64,
        question: String,
    },
    /// The page opened another one, or closed itself.
    Opened {
        demand: BrowserCanvasDemand,
        page: OpenedPage,
    },
    Closed {
        demand: BrowserCanvasDemand,
    },
    Unavailable {
        demand: BrowserCanvasDemand,
        retained_pdf: bool,
    },
}

pub(in crate::native_ui) struct BrowserKeyboardFocus(AtomicBool);

impl BrowserKeyboardFocus {
    pub fn new() -> Self {
        Self(AtomicBool::new(true))
    }

    pub fn retire(&self) {
        self.0.store(false, Ordering::Release);
    }

    fn is_current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// One key for the page that has the keyboard.
#[derive(Debug)]
pub(in crate::native_ui) enum PageStroke {
    /// Typed text or an editing key without modifiers.
    Typed(PageKey),
    /// Any other key or an Edit command. Dropping the sender says that the
    /// page never got it.
    Press(Box<PageKeyPress>, Option<oneshot::Sender<PagePressed>>),
}

impl From<PageKey> for PageStroke {
    fn from(key: PageKey) -> Self {
        Self::Typed(key)
    }
}

/// What the page did with a press.
pub(in crate::native_ui) struct PagePressed {
    pub used: PageKeyUse,
    pub copied: Option<String>,
}

impl fmt::Debug for PagePressed {
    /// Without the copied text.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PagePressed")
            .field("used", &self.used)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(super) struct BrowserPages {
    /// The login the person is asked about, with its number.
    save: Option<(u64, LoginDraft)>,
    history: BrowserHistory,
    host: Option<Host>,
    pdf: Option<Arc<DesktopPdfPreview>>,
    pdf_demand: Option<BrowserCanvasDemand>,
    job: Option<Job>,
    pages: BTreeMap<PanelId, PageWork>,
    /// The tab and address each Browser last asked a page of.
    went: BTreeMap<PanelId, (u64, u64)>,
    arriving: VecDeque<ArrivingPage>,
    last_scheduled: Option<PanelId>,
    supports_slots: Option<bool>,
    news: Option<PageNews>,
    /// What pages saved on this device since the workspace opened.
    downloads: Vec<LocalDownload>,
    /// The host and its news of downloads that these are from.
    downloads_seen: (u64, u64),
    cancelled_downloads: Vec<(u64, u64)>,
    /// Finished ones for the workspace.
    finished_downloads: Vec<((u64, u64), BrowserDownloadFile)>,
    /// Tabs whose pages the host draws for this window.
    drawn: BTreeMap<(PanelId, u64), BrowserCanvasDemand>,
    /// Tabs behind others, whose pages go on.
    behind: Vec<Behind>,
    /// Pages an agent works on go on out of sight until then.
    automated: BTreeMap<(PanelId, u64), Instant>,
    release: idle::Release,
    generation: u64,
    /// The page operation the running job performs.
    driving: Option<u64>,
    agent_clipboard: driven_press::AgentClipboard,
    /// Page operations whose page is not drawn yet, and until when they wait.
    held: Vec<(cate_protocol::browser_data_rpc::PageOperation, Instant)>,
    /// Pages loaded because an agent asked, without a window laying them out.
    woken: Vec<BrowserCanvasDemand>,
    /// Settled page operations waiting to be reported.
    reports: Vec<(u64, PageOperationOutcome)>,
    /// Results of reading page operations waiting to be reported.
    answers: Vec<(u64, PageOperationResult)>,
}

/// A page that another one opened, for the tab that will show it.
struct ArrivingPage {
    panel: PanelId,
    /// The newest tab before that one.
    after: u64,
    url: String,
    id: u64,
}

impl ArrivingPage {
    fn is_for(&self, demand: &BrowserCanvasDemand, url: &str) -> bool {
        self.panel == demand.panel && demand.tab > self.after && self.url == url
    }
}

struct Behind {
    demand: BrowserCanvasDemand,
    url: String,
    /// The news its title was asked for.
    asked: Option<u64>,
    title: Option<String>,
}

#[derive(Default)]
struct PageWork {
    /// The document of the demanded page has loaded.
    loaded: bool,
    refresh: RefreshSchedule,
    wheel: Option<Wheel>,
    mouse: VecDeque<QueuedMouse>,
    answers: VecDeque<QueuedAnswer>,
    /// Keys and mouse events reach the page in the order they came.
    inputs: u64,
    autofill_offer: Option<AutofillOffer>,
    autofill: Option<PendingFill>,
    keys: VecDeque<QueuedKey>,
    pdf_actions: VecDeque<(BrowserCanvasDemand, PdfPageAction)>,
    reload: Option<QueuedReload>,
    reload_visit: Option<(PagePull, Option<String>)>,
    navigation: Option<Navigation>,
    title: Option<(PagePull, String)>,
    driven: Option<driven::DrivenInput>,
    /// The operation given to the page, until its job ends.
    watched: Option<Arc<driven::Watched>>,
    automation_draw_until: Option<Instant>,
    /// The page went elsewhere, so it loads even if nobody sees it.
    arriving: bool,
    settled: Vec<(u64, PageOperationOutcome)>,
}

struct Host {
    source: Arc<DesktopBrowserPageSource>,
    connector: PageConnector,
}

struct Job {
    demand: Option<BrowserCanvasDemand>,
    task: JoinHandle<io::Result<JobOutcome>>,
}

pub(super) enum JobOutcome {
    Pulled(PullOutcome, Option<(PagePull, Option<String>)>),
    Navigation(PagePull, String),
    Input,
    /// A key, which comes back when the host was busy.
    Key(PageScrollOutcome, Option<Box<QueuedKey>>),
    /// An answer to a page, which comes back when the host was busy.
    Asked(Option<QueuedAnswer>),
    /// Mouse events, which come back when the host was busy.
    Mouse(PageScrollOutcome, Vec<QueuedMouse>),
    Reload(PageScrollOutcome),
    PdfInteraction(PdfInteractionOutcome),
    /// A runtime page operation: its ID, host outcome and whether it was a
    /// history step or reload.
    Driven(u64, PageScrollOutcome, bool),
    /// A semantic page operation's result (snapshot, find, click by id...).
    Answered(u64, PageOperationResult),
    /// What the pages of this host save, with its news they belong to.
    Downloads(
        (u64, u64),
        Vec<SavedByPage>,
        Vec<(u64, BrowserDownloadFile)>,
    ),
    Hidden,
    Released,
    /// The title of a tab behind others.
    Title(BrowserCanvasDemand, Option<String>),
    Retired,
}

pub(super) enum PullOutcome {
    Frame,
    Unchanged,
    Busy,
    Unavailable,
    RetainedPdfUnavailable,
    AdoptionFallback,
}

#[derive(Clone)]
pub(super) struct NavigationFocus {
    pub attachment: u64,
    pub panel: Option<PanelId>,
    pub viewed: BTreeSet<PanelId>,
}

pub(super) struct PagePull {
    demand: BrowserCanvasDemand,
    url: String,
    owner: (DocumentConnectionId, EpochId),
    focus: Option<NavigationFocus>,
}

#[derive(Clone, Copy, Debug)]
enum PullMode {
    Fresh,
    Changed,
    Adopt,
}

enum Navigation {
    Offered(PagePull, String),
    Awaiting(NavigationEdit),
}

enum NavigationStep {
    Continue,
    Wait,
    Adopt(HistoryNavigation),
}

struct NavigationEdit {
    before: PagePull,
    next: u64,
    target: String,
    edit: LocalEditId,
    accepted: bool,
}

impl PagePull {
    fn foreground(&self, focus: Option<&NavigationFocus>) -> bool {
        self.focus
            .as_ref()
            .zip(focus)
            .is_some_and(|(before, current)| {
                before.attachment == current.attachment
                    && before.panel == current.panel
                    && current.viewed.contains(&self.demand.panel)
            })
    }

    fn trace_foreground(&self, focus: Option<&NavigationFocus>) {
        let captured = self.focus.as_ref();
        let matching = captured.zip(focus);
        self.demand.trace(format_args!(
            "navigation foreground captured={} current={} same_attachment={} same_panel={} captured_panel={} current_panel={} captured_target={} current_target={} viewed={}",
            captured.is_some(),
            focus.is_some(),
            matching.is_some_and(|(before, current)| before.attachment == current.attachment),
            matching.is_some_and(|(before, current)| before.panel == current.panel),
            captured.is_some_and(|before| before.panel.is_some()),
            focus.is_some_and(|current| current.panel.is_some()),
            captured.is_some_and(|before| before.panel.as_ref() == Some(&self.demand.panel)),
            focus.is_some_and(|current| current.panel.as_ref() == Some(&self.demand.panel)),
            focus.is_some_and(|current| current.viewed.contains(&self.demand.panel)),
        ));
    }
}

impl NavigationEdit {
    fn tracks(
        &self,
        demand: Option<&BrowserCanvasDemand>,
        focus: Option<&NavigationFocus>,
        agent: bool,
    ) -> bool {
        // The active canvas can clear the prior focus and retire the old
        // surface before measuring the replacement for this submitted edit.
        let visible_handoff =
            self.before
                .focus
                .as_ref()
                .zip(focus)
                .is_some_and(|(before, current)| {
                    before.attachment == current.attachment
                        && current.viewed.contains(&self.before.demand.panel)
                        && current
                            .panel
                            .as_ref()
                            .is_none_or(|panel| panel == &self.before.demand.panel)
                });
        if !agent && !self.before.foreground(focus) && !visible_handoff {
            return false;
        }
        let Some(demand) = demand else {
            // Retiring the old canvas frame precedes measuring the new page.
            return true;
        };
        let before = &self.before.demand;
        demand == before
            || (demand.attachment == before.attachment
                && demand.panel == before.panel
                && demand.tab == before.tab
                && demand.width == before.width
                && demand.height == before.height
                && demand.generation > before.generation
                && demand.navigation == self.next)
    }

    fn confirmation(&self, state: &BrowserPanelState) -> Option<bool> {
        let tab = state
            .tabs
            .iter()
            .find(|tab| tab.id == self.before.demand.tab)?;
        if tab.navigation == self.next && tab.url == self.target {
            Some(true)
        } else if tab.navigation == self.before.demand.navigation && tab.url == self.before.url {
            Some(false)
        } else {
            None
        }
    }

    fn ready_to_adopt(&self, demand: &BrowserCanvasDemand, target_confirmed: bool) -> bool {
        self.accepted && target_confirmed && demand.navigation == self.next
    }
}

struct Wheel {
    demand: BrowserCanvasDemand,
    url: String,
    x: u16,
    y: u16,
    delta_x: i32,
    delta_y: i32,
}

pub(super) struct QueuedMouse {
    demand: BrowserCanvasDemand,
    url: String,
    event: PageMouse,
    order: u64,
}

/// What the person answers to the question to save a login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::native_ui) enum SaveAnswer {
    Save,
    Never,
    NotNow,
}

struct PendingFill {
    field: u64,
    origin: String,
    username: String,
    password: Secret,
}

/// What a person chose for a request of a page.
#[derive(Clone)]
pub(in crate::native_ui) enum PagePicked {
    Reply(PageReply),
    Files(Vec<PathBuf>),
    /// Without a request, and with a place in the page.
    Given(PageFilesUse, (u16, u16), GivenFiles),
}

#[derive(Clone)]
pub(in crate::native_ui) enum GivenFiles {
    Paths(Vec<PathBuf>),
    /// A picture that is no file, with the ending of its kind.
    Picture(String, Arc<Vec<u8>>),
}

impl GivenFiles {
    async fn read(&self, used: PageFilesUse) -> io::Result<Vec<(String, Vec<u8>)>> {
        match self {
            // Until they are dropped, the page only learns of them.
            Self::Paths(paths) if used == PageFilesUse::Over => Ok(paths
                .iter()
                .take(MAX_PAGE_FILES)
                .filter_map(|path| Some((path.file_name()?.to_str()?.to_owned(), Vec::new())))
                .collect()),
            Self::Paths(paths) => read_files(paths).await,
            Self::Picture(ending, bytes) => {
                Ok(vec![(format!("image.{ending}"), bytes.as_ref().clone())])
            }
        }
    }
}

pub(super) struct QueuedAnswer {
    demand: BrowserCanvasDemand,
    id: u64,
    picked: PagePicked,
}

impl QueuedAnswer {
    /// The page may have another size by now.
    fn matches(&self, demand: &BrowserCanvasDemand) -> bool {
        (&self.demand.panel, self.demand.tab, self.demand.navigation)
            == (&demand.panel, demand.tab, demand.navigation)
    }

    async fn send(
        self,
        source: &DesktopBrowserPageSource,
        launch: &PageLaunch,
        frame: &FrameDemand,
    ) -> io::Result<JobOutcome> {
        let answer = |reply| PageAnswer { id: self.id, reply };
        let outcome = match &self.picked {
            PagePicked::Reply(reply) => source.answer(launch, frame, answer(reply.clone())).await?,
            PagePicked::Files(paths) => match read_files(paths).await {
                Ok(files) => source.answer_files(launch, frame, files).await?,
                Err(_) => {
                    source
                        .answer(launch, frame, answer(PageReply::Dismiss))
                        .await?
                }
            },
            PagePicked::Given(used, at, files) => {
                let (used, files) = match files.read(*used).await {
                    Ok(files) => (*used, files),
                    Err(_) => (PageFilesUse::Leave, Vec::new()),
                };
                source.give_files(launch, frame, used, *at, files).await?
            }
        };
        if outcome == PageScrollOutcome::Busy {
            tokio::time::sleep(BUSY_KEY_RETRY).await;
            return Ok(JobOutcome::Asked(Some(self)));
        }
        Ok(JobOutcome::Asked(None))
    }
}

/// The chosen files, never more than a page may get.
async fn read_files(paths: &[PathBuf]) -> io::Result<Vec<(String, Vec<u8>)>> {
    let mut files = Vec::new();
    let mut room = MAX_PAGE_FILES_BYTES;
    for path in paths.iter().take(MAX_PAGE_FILES) {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(io::ErrorKind::InvalidFilename)?;
        let mut bytes = Vec::new();
        let file = tokio::fs::File::open(path).await?;
        file.take(room as u64 + 1).read_to_end(&mut bytes).await?;
        room = room
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::FileTooLarge)?;
        files.push((name.to_owned(), bytes));
    }
    Ok(files)
}

pub(super) struct QueuedKey {
    demand: BrowserCanvasDemand,
    url: String,
    key: PageStroke,
    focus: Arc<BrowserKeyboardFocus>,
    order: u64,
}

struct QueuedReload {
    demand: BrowserCanvasDemand,
    url: String,
    sent: bool,
    step: PageStep,
}

/// What the person asks of a page's load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageStep {
    Reload,
    /// Reload after the host drops its HTTP cache.
    ForceReload,
    Stop,
    Traverse(PageHistoryDirection),
}

impl QueuedKey {
    fn enqueue(self, queue: &mut VecDeque<Self>) {
        if queue.len() < MAX_PENDING_KEYS && self.focus.is_current() {
            queue.push_back(self);
        }
    }

    async fn send(
        mut self,
        source: &DesktopBrowserPageSource,
        launch: &PageLaunch,
        frame: &FrameDemand,
    ) -> io::Result<JobOutcome> {
        if !self.focus.is_current() {
            return Ok(JobOutcome::Key(PageScrollOutcome::Stale, None));
        }
        let outcome = match &mut self.key {
            PageStroke::Typed(key) => source.key(launch, frame, key.clone()).await?,
            PageStroke::Press(press, reply) => {
                let pressed = source.press(launch, frame, (**press).clone()).await;
                let answer = match &pressed {
                    Ok(Err(_)) => None,
                    // The page may have got it before the host failed.
                    Err(_) => Some((PageKeyUse::Unknown, None)),
                    Ok(Ok((used, copied))) => Some((*used, copied.clone())),
                };
                if let Some((used, copied)) = answer
                    && let Some(reply) = reply.take()
                {
                    let _ = reply.send(PagePressed { used, copied });
                }
                match pressed? {
                    Ok(_) => PageScrollOutcome::Applied,
                    Err(outcome) => outcome,
                }
            }
        };
        if outcome == PageScrollOutcome::Busy {
            tokio::time::sleep(BUSY_KEY_RETRY).await;
            return Ok(JobOutcome::Key(outcome, Some(Box::new(self))));
        }
        Ok(JobOutcome::Key(outcome, None))
    }

    /// Puts a key the host was too busy for back in front of later ones.
    fn retry(self, queue: &mut VecDeque<Self>) {
        if self.focus.is_current() {
            queue.push_front(self);
        }
    }

    fn matches(&self, demand: &BrowserCanvasDemand, url: &str) -> bool {
        self.focus.is_current() && &self.demand == demand && self.url == url
    }
}

impl QueuedMouse {
    fn matches(&self, demand: &BrowserCanvasDemand, url: &str) -> bool {
        &self.demand == demand && self.url == url && demand.contains(self.event.x, self.event.y)
    }

    /// Of moves in a row the page only needs the last. Moves also make room
    /// for the presses and releases that must not get lost.
    fn enqueue(self, queue: &mut VecDeque<Self>) {
        if let Some(last) = queue.back_mut()
            && last.event.action == PageMouseAction::Move
            && self.event.action == PageMouseAction::Move
        {
            *last = self;
        } else if queue.len() < MAX_PENDING_MOUSE {
            queue.push_back(self);
        }
    }
}

impl Wheel {
    fn matches(&self, demand: &BrowserCanvasDemand, url: &str) -> bool {
        &self.demand == demand && self.url == url
    }

    fn coalesce(mut self, previous: Option<Self>) -> Option<Self> {
        if let Some(previous) = previous
            && previous.matches(&self.demand, &self.url)
            && (previous.x, previous.y) == (self.x, self.y)
        {
            let sum = |old: i32, new: i32| {
                old.saturating_add(new)
                    .clamp(-MAX_PAGE_SCROLL_DELTA, MAX_PAGE_SCROLL_DELTA)
            };
            self.delta_x = sum(previous.delta_x, self.delta_x);
            self.delta_y = sum(previous.delta_y, self.delta_y);
        }
        (self.delta_x != 0 || self.delta_y != 0).then_some(self)
    }
}

#[derive(Default)]
struct RefreshSchedule {
    demand: Option<BrowserCanvasDemand>,
    due: Option<Instant>,
    changed_only: bool,
    busy_retries: u8,
    suspended: bool,
    /// The news of the page this has looked at.
    seen: u64,
    /// Input and frames take turns, so neither holds up the other.
    input_next: bool,
}

impl RefreshSchedule {
    fn observe(&mut self, demand: Option<&BrowserCanvasDemand>, now: Instant) {
        if self.demand.as_ref() != demand {
            *self = Self {
                demand: demand.cloned(),
                due: demand.map(|_| now),
                ..Self::default()
            };
        }
    }

    fn take_due(&mut self, now: Instant) -> Option<bool> {
        if self.suspended {
            return None;
        }
        self.due.take_if(|instant| *instant <= now)?;
        Some(self.changed_only)
    }

    fn set_drawing(&mut self, drawing: bool, now: Instant) {
        let suspended = !drawing;
        if self.suspended == suspended {
            return;
        }
        self.suspended = suspended;
        self.due = (drawing && self.demand.is_some()).then_some(now);
    }

    /// The page has news since the last look.
    fn note(&mut self, revision: u64, now: Instant) {
        if self.demand.is_some() && std::mem::replace(&mut self.seen, revision) != revision {
            self.due = Some(now);
        }
    }

    fn next_draw(&self) -> Option<Instant> {
        self.due.filter(|_| !self.suspended)
    }

    fn finish(&mut self, demand: &BrowserCanvasDemand, outcome: PullOutcome, now: Instant) -> bool {
        if self.demand.as_ref() != Some(demand) {
            return false;
        }
        self.input_next = true;
        match outcome {
            PullOutcome::Frame => {
                self.changed_only = true;
                self.busy_retries = 0;
            }
            // The host tells when there is more.
            PullOutcome::Unchanged => self.busy_retries = 0,
            PullOutcome::Busy if self.busy_retries < BUSY_RETRY_LIMIT => {
                self.busy_retries += 1;
                self.due = Some(now + BUSY_RETRY);
            }
            PullOutcome::Busy | PullOutcome::Unavailable | PullOutcome::RetainedPdfUnavailable => {
                self.due = None;
                return !self.changed_only;
            }
            PullOutcome::AdoptionFallback => self.request_first_frame(now),
        }
        false
    }

    fn request_first_frame(&mut self, now: Instant) {
        self.changed_only = false;
        self.busy_retries = 0;
        self.due = Some(now);
    }
}

async fn unavailable(
    updates: Option<&mpsc::Sender<BrowserUpdate>>,
    demand: &BrowserCanvasDemand,
    retained_pdf: bool,
) {
    if let Some(updates) = updates {
        let _ = timeout(
            SHOW_DEADLINE,
            updates.send(BrowserUpdate::Unavailable {
                demand: demand.clone(),
                retained_pdf,
            }),
        )
        .await;
    }
}

pub(super) enum Event {
    Dial(LoopbackDial),
    ListenerClosed,
    /// Pages changed; `false` when the host is gone.
    News(bool),
    Finished(io::Result<JobOutcome>),
    RefreshDue,
}

impl PageWork {
    /// An agent used this page just now.
    fn agent_works(&self, now: Instant) -> bool {
        self.driven.is_some() || self.automation_draw_until.is_some_and(|until| now < until)
    }

    fn observe_drawing(&mut self, visible: bool, now: Instant) {
        if self.driven.is_some() {
            self.automation_draw_until = Some(now + AUTOMATION_DRAW_GRACE);
        }
        self.arriving &= !self.refresh.changed_only;
        self.refresh.set_drawing(
            visible || self.arriving || self.automation_draw_until.is_some_and(|until| now < until),
            now,
        );
    }

    fn observe(&mut self, active: Option<(&BrowserCanvasDemand, &str)>, now: Instant) {
        if self.refresh.demand.as_ref() != active.map(|(demand, _)| demand) {
            self.arriving = self.refresh.demand.is_some();
            self.loaded = false;
            let tab = |page: &BrowserCanvasDemand| (page.panel.clone(), page.tab);
            if self.refresh.demand.as_ref().map(tab) != active.map(|(page, _)| tab(page)) {
                self.automation_draw_until = None;
            }
            self.autofill_offer = None;
            self.autofill = None;
        }
        self.refresh.observe(active.map(|(demand, _)| demand), now);
        let Some((demand, url)) = active else {
            self.clear_observations();
            return;
        };
        self.wheel = self.wheel.take().filter(|wheel| wheel.matches(demand, url));
        self.mouse.retain(|event| event.matches(demand, url));
        self.keys.retain(|key| key.matches(demand, url));
        self.answers.retain(|answer| answer.matches(demand));
        self.reload = self
            .reload
            .take()
            .filter(|reload| &reload.demand == demand && reload.url == url);
        self.reload_visit = self
            .reload_visit
            .take()
            .filter(|(page, _)| &page.demand == demand && page.url == url);
        self.title = self
            .title
            .take()
            .filter(|(page, _)| &page.demand == demand && page.url == url);
        if let Some(driven) = self
            .driven
            .take_if(|driven| &driven.demand != demand || driven.url != url)
        {
            self.settled.push((driven.id, PageOperationOutcome::Stale));
        }
    }

    fn clear_observations(&mut self) {
        if let Some(driven) = self.driven.take() {
            self.settled
                .push((driven.id, PageOperationOutcome::NoRenderer));
        }
        self.wheel = None;
        self.mouse.clear();
        self.answers.clear();
        self.keys.clear();
        self.pdf_actions.clear();
        self.autofill_offer = None;
        self.autofill = None;
        self.reload = None;
        self.reload_visit = None;
        self.title = None;
    }

    fn input_job(
        &mut self,
        host: &Host,
        generation: u64,
        now: Instant,
        current: &BrowserCanvasDemand,
        pdf: Option<&Arc<DesktopPdfPreview>>,
    ) -> Option<Job> {
        // A page that asks something may not have drawn yet.
        if let Some(answer) = self.answers.pop_front() {
            let (source, launch) = (Arc::clone(&host.source), host.connector.page_launch());
            let frame = current.frame(generation);
            return Some(Job {
                demand: Some(current.clone()),
                task: tokio::spawn(async move { answer.send(&source, &launch, &frame).await }),
            });
        }
        let launch = host.connector.page_launch();
        let source = Arc::clone(&host.source);
        if let Some(reload) = self.reload.as_mut().filter(|reload| !reload.sent) {
            reload.sent = true;
            let demand = reload.demand.clone();
            let step = reload.step;
            let frame = demand.frame(generation);
            self.wheel = None;
            self.mouse.clear();
            self.keys.clear();
            self.title = None;
            return Some(Job {
                demand: Some(demand),
                task: tokio::spawn(async move {
                    let result = match step {
                        PageStep::Traverse(direction) => {
                            source.traverse(&launch, &frame, direction).await
                        }
                        PageStep::ForceReload => source.force_reload(&launch, &frame).await,
                        PageStep::Reload => source.reload(&launch, &frame).await,
                        PageStep::Stop => source.stop(&launch, &frame).await,
                    };
                    result.map(JobOutcome::Reload)
                }),
            });
        }
        if !self.refresh.changed_only {
            return None;
        }
        self.pdf_actions.retain(|(demand, _)| demand == current);
        if let Some(pdf) = pdf.cloned()
            && let Some((demand, action)) = self.pdf_actions.pop_front()
        {
            let frame = demand.frame(generation);
            return Some(Job {
                demand: Some(demand),
                task: tokio::spawn(async move {
                    source
                        .pdf_interaction(&launch, &frame, &pdf, action)
                        .await
                        .map(JobOutcome::PdfInteraction)
                }),
            });
        }
        if let Some((demand, _, task)) =
            self.driven_job(Arc::clone(&source), launch.clone(), generation)
        {
            return Some(Job {
                demand: Some(demand),
                task: tokio::spawn(task),
            });
        }
        if let Some(fill) = self.autofill.take() {
            let frame = current.frame(generation);
            return Some(Job {
                demand: Some(current.clone()),
                task: tokio::spawn(async move {
                    // A page that no longer holds the field takes nothing.
                    let command = LoginCommand::Fill {
                        field: fill.field,
                        origin: fill.origin,
                        username: fill.username,
                        password: fill.password,
                    };
                    let _ = source.login(&launch, &frame, command).await?;
                    Ok(JobOutcome::Input)
                }),
            });
        }
        if !self.refresh.input_next && self.refresh.due.is_some_and(|due| due <= now) {
            return None;
        }
        self.refresh.input_next = false;
        if let Some(events) = self.next_mouse() {
            let frame = current.frame(generation);
            return Some(Job {
                demand: Some(current.clone()),
                task: tokio::spawn(async move {
                    let batch = events.iter().map(|event| event.event).collect();
                    let outcome = source.mouse(&launch, &frame, batch).await?;
                    if outcome == PageScrollOutcome::Busy {
                        tokio::time::sleep(BUSY_KEY_RETRY).await;
                        return Ok(JobOutcome::Mouse(outcome, events));
                    }
                    Ok(JobOutcome::Mouse(outcome, Vec::new()))
                }),
            });
        }
        if let Some(key) = self.keys.pop_front() {
            let frame = key.demand.frame(generation);
            return Some(Job {
                demand: Some(key.demand.clone()),
                task: tokio::spawn(async move { key.send(&source, &launch, &frame).await }),
            });
        }
        let wheel = self.wheel.take()?;
        let frame = wheel.demand.frame(generation);
        Some(Job {
            demand: Some(wheel.demand),
            task: tokio::spawn(async move {
                source
                    .scroll(
                        &launch,
                        &frame,
                        wheel.x,
                        wheel.y,
                        wheel.delta_x,
                        wheel.delta_y,
                    )
                    .await
                    .map(|_| JobOutcome::Input)
            }),
        })
    }

    /// The mouse events that came before the next key.
    fn next_mouse(&mut self) -> Option<Vec<QueuedMouse>> {
        let key = self.keys.front().map_or(u64::MAX, |key| key.order);
        let ready = self
            .mouse
            .iter()
            .take(MAX_PAGE_MOUSE_EVENTS)
            .take_while(|event| event.order < key)
            .count();
        (ready > 0).then(|| self.mouse.drain(..ready).collect())
    }

    fn navigation_step(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        demand: Option<&BrowserCanvasDemand>,
        focus: Option<&NavigationFocus>,
        normal_step: bool,
    ) -> NavigationStep {
        match self.navigation.take() {
            None => NavigationStep::Continue,
            Some(Navigation::Offered(before, target)) => {
                let rejection = if demand != Some(&before.demand) {
                    Some("page demand changed")
                } else if !self.agent_works(Instant::now()) && !before.foreground(focus) {
                    before.trace_foreground(focus);
                    Some("foreground changed")
                } else if document_owner(connection).as_ref() != Some(&before.owner) {
                    Some("document owner changed")
                } else if confirmed_url(connection, &before.demand).as_deref()
                    != Some(before.url.as_str())
                {
                    Some("confirmed page changed")
                } else if !web_url(&target).is_some_and(|url| url.as_str() == target) {
                    Some("target URL failed validation")
                } else if target == before.url {
                    Some("target URL matches the current page")
                } else {
                    None
                };
                if let Some(reason) = rejection {
                    before
                        .demand
                        .trace(format_args!("navigation offer rejected: {reason}"));
                    return NavigationStep::Continue;
                }
                if !normal_step {
                    self.navigation = Some(Navigation::Offered(before, target));
                    return NavigationStep::Wait;
                }
                let Some(next) = before.demand.navigation.checked_add(1) else {
                    return NavigationStep::Continue;
                };
                let operation = Operation::EditBrowser {
                    id: before.demand.panel.clone(),
                    operation: BrowserTabOperation::Navigate {
                        tab: before.demand.tab,
                        expected_navigation: before.demand.navigation,
                        url: target.clone(),
                    },
                };
                let Ok(edit) =
                    edit_browser_panel(connection.client_mut(), &before.owner.1, operation)
                else {
                    before
                        .demand
                        .trace(format_args!("navigation edit could not be submitted"));
                    return NavigationStep::Continue;
                };
                before
                    .demand
                    .trace(format_args!("navigation edit submitted next={next}"));
                self.navigation = Some(Navigation::Awaiting(NavigationEdit {
                    before,
                    next,
                    target,
                    edit,
                    accepted: false,
                }));
                NavigationStep::Wait
            }
            Some(Navigation::Awaiting(mut navigation)) => {
                let Some(client) = connection.client_mut().filter(|client| {
                    client.repository_connection().as_ref() == Some(&navigation.before.owner)
                }) else {
                    navigation
                        .before
                        .demand
                        .trace(format_args!("navigation edit lost its document owner"));
                    return NavigationStep::Continue;
                };
                let agent = self.agent_works(Instant::now());
                if !navigation.tracks(demand, focus, agent) {
                    navigation.before.trace_foreground(focus);
                    navigation.before.demand.trace(format_args!(
                        "navigation edit withdrawn foreground={} demand_present={}",
                        navigation.before.foreground(focus),
                        demand.is_some(),
                    ));
                    let _ = client.withdraw(navigation.edit);
                    return NavigationStep::Continue;
                }
                let Some(projection) = client.session().core().projection() else {
                    return NavigationStep::Continue;
                };
                let Some(confirmed) = browser_panel(
                    &projection.confirmed().document,
                    &navigation.before.demand.panel,
                )
                .and_then(|panel| navigation.confirmation(&panel)) else {
                    navigation.before.demand.trace(format_args!(
                        "navigation edit no longer matches the confirmed tab"
                    ));
                    let _ = client.withdraw(navigation.edit);
                    return NavigationStep::Continue;
                };
                navigation.accepted |= projection.exact_edit_accepted(navigation.edit);
                if !navigation.accepted
                    && projection
                        .pending()
                        .find(|entry| entry.id == navigation.edit)
                        .is_none_or(|entry| entry.issue.is_some())
                {
                    navigation.before.demand.trace(format_args!(
                        "navigation edit was rejected by the workspace"
                    ));
                    let _ = client.withdraw(navigation.edit);
                    return NavigationStep::Continue;
                }
                if normal_step
                    && demand.is_some_and(|demand| navigation.ready_to_adopt(demand, confirmed))
                {
                    return NavigationStep::Adopt(HistoryNavigation {
                        owner: navigation.before.owner,
                        attachment: navigation.before.demand.attachment,
                        panel: navigation.before.demand.panel,
                        tab: navigation.before.demand.tab,
                        previous_navigation: navigation.before.demand.navigation,
                        url: navigation.target,
                        edit: navigation.edit,
                    });
                }
                self.navigation = Some(Navigation::Awaiting(navigation));
                NavigationStep::Wait
            }
        }
    }
}

impl BrowserPages {
    pub(super) fn has_pdf(&self) -> bool {
        self.pdf.is_some()
    }

    pub(super) fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    pub(super) async fn open_pdf(
        &mut self,
        workspaces: &DesktopWorkspaces,
        connection: &mut DesktopWorkspaceConnection,
        path: FilePath,
        observed: FileSourcePage,
    ) -> io::Result<()> {
        self.ensure_host(workspaces, connection).await?;
        let launch = self
            .host
            .as_ref()
            .expect("browser host prepared")
            .connector
            .page_launch();
        let previous = self.pdf.take();
        self.clear_pdf_demand();
        for work in self.pages.values_mut() {
            let _ = work.navigation_step(connection, None, None, false);
        }
        self.pages.clear();
        match workspaces
            .open_listed_workspace_pdf_for_page(connection, &launch, path, observed)
            .await
        {
            Ok(preview) => {
                self.pdf = Some(Arc::new(preview));
                Ok(())
            }
            Err(error) => {
                if let Some(previous) = previous {
                    let _ = workspaces.close_workspace_pdf(connection, &previous).await;
                }
                Err(error)
            }
        }
    }

    pub(super) async fn close_pdf(
        &mut self,
        workspaces: &DesktopWorkspaces,
        connection: &DesktopWorkspaceConnection,
    ) -> io::Result<()> {
        let Some(preview) = self.pdf.take() else {
            return Ok(());
        };
        self.clear_pdf_demand();
        workspaces.close_workspace_pdf(connection, &preview).await
    }

    fn clear_pdf_demand(&mut self) {
        if let Some(demand) = self.pdf_demand.take() {
            self.pages.remove(&demand.panel);
        }
    }

    /// Starts the window's browser host if it has none. The future holds
    /// nothing of the connection, which lets it run in a kept workspace.
    fn ensure_host<'a>(
        &'a mut self,
        workspaces: &dyn PageSources,
        connection: &DesktopWorkspaceConnection,
    ) -> impl Future<Output = io::Result<()>> + use<'a> {
        let prepared = match &self.host {
            Some(host) => host
                .source
                .matches(connection)
                .then_some(None)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotConnected, "browser attachment changed")
                }),
            None => workspaces
                .browser_page_source(connection)
                .and_then(|source| {
                    source.map(Some).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::Unsupported,
                            "browser renderer is unavailable",
                        )
                    })
                }),
        };
        async move {
            let Some(source) = prepared? else {
                return Ok(());
            };
            let generation = self
                .generation
                .checked_add(1)
                .ok_or_else(|| io::Error::other("browser host generation exhausted"))?;
            let connector = source.page_connector().await?;
            self.host = Some(Host { source, connector });
            self.generation = generation;
            Ok(())
        }
    }

    pub(super) fn track_history(&mut self, navigation: HistoryNavigation) {
        self.history.track(navigation);
    }

    pub(super) fn reload(
        &mut self,
        connection: &DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        step: PageStep,
    ) {
        if self.pdf.is_some() || current != Some(&demand) {
            return;
        }
        // A page that never arrives can be stopped and loaded again.
        let Some(url) = confirmed_url(connection, &demand) else {
            return;
        };
        if let Some(work) = self.pages.get_mut(&demand.panel)
            && work.navigation.is_none()
            && work.refresh.demand.as_ref() == Some(&demand)
            && (work.refresh.changed_only || !matches!(step, PageStep::Traverse(_)))
        {
            work.reload = Some(QueuedReload {
                demand,
                url,
                sent: false,
                step,
            });
        }
    }

    pub(super) fn mouse(
        &mut self,
        connection: &DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        event: PageMouse,
    ) {
        if self.pdf.is_some() || !demand.contains(event.x, event.y) {
            return;
        }
        let Some(url) = self.input_url(connection, current, &demand) else {
            return;
        };
        if matches!(event.action, PageMouseAction::Down(_)) {
            self.taken_over(&demand.panel);
        }
        if let Some(work) = self.pages.get_mut(&demand.panel) {
            if matches!(event.action, PageMouseAction::Down(_)) {
                work.autofill_offer = None;
                work.autofill = None;
            }
            work.inputs += 1;
            QueuedMouse {
                demand,
                url,
                event,
                order: work.inputs,
            }
            .enqueue(&mut work.mouse);
        }
    }

    /// Offers the saved logins of the origin of `field`, if the page still
    /// shows where it asked from.
    pub(super) async fn login_field(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        field: PageLogin,
        updates: Option<&mpsc::Sender<BrowserUpdate>>,
    ) {
        // A password leaves the runtime only for a client on its machine.
        if self.pdf.is_some()
            || !matches!(connection, DesktopWorkspaceConnection::Local(_))
            || self.input_url(connection, current, &demand).is_none()
        {
            return;
        }
        let owner = document_owner(connection);
        let Some(client) = connection.client_mut() else {
            return;
        };
        let Ok(Ok(logins)) = timeout(
            PASSWORD_RPC_DEADLINE,
            client.browser_password_lookup(field.origin.clone()),
        )
        .await
        else {
            return;
        };
        if document_owner(connection) != owner
            || self.input_url(connection, current, &demand).is_none()
        {
            return;
        }
        let (Some(offer), Some(work)) = (
            AutofillOffer::admitted(field, logins),
            self.pages.get_mut(&demand.panel),
        ) else {
            return;
        };
        work.autofill_offer = Some(offer.clone());
        if let Some(updates) = updates {
            let _ = updates
                .send(BrowserUpdate::Autofill { demand, offer })
                .await;
        }
    }

    /// The page of `panel` sent off a login. Asks whether to save it, saves
    /// it at once if an agent sent it, and otherwise does nothing.
    pub(super) async fn submitted(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        login: PageSubmitted,
        updates: Option<&mpsc::Sender<BrowserUpdate>>,
    ) {
        // A password goes to the runtime only from a client on its machine.
        if !matches!(connection, DesktopWorkspaceConnection::Local(_)) || self.save.is_some() {
            return;
        }
        let draft = LoginDraft {
            origin: login.origin.clone(),
            username: login.username.clone(),
            password: login.password.0.clone(),
            username_element: login.username_element.clone(),
            password_element: login.password_element.clone(),
        };
        let Some(client) = connection.client_mut() else {
            return;
        };
        let Ok(Ok(offer)) = timeout(
            PASSWORD_RPC_DEADLINE,
            client.browser_password_offer(draft.clone()),
        )
        .await
        else {
            return;
        };
        let verb = match offer {
            SaveOffer::Nothing => return,
            SaveOffer::Create => "Save the password",
            SaveOffer::Update => "Update the saved password",
        };
        if login.agent {
            let _ = timeout(PASSWORD_RPC_DEADLINE, client.save_browser_password(draft)).await;
            return;
        }
        let Some(updates) = updates else { return };
        let site = url::Url::parse(&login.origin)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| login.origin.clone());
        let who = if login.username.is_empty() {
            "No username"
        } else {
            &login.username
        };
        let question = format!("{verb} for {site} ({who})?");
        self.save = Some((login.sequence, draft));
        let sequence = login.sequence;
        let _ = updates
            .send(BrowserUpdate::SaveQuestion { sequence, question })
            .await;
    }

    pub(super) async fn answer_save(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        sequence: u64,
        answer: SaveAnswer,
    ) {
        let Some((_, draft)) = self.save.take_if(|save| save.0 == sequence) else {
            return;
        };
        let Some(client) = connection.client_mut() else {
            return;
        };
        match answer {
            SaveAnswer::Save => {
                let _ = timeout(PASSWORD_RPC_DEADLINE, client.save_browser_password(draft)).await;
            }
            SaveAnswer::Never => {
                let url = draft.origin.clone();
                let _ = timeout(
                    PASSWORD_RPC_DEADLINE,
                    client.never_save_browser_password(url),
                )
                .await;
            }
            SaveAnswer::NotNow => {}
        }
    }

    /// The person chose `login` for the field that asked. The password goes
    /// from the runtime to that field and nowhere else.
    pub(super) async fn autofill(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        asked: u64,
        login: SavedLogin,
    ) {
        if self.pdf.is_some()
            || !matches!(connection, DesktopWorkspaceConnection::Local(_))
            || self.input_url(connection, current, &demand).is_none()
        {
            return;
        }
        let Some(offer) = self.pages.get_mut(&demand.panel).and_then(|work| {
            work.autofill_offer
                .take_if(|offer| offer.page.asked == asked && offer.logins.contains(&login))
        }) else {
            return;
        };
        let owner = document_owner(connection);
        let Some(client) = connection.client_mut() else {
            return;
        };
        let Ok(Ok(Some(password))) = timeout(
            PASSWORD_RPC_DEADLINE,
            client.browser_password_for_fill(&login),
        )
        .await
        else {
            return;
        };
        if document_owner(connection) != owner
            || self.input_url(connection, current, &demand).is_none()
        {
            return;
        }
        if let Some(work) = self.pages.get_mut(&demand.panel) {
            work.autofill = Some(PendingFill {
                field: offer.page.field,
                origin: login.origin,
                username: login.username,
                password: Secret(password.password),
            });
        }
    }

    pub(super) fn pdf_action(
        &mut self,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        action: PdfPageAction,
    ) {
        if self.pdf.is_none()
            || current != Some(&demand)
            || self.pdf_demand.as_ref() != Some(&demand)
        {
            return;
        }
        if let Some(work) = self.pages.get_mut(&demand.panel)
            && work.pdf_actions.len() < 4
        {
            work.pdf_actions.push_back((demand, action));
        }
    }

    pub(super) fn key(
        &mut self,
        connection: &DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        key: PageStroke,
        focus: Arc<BrowserKeyboardFocus>,
    ) {
        if !match &key {
            PageStroke::Typed(PageKey::Text(text)) => valid_page_key_text(text),
            PageStroke::Typed(_) => true,
            PageStroke::Press(press, _) => press.valid(),
        } {
            return;
        }
        let Some(url) = self.input_url(connection, current, &demand) else {
            return;
        };
        self.taken_over(&demand.panel);
        if let Some(work) = self.pages.get_mut(&demand.panel) {
            work.inputs += 1;
            QueuedKey {
                demand,
                url,
                key,
                focus,
                order: work.inputs,
            }
            .enqueue(&mut work.keys);
        }
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) fn scroll(
        &mut self,
        connection: &DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: BrowserCanvasDemand,
        x: u16,
        y: u16,
        delta_x: i32,
        delta_y: i32,
    ) {
        let limit = -MAX_PAGE_SCROLL_DELTA..=MAX_PAGE_SCROLL_DELTA;
        if !demand.contains(x, y)
            || (delta_x == 0 && delta_y == 0)
            || !limit.contains(&delta_x)
            || !limit.contains(&delta_y)
        {
            return;
        }
        let Some(url) = self.input_url(connection, current, &demand) else {
            return;
        };
        if let Some(work) = self.pages.get_mut(&demand.panel)
            && work.refresh.changed_only
        {
            let wheel = Wheel {
                demand,
                url,
                x,
                y,
                delta_x,
                delta_y,
            };
            work.wheel = wheel.coalesce(work.wheel.take());
        }
    }

    /// The tab that opens next in `panel` shows the page `id`.
    pub(super) fn expect(
        &mut self,
        connection: &DesktopWorkspaceConnection,
        panel: &PanelId,
        url: &str,
        id: u64,
    ) {
        let newest = connection
            .client()
            .and_then(|client| client.session().core().projection())
            .and_then(|projection| browser_panel(projection.visible(), panel))
            .and_then(|state| state.tabs.iter().map(|tab| tab.id).max());
        let Some(after) = newest else {
            return;
        };
        if self.arriving.len() == MAX_ARRIVING_PAGES {
            self.arriving.pop_front();
        }
        self.arriving.push_back(ArrivingPage {
            panel: panel.clone(),
            after,
            url: url.to_owned(),
            id,
        });
    }

    pub(super) fn answer(&mut self, demand: BrowserCanvasDemand, id: u64, picked: PagePicked) {
        if let Some(work) = self.pages.get_mut(&demand.panel) {
            // The page only needs the last place of a drag. It needs that one
            // before the drop, to say whether it takes the files there.
            if matches!(
                picked,
                PagePicked::Given(PageFilesUse::Over | PageFilesUse::Leave, ..)
            ) && let Some(QueuedAnswer { picked: last, .. }) = work.answers.back()
                && matches!(last, PagePicked::Given(PageFilesUse::Over, ..))
            {
                work.answers.pop_back();
            }
            if work.answers.len() >= MAX_PENDING_ANSWERS {
                return;
            }
            work.answers.push_back(QueuedAnswer { demand, id, picked });
        }
    }

    fn input_url(
        &self,
        connection: &DesktopWorkspaceConnection,
        current: Option<&BrowserCanvasDemand>,
        demand: &BrowserCanvasDemand,
    ) -> Option<String> {
        let work = self.pages.get(&demand.panel)?;
        if work.navigation.is_some()
            || work.reload.is_some()
            || current != Some(demand)
            || work.refresh.demand.as_ref() != Some(demand)
            || !self
                .host
                .as_ref()
                .is_some_and(|host| host.source.matches(connection))
        {
            return None;
        }
        if self.pdf_demand.as_ref() == Some(demand) {
            return self
                .pdf
                .as_ref()
                .map(|preview| preview.origin().as_str().to_owned());
        }
        confirmed_url(connection, demand)
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) async fn reconcile(
        &mut self,
        workspaces: &dyn PageSources,
        connection: &mut DesktopWorkspaceConnection,
        demands: &[BrowserCanvasDemand],
        visible: &BTreeSet<PanelId>,
        pdf_demand: Option<&BrowserCanvasDemand>,
        frames: Option<&mpsc::Sender<BrowserUpdate>>,
        normal_step: bool,
        focus: Option<NavigationFocus>,
    ) {
        if self
            .host
            .as_ref()
            .is_some_and(|host| !host.source.matches(connection))
        {
            self.retire(connection);
            self.pages.clear();
        }

        // PDF retains the implicit, exclusive WebView even before its visible
        // surface has a measured viewport.
        let focus = focus.filter(|_| self.pdf.is_none());
        let pdf_demand = pdf_demand
            .filter(|demand| frames.is_some() && self.pdf.is_some() && valid_dimensions(demand));
        self.pdf_demand = pdf_demand.cloned();
        let demands = &self.wake(connection, demands)[..];
        let mut active = Vec::new();
        if frames.is_some() {
            if let Some(preview) = &self.pdf {
                if let Some(demand) = pdf_demand {
                    active.push((demand, preview.origin().as_str().to_owned()));
                }
            } else {
                // Older hosts have one page. Query the running host after
                // the first frame job before giving another panel a turn.
                let limit = if self.supports_slots == Some(true) {
                    MAX_RETAINED_PAGE_SLOTS
                } else {
                    1
                };
                let visible_first = |demand: &&BrowserCanvasDemand| visible.contains(&demand.panel);
                for demand in demands
                    .iter()
                    .filter(visible_first)
                    .chain(demands.iter().filter(|demand| !visible_first(demand)))
                {
                    if active.len() == limit {
                        break;
                    }
                    if !active.iter().any(|(page, _)| page.panel == demand.panel)
                        && let Some(url) = confirmed_url(connection, demand)
                    {
                        active.push((demand, url));
                    }
                }
            }
        }

        let now = Instant::now();
        for (demand, _) in &active {
            self.pages.entry(demand.panel.clone()).or_default();
        }
        let reports = &mut self.reports;
        self.pages.retain(|panel, work| {
            let active = active.iter().find(|(demand, _)| &demand.panel == panel);
            let _ = work.navigation_step(
                connection,
                active.map(|(demand, _)| *demand),
                focus.as_ref(),
                false,
            );
            work.observe(active.map(|(demand, url)| (*demand, url.as_str())), now);
            reports.append(&mut work.settled);
            active.is_some() || work.navigation.is_some()
        });
        self.observe_behind(connection, &active);
        self.route_operations(connection, &active).await;
        for (demand, _) in &active {
            // A page an operation waits for is drawn until it has it.
            let drawing = pdf_demand.is_some()
                || visible.contains(&demand.panel)
                || self
                    .held
                    .iter()
                    .any(|(held, _)| held.page.panel == demand.panel);
            let at = (demand.tab, demand.navigation);
            let moved = self.went.insert(demand.panel.clone(), at);
            let work = self
                .pages
                .get_mut(&demand.panel)
                .expect("observed page work");
            // Also when nobody sees it: the window may have let go of the page
            // before in between, as it does for a new address.
            work.arriving |= moved.is_some_and(|before| before != at);
            work.observe_drawing(drawing, now);
        }
        if let Some(client) = connection.client() {
            if self.history.pending_panel().is_none()
                && let Some((page, title)) = active
                    .iter()
                    .find_map(|(demand, _)| self.pages.get_mut(&demand.panel)?.reload_visit.take())
            {
                self.history
                    .track_loaded_reload(page.owner, &page.demand, &page.url);
                self.history.loaded(client, &page.demand, &page.url, title);
            }
            let observation = if let Some(panel) = self.history.pending_panel() {
                self.pages.get_mut(panel).and_then(|work| work.title.take())
            } else if self.history.can_report_another_title() {
                active
                    .iter()
                    .find_map(|(demand, _)| self.pages.get_mut(&demand.panel)?.title.take())
            } else {
                None
            };
            if let Some((page, title)) = observation {
                self.history
                    .loaded(client, &page.demand, &page.url, Some(title));
            } else if self.history.can_report_another_title()
                && let Some(page) = self.behind.iter_mut().find(|page| page.title.is_some())
            {
                let title = page.title.take();
                self.history.loaded(client, &page.demand, &page.url, title);
            }
        }
        let history_panel = self.history.pending_panel().or(self.history.title_panel());
        let history_demand_in_front = history_panel.and_then(|panel| {
            active
                .iter()
                .find_map(|(demand, _)| (&demand.panel == panel).then_some(*demand))
        });
        let behind = self.history.title_demand().and_then(|demand| {
            let mut behind = self.behind.iter().map(|page| &page.demand);
            behind.find(|page| self.history.pending_panel().is_none() && *page == demand)
        });
        let history_demand = behind.cloned();
        let history_demand = history_demand.as_ref().or(history_demand_in_front);
        self.history
            .reconcile(connection.client_mut(), history_demand, focus.as_ref());

        let Some(frames) = frames.filter(|_| normal_step && self.job.is_none()) else {
            return;
        };
        if let Some(job) = self
            .hide_job(&active)
            .or_else(|| self.downloads_job())
            .or_else(|| self.title_job())
            .or_else(|| self.release_job(connection))
        {
            self.job = Some(job);
            return;
        }
        let start = schedule_start(&active, self.last_scheduled.as_ref());
        for (demand, url) in active.iter().cycle().skip(start).take(active.len()) {
            let work = self
                .pages
                .get_mut(&demand.panel)
                .expect("observed page work");
            let mode = match work.navigation_step(connection, Some(*demand), focus.as_ref(), true) {
                NavigationStep::Wait => continue,
                NavigationStep::Adopt(visit) => {
                    self.history.track(visit);
                    work.refresh.due = None;
                    PullMode::Adopt
                }
                NavigationStep::Continue => {
                    let driving = work.driven.as_ref().map(|driven| driven.id);
                    if let Some(host) = &self.host
                        && let Some(job) =
                            work.input_job(host, self.generation, now, demand, self.pdf.as_ref())
                    {
                        self.driving = driving.filter(|_| work.driven.is_none());
                        self.last_scheduled = Some(demand.panel.clone());
                        self.job = Some(job);
                        return;
                    }
                    match work.refresh.take_due(now) {
                        Some(true) => PullMode::Changed,
                        Some(false) => PullMode::Fresh,
                        None => {
                            if !work.refresh.changed_only && work.refresh.due.is_none() {
                                work.mouse.clear();
                                work.keys.clear();
                                if let Some(driven) = work.driven.take() {
                                    self.reports
                                        .push((driven.id, PageOperationOutcome::NoRenderer));
                                }
                            }
                            continue;
                        }
                    }
                }
            };
            self.last_scheduled = Some(demand.panel.clone());
            let Some(owner) = document_owner(connection) else {
                return;
            };
            if self.ensure_host(workspaces, connection).await.is_err() {
                unavailable(Some(frames), demand, false).await;
                return;
            }
            let host = self.host.as_ref().expect("connected browser host");
            let launch = host.connector.page_launch();
            let source = Arc::clone(&host.source);
            let frames = frames.clone();
            let demand = (*demand).clone();
            let frame = demand.frame(self.generation);
            let pdf = pdf_demand.and_then(|_| self.pdf.clone());
            let url = url.clone();
            let headless = self.is_woken(&demand);
            let zoom = confirmed_zoom(connection, &demand);
            // The page is laid out at this scale and drawn at the
            // frame's size.
            let setup = PageSetup {
                scale: page_scale(demand.scale, zoom),
                opened: self
                    .arriving
                    .iter()
                    .find(|page| page.is_for(&demand, &url))
                    .map(|page| page.id),
            };
            if pdf.is_none() {
                self.drawn
                    .insert((demand.panel.clone(), demand.tab), demand.clone());
            }
            self.job = Some(Job {
                demand: Some(demand.clone()),
                task: tokio::spawn(async move {
                    let page = PagePull {
                        demand,
                        url,
                        owner,
                        focus,
                    };
                    let frames = (frames, headless);
                    pull(source, launch, frame, page, frames, mode, pdf, setup).await
                }),
            });
            return;
        }
    }

    pub(super) async fn wait(&mut self) -> Event {
        let due = if self.job.is_none() {
            self.pages
                .values()
                .filter(|work| work.navigation.is_none())
                .filter_map(|work| work.refresh.next_draw())
                .chain(self.automated.values().copied())
                .chain(self.held.iter().map(|(_, until)| *until))
                .chain(self.host.is_some().then_some(self.release.due))
                .min()
        } else {
            None
        };
        tokio::select! {
            dial = async {
                // A window showing a PDF leaves dials to the other windows
                // sharing the profile connector.
                match &mut self.host {
                    Some(host) if self.pdf.is_none() => host.connector.next_request().await,
                    _ => pending().await,
                }
            } => match dial {
                Some(dial) => Event::Dial(dial),
                None => Event::ListenerClosed,
            },
            result = async {
                match &mut self.job {
                    Some(job) => (&mut job.task).await.map_err(io::Error::other).and_then(|result| result),
                    None => pending().await,
                }
            } => Event::Finished(result),
            alive = async {
                match &mut self.news {
                    Some(news) => news.changed().await,
                    None => pending().await,
                }
            } => Event::News(alive),
            () = async {
                match due {
                    Some(due) => sleep_until(due).await,
                    None => pending().await,
                }
            } => Event::RefreshDue,
        }
    }

    pub(super) async fn service(
        &mut self,
        event: Event,
        connection: &mut DesktopWorkspaceConnection,
        updates: Option<&mpsc::Sender<BrowserUpdate>>,
        current: &[BrowserCanvasDemand],
        current_pdf: Option<&BrowserCanvasDemand>,
    ) {
        let current = &[current, &self.woken].concat()[..];
        match event {
            Event::Dial(dial) => {
                if self.pdf.is_none()
                    && self
                        .host
                        .as_ref()
                        .is_some_and(|host| host.source.matches(connection))
                    && let Some(client) = connection.client_mut()
                {
                    client.authorize_browser_loopback(dial).await;
                }
            }
            Event::ListenerClosed => {
                if let Some(demand) = self.job.as_ref().and_then(|job| job.demand.clone())
                    && self.is_current(&demand, current, current_pdf)
                    && self.finish_refresh(&demand, PullOutcome::Unavailable)
                {
                    unavailable(updates, &demand, false).await;
                }
                self.retire(connection);
            }
            Event::Finished(result) => {
                let job = self.job.take().expect("finished browser job");
                if let Some(id) = self.driving.take()
                    && !matches!(
                        result,
                        Ok(JobOutcome::Driven(..) | JobOutcome::Answered(..))
                    )
                {
                    self.reports.push((id, PageOperationOutcome::NoRenderer));
                }
                if result.is_ok()
                    && self.supports_slots.is_none()
                    && let Some(host) = &self.host
                    && host.source.matches(connection)
                {
                    self.supports_slots = host
                        .source
                        .supports_page_slots(&host.connector.page_launch())
                        .await
                        .ok()
                        .flatten();
                }
                if result.is_ok()
                    && self.news.is_none()
                    && let Some(host) = &self.host
                {
                    self.news = host
                        .source
                        .news(&host.connector.page_launch())
                        .await
                        .ok()
                        .flatten();
                    self.note_news();
                }
                let demand = job
                    .demand
                    .as_ref()
                    .filter(|demand| self.is_current(demand, current, current_pdf));
                match result {
                    Ok(JobOutcome::Pulled(outcome, loaded)) => {
                        if let Some((page, _)) = &loaded
                            && let Some(work) = self.pages.get_mut(&page.demand.panel)
                            && work.refresh.demand.as_ref() == Some(&page.demand)
                        {
                            work.loaded = true;
                        }
                        if let Some((page, title)) = loaded
                            && demand == Some(&page.demand)
                            && self
                                .host
                                .as_ref()
                                .is_some_and(|host| host.source.matches(connection))
                            && document_owner(connection).as_ref() == Some(&page.owner)
                            && confirmed_url(connection, &page.demand).as_deref()
                                == Some(page.url.as_str())
                            && let Some(client) = connection.client()
                        {
                            if let Some(work) = self.pages.get_mut(&page.demand.panel)
                                && work.reload.as_ref().is_some_and(|reload| {
                                    reload.sent && !matches!(reload.step, PageStep::Traverse(_))
                                })
                            {
                                work.reload_visit = Some((page, title));
                            } else if self.history.pending_panel() == Some(&page.demand.panel) {
                                self.history.loaded(client, &page.demand, &page.url, title);
                            } else if let Some(title) = title
                                && let Some(work) = self.pages.get_mut(&page.demand.panel)
                            {
                                work.title = Some((page, title));
                            }
                        }
                        if let Some(demand) = demand {
                            if !matches!(outcome, PullOutcome::Busy)
                                && let Some(url) = confirmed_url(connection, demand)
                            {
                                self.arriving.retain(|page| !page.is_for(demand, &url));
                            }
                            let retained_pdf = self.pdf.is_some()
                                && current_pdf == Some(demand)
                                && matches!(
                                    &outcome,
                                    PullOutcome::Busy | PullOutcome::RetainedPdfUnavailable
                                );
                            if self.finish_refresh(demand, outcome) {
                                unavailable(updates, demand, retained_pdf).await;
                            }
                        }
                    }
                    Ok(JobOutcome::Navigation(before, target)) => {
                        if demand == Some(&before.demand)
                            && let Some(work) = self.pages.get_mut(&before.demand.panel)
                        {
                            if self.history.title_panel() == Some(&before.demand.panel) {
                                self.history.retire_title();
                            }
                            work.refresh.due = None;
                            work.clear_observations();
                            work.navigation = Some(Navigation::Offered(before, target));
                        } else {
                            before.demand.trace(format_args!(
                                "navigation offer arrived for a retired demand"
                            ));
                        }
                    }
                    Ok(JobOutcome::Key(PageScrollOutcome::Busy, Some(key))) => {
                        if let Some(demand) = demand
                            && let Some(work) = self.pages.get_mut(&demand.panel)
                            && work.reload.is_none()
                            && work.navigation.is_none()
                        {
                            key.retry(&mut work.keys);
                        }
                    }
                    Ok(JobOutcome::Asked(busy)) => {
                        if let Some(demand) = demand
                            && let Some(work) = self.pages.get_mut(&demand.panel)
                        {
                            if let Some(answer) = busy {
                                work.answers.push_front(answer);
                            }
                            work.refresh.due = Some(Instant::now());
                        }
                    }
                    Ok(JobOutcome::Mouse(PageScrollOutcome::Busy, events)) => {
                        if let Some(demand) = demand
                            && let Some(work) = self.pages.get_mut(&demand.panel)
                            && work.reload.is_none()
                            && work.navigation.is_none()
                        {
                            for event in events.into_iter().rev() {
                                work.mouse.push_front(event);
                            }
                        }
                    }
                    Ok(JobOutcome::Reload(outcome)) => {
                        if let Some(demand) = demand
                            && let Some(work) = self.pages.get_mut(&demand.panel)
                            && let Some(reload) = work.reload.as_ref()
                            && reload.sent
                        {
                            if reload.step == PageStep::Stop {
                                work.reload = None;
                                work.refresh.due = Some(Instant::now());
                            } else if outcome == PageScrollOutcome::Applied {
                                work.refresh.request_first_frame(Instant::now());
                            } else {
                                work.reload = None;
                            }
                        }
                    }
                    Ok(JobOutcome::PdfInteraction(outcome)) => {
                        if let Some(demand) = demand.filter(|demand| Some(*demand) == current_pdf) {
                            if let Some(work) = self.pages.get_mut(&demand.panel) {
                                work.refresh.due = Some(Instant::now());
                            }
                            if let Some(updates) = updates {
                                let _ = updates
                                    .send(BrowserUpdate::PdfInteraction {
                                        demand: demand.clone(),
                                        outcome,
                                    })
                                    .await;
                            }
                        }
                    }
                    Err(_) => {
                        if let Some(demand) = demand
                            && self.finish_refresh(demand, PullOutcome::Unavailable)
                        {
                            unavailable(updates, demand, false).await;
                        }
                        self.retire(connection);
                    }
                    Ok(JobOutcome::Driven(id, outcome, navigates)) => {
                        if outcome == PageScrollOutcome::Applied && !navigates {
                            self.show_agent(demand, updates).await;
                        }
                        self.reports.push((id, driven::report(outcome)));
                        if let Some(demand) = demand
                            && let Some(work) = self.pages.get_mut(&demand.panel)
                        {
                            let applied = outcome == PageScrollOutcome::Applied;
                            if !navigates {
                                if applied {
                                    work.refresh.due = Some(Instant::now());
                                }
                            } else if work.reload.as_ref().is_some_and(|reload| reload.sent) {
                                if applied {
                                    work.refresh.request_first_frame(Instant::now());
                                } else {
                                    work.reload = None;
                                }
                            }
                        }
                    }
                    Ok(JobOutcome::Answered(id, result)) => {
                        if matches!(result, PageOperationResult::Done { .. }) {
                            self.show_agent(demand, updates).await;
                        }
                        self.answers.push((id, result));
                        // A click, fill or selection may change the page.
                        if let Some(demand) = demand
                            && let Some(work) = self.pages.get_mut(&demand.panel)
                        {
                            work.refresh.due = Some(Instant::now());
                        }
                    }
                    Ok(JobOutcome::Title(demand, title)) => {
                        if let Some(page) =
                            self.behind.iter_mut().find(|page| page.demand == demand)
                        {
                            page.title = title;
                        }
                    }
                    Ok(JobOutcome::Downloads(news, saved, finished)) => {
                        self.note_downloads(news, saved);
                        self.finished_downloads
                            .extend(finished.into_iter().map(|(id, file)| ((news.0, id), file)));
                    }
                    Ok(
                        JobOutcome::Input
                        | JobOutcome::Key(..)
                        | JobOutcome::Mouse(..)
                        | JobOutcome::Hidden
                        | JobOutcome::Released
                        | JobOutcome::Retired,
                    ) => {}
                }
            }
            Event::News(true) => self.note_news(),
            Event::News(false) => {
                self.news = None;
                self.lose_downloads();
                let now = Instant::now();
                for work in self.pages.values_mut() {
                    work.refresh.request_first_frame(now);
                }
            }
            Event::RefreshDue => {}
        }
        self.flush_reports(connection);
    }

    /// Pages with news are due.
    fn note_news(&mut self) {
        let Some(news) = &self.news else { return };
        let now = Instant::now();
        for work in self.pages.values_mut() {
            if let Some(demand) = &work.refresh.demand {
                let revision = news.revision(&demand.panel, demand.tab);
                work.refresh.note(revision, now);
            }
        }
    }

    /// Asks for the title of a page behind others once it has news.
    fn title_job(&mut self) -> Option<Job> {
        let (host, news) = (self.host.as_ref()?, self.news.as_ref()?);
        let (page, revision) = self.behind.iter_mut().find_map(|page| {
            let revision = news.revision(&page.demand.panel, page.demand.tab);
            (page.asked != Some(revision)).then_some((page, revision))
        })?;
        page.asked = Some(revision);
        let demand = page.demand.clone();
        let (source, launch) = (Arc::clone(&host.source), host.connector.page_launch());
        Some(Job {
            demand: None,
            task: tokio::spawn(async move {
                let title = source.title(&launch, &demand.panel, demand.tab).await?;
                Ok(JobOutcome::Title(demand, title))
            }),
        })
    }

    /// Forgets tabs that came to the front, went elsewhere or are closed.
    fn observe_behind(
        &mut self,
        connection: &DesktopWorkspaceConnection,
        active: &[(&BrowserCanvasDemand, String)],
    ) {
        let now = Instant::now();
        for (page, demand) in &self.drawn {
            if !self.behind.iter().any(|known| known.demand == *demand) {
                self.behind.push(Behind {
                    demand: demand.clone(),
                    url: String::new(),
                    asked: None,
                    title: None,
                });
            }
            if tab_url(connection, demand).is_none() {
                self.automated.remove(page);
            }
        }
        self.automated.retain(|_, until| now < *until);
        self.behind.retain_mut(|page| {
            let front = active.iter().any(|(demand, _)| {
                demand.panel == page.demand.panel && demand.tab == page.demand.tab
            });
            let url = tab_url(connection, &page.demand).filter(|_| !front);
            page.url = url.unwrap_or_default();
            !page.url.is_empty()
        });
    }

    pub(super) fn downloads(&self) -> &[LocalDownload] {
        &self.downloads
    }

    pub(super) fn take_finished_downloads(&mut self) -> Vec<((u64, u64), BrowserDownloadFile)> {
        std::mem::take(&mut self.finished_downloads)
    }

    pub(super) fn cancel_download(&mut self, key: (u64, u64)) {
        self.cancelled_downloads.push(key);
    }

    /// Asks the host for its downloads once they changed.
    fn downloads_job(&mut self) -> Option<Job> {
        let (host, news) = (self.host.as_ref()?, self.news.as_ref()?.downloads());
        let cancel: Vec<_> = std::mem::take(&mut self.cancelled_downloads)
            .into_iter()
            .filter_map(|(host, id)| (host == news.0).then_some(id))
            .collect();
        if cancel.is_empty() && (news.1 == 0 || self.downloads_seen == news) {
            return None;
        }
        let (source, launch) = (Arc::clone(&host.source), host.connector.page_launch());
        Some(Job {
            demand: None,
            task: tokio::spawn(async move {
                let downloads = source.downloads(&launch, &cancel).await?;
                let mut finished = Vec::new();
                for SavedByPage { download, .. } in downloads.iter().filter(|one| one.ends_here) {
                    // A larger one stays on this device only.
                    if let Ok(file) = std::fs::File::open(&download.path)
                        && let Ok(file) = prepare_browser_download_file(
                            file,
                            download.url.clone(),
                            download.filename.clone(),
                        )
                        .await
                    {
                        finished.push((download.id, file));
                    }
                }
                Ok(JobOutcome::Downloads(news, downloads, finished))
            }),
        })
    }

    fn note_downloads(&mut self, (host, news): (u64, u64), saved: Vec<SavedByPage>) {
        self.downloads_seen = (host, news);
        for SavedByPage {
            panel, download, ..
        } in saved
        {
            let key = (host, download.id);
            match self.downloads.iter_mut().find(|known| known.key == key) {
                Some(known) => known.download = download,
                None => self.downloads.push(LocalDownload {
                    key,
                    panel,
                    download,
                }),
            }
        }
        LocalDownload::forget_old(&mut self.downloads);
    }

    /// Their host is gone.
    fn lose_downloads(&mut self) {
        for LocalDownload { download, .. } in &mut self.downloads {
            if download.state == PageDownloadState::Progressing {
                download.state = PageDownloadState::Interrupted;
            }
        }
    }

    /// Tells the host about a page this window showed and no longer shows.
    fn hide_job(&mut self, active: &[(&BrowserCanvasDemand, String)]) -> Option<Job> {
        let host = self.host.as_ref()?;
        let (panel, tab) = self.next_hidden(active, Instant::now())?;
        self.drawn.remove(&(panel.clone(), tab));
        let (source, launch) = (Arc::clone(&host.source), host.connector.page_launch());
        Some(Job {
            demand: None,
            task: tokio::spawn(async move {
                source
                    .hide(&launch, &panel, tab)
                    .await
                    .map(|()| JobOutcome::Hidden)
            }),
        })
    }

    /// A tab the host draws though nobody sees it and no agent works on it.
    fn next_hidden(
        &self,
        active: &[(&BrowserCanvasDemand, String)],
        now: Instant,
    ) -> Option<(PanelId, u64)> {
        let shown = |panel: &PanelId, tab: u64| {
            let mut active = active.iter().map(|(demand, _)| demand);
            active.any(|demand| demand.panel == *panel && demand.tab == tab)
                && self
                    .pages
                    .get(panel)
                    .is_some_and(|work| !work.refresh.suspended)
        };
        let mut drawn = self.drawn.keys();
        drawn
            .find(|page| {
                let automated = self.automated.get(page).is_some_and(|until| now < *until);
                !automated && !shown(&page.0, page.1)
            })
            .cloned()
    }

    fn is_current(
        &self,
        demand: &BrowserCanvasDemand,
        current: &[BrowserCanvasDemand],
        current_pdf: Option<&BrowserCanvasDemand>,
    ) -> bool {
        let displayed = if self.pdf.is_some() {
            current_pdf == Some(demand)
        } else {
            current.contains(demand)
        };
        displayed
            && self
                .pages
                .get(&demand.panel)
                .is_some_and(|work| work.refresh.demand.as_ref() == Some(demand))
    }

    /// Tells the window where the agent's operation on this page went.
    async fn show_agent(
        &mut self,
        demand: Option<&BrowserCanvasDemand>,
        updates: Option<&mpsc::Sender<BrowserUpdate>>,
    ) {
        let watched = demand
            .and_then(|demand| self.pages.get_mut(&demand.panel))
            .and_then(|work| work.watched.take());
        if let (Some(demand), Some(watched), Some(updates)) = (demand, watched, updates)
            && watched.acts
        {
            let _ = updates
                .send(BrowserUpdate::Agent {
                    demand: demand.clone(),
                    at: watched.pointed(),
                })
                .await;
        }
    }

    fn finish_refresh(&mut self, demand: &BrowserCanvasDemand, outcome: PullOutcome) -> bool {
        self.pages.get_mut(&demand.panel).is_some_and(|work| {
            let received_frame = matches!(outcome, PullOutcome::Frame);
            let unavailable = work.refresh.finish(demand, outcome, Instant::now());
            if (received_frame || unavailable)
                && work
                    .reload
                    .as_ref()
                    .is_some_and(|reload| reload.sent && &reload.demand == demand)
            {
                work.reload = None;
            }
            unavailable
        })
    }

    fn retire(&mut self, connection: &mut DesktopWorkspaceConnection) {
        self.history.retire_title();
        self.pdf = None;
        self.clear_pdf_demand();
        self.supports_slots = None;
        self.news = None;
        self.drawn.clear();
        self.behind.clear();
        self.automated.clear();
        self.last_scheduled = None;
        for work in self.pages.values_mut() {
            let _ = work.navigation_step(connection, None, None, false);
            work.clear_observations();
            if work.refresh.due.is_some() {
                work.refresh.changed_only = false;
                work.refresh.busy_retries = 0;
                work.refresh.due = Some(Instant::now());
            }
        }
        let Some(Host { source, connector }) = self.host.take() else {
            return;
        };
        if let Some(job) = self.job.take() {
            job.task.abort();
        }
        if let Some(id) = self.driving.take() {
            self.reports.push((id, PageOperationOutcome::NoRenderer));
        }
        let launch = connector.page_launch();
        drop(connector);
        self.job = Some(Job {
            demand: None,
            task: tokio::spawn(async move {
                source.retire(&launch).await.map(|()| JobOutcome::Retired)
            }),
        });
    }
}

fn schedule_start(
    active: &[(&BrowserCanvasDemand, String)],
    last_scheduled: Option<&PanelId>,
) -> usize {
    last_scheduled
        .and_then(|last| active.iter().position(|(demand, _)| &demand.panel == last))
        .map_or(0, |index| index + 1)
}

impl Drop for BrowserPages {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.task.abort();
        }
    }
}

/// The address of a tab whose page is still the one of `demand`.
fn tab_url(
    connection: &DesktopWorkspaceConnection,
    demand: &BrowserCanvasDemand,
) -> Option<String> {
    let projection = connection.client()?.session().core().projection()?;
    let panel = browser_panel(&projection.confirmed().document, &demand.panel)?;
    let tab = panel.tabs.iter().find(|tab| tab.id == demand.tab)?;
    (tab.navigation == demand.navigation).then(|| tab.url.clone())
}

fn confirmed_url(
    connection: &DesktopWorkspaceConnection,
    demand: &BrowserCanvasDemand,
) -> Option<String> {
    if !valid_dimensions(demand) {
        return None;
    }
    let client = connection.client()?;
    client.repository_connection()?;
    let projection = client.session().core().projection()?;
    let panel = browser_panel(&projection.confirmed().document, &demand.panel)?;
    selected_url(&panel, demand).map(str::to_owned)
}

/// The panel's shared page zoom in thousandths, which the host applies to web pages.
fn confirmed_zoom(
    connection: &DesktopWorkspaceConnection,
    demand: &BrowserCanvasDemand,
) -> Option<u16> {
    let client = connection.client()?;
    let projection = client.session().core().projection()?;
    let panel = browser_panel(&projection.confirmed().document, &demand.panel)?;
    page_zoom_millis(panel.zoom.factor())
}

fn page_scale(demand: u16, zoom: Option<u16>) -> u16 {
    let scale = u32::from(demand) * u32::from(zoom.unwrap_or(1000)) / 1000;
    u16::try_from(scale)
        .unwrap_or(u16::MAX)
        .clamp(MIN_PAGE_SCALE_MILLIS, MAX_PAGE_SCALE_MILLIS)
}

fn valid_dimensions(demand: &BrowserCanvasDemand) -> bool {
    (1..=MAX_BROWSER_VIEWPORT_SIDE).contains(&demand.width)
        && (1..=MAX_BROWSER_VIEWPORT_SIDE).contains(&demand.height)
}

fn document_owner(
    connection: &DesktopWorkspaceConnection,
) -> Option<(DocumentConnectionId, EpochId)> {
    connection.client()?.repository_connection()
}

fn browser_panel(document: &Document, panel: &PanelId) -> Option<BrowserPanelState> {
    BrowserPanelState::from_panel(document.panels.get(panel)?).ok()
}

#[cfg(test)]
mod phase2_desktop_panels_agent_cursor;

#[cfg(test)]
mod phase2_desktop_panels_page_host;

#[cfg(test)]
mod phase2_browser_url_errors;

#[cfg(test)]
mod phase2_surface_registry;

pub(super) use kept_pages::KeptPages;
mod driven;
mod driven_press;
mod idle;
mod kept_pages;
mod login_form;
mod semantic;
mod woken;

fn selected_url<'a>(state: &'a BrowserPanelState, demand: &BrowserCanvasDemand) -> Option<&'a str> {
    let tab = state
        .tabs
        .iter()
        .find(|tab| tab.id == demand.tab && tab.navigation == demand.navigation)?;
    web_url(&tab.url)?;
    Some(&tab.url)
}

#[expect(clippy::too_many_arguments)]
async fn pull(
    source: Arc<DesktopBrowserPageSource>,
    launch: PageLaunch,
    frame: FrameDemand,
    page: PagePull,
    // Where the picture goes; no window takes that of a headless page.
    (frames, headless): (mpsc::Sender<BrowserUpdate>, bool),
    mode: PullMode,
    pdf: Option<Arc<DesktopPdfPreview>>,
    setup: PageSetup,
) -> io::Result<JobOutcome> {
    let width = page.demand.width;
    let height = page.demand.height;
    if !matches!(mode, PullMode::Changed) {
        page.demand.trace(format_args!(
            "pull start host={} mode={mode:?} width={width} height={height} pdf={}",
            frame.host,
            pdf.is_some()
        ));
    }
    let outcome = if let Some(pdf) = &pdf {
        source
            .pull_pdf(
                &launch,
                &frame,
                width,
                height,
                setup.scale,
                pdf,
                matches!(mode, PullMode::Changed),
            )
            .await
    } else if matches!(mode, PullMode::Adopt) {
        source
            .adopt(&launch, &frame, width, height, setup, &page.url)
            .await
    } else {
        source
            .pull(
                &launch,
                &frame,
                width,
                height,
                setup,
                &page.url,
                matches!(mode, PullMode::Changed),
            )
            .await
    };
    let outcome = outcome.inspect_err(|error| {
        let (phase, cause) = browser_page_error_context(error).unwrap_or(("unclassified", error));
        let elapsed = cause
            .get_ref()
            .is_some_and(|source| source.is::<tokio::time::error::Elapsed>());
        page.demand.trace(format_args!(
            "pull error phase={phase} kind={:?} os={:?} timer_elapsed={elapsed}",
            cause.kind(),
            cause.raw_os_error()
        ));
    })?;
    let status = match &outcome {
        BrowserPagePull::Frame(_) => "descriptor",
        BrowserPagePull::Navigation(_) => "navigation",
        BrowserPagePull::Unchanged => "unchanged",
        BrowserPagePull::Busy => "busy",
        BrowserPagePull::Stale => "stale",
        BrowserPagePull::Unavailable => "unavailable",
    };
    if !matches!(mode, PullMode::Changed)
        || !matches!(outcome, BrowserPagePull::Unchanged | BrowserPagePull::Busy)
    {
        page.demand.trace(format_args!("pull {status}"));
    }
    let import = match outcome {
        BrowserPagePull::Frame(import) => import,
        BrowserPagePull::Navigation(target) if pdf.is_none() => {
            return Ok(JobOutcome::Navigation(page, target));
        }
        BrowserPagePull::Navigation(_) => {
            return Ok(JobOutcome::Pulled(PullOutcome::Unavailable, None));
        }
        BrowserPagePull::Unchanged => {
            if pdf.is_none() {
                observe_web_page(&source, &launch, &frame, &page, &frames).await?;
            }
            return Ok(JobOutcome::Pulled(PullOutcome::Unchanged, None));
        }
        BrowserPagePull::Busy => return Ok(JobOutcome::Pulled(PullOutcome::Busy, None)),
        BrowserPagePull::Stale | BrowserPagePull::Unavailable
            if matches!(mode, PullMode::Adopt) =>
        {
            return Ok(JobOutcome::Pulled(PullOutcome::AdoptionFallback, None));
        }
        BrowserPagePull::Unavailable if pdf.is_some() => {
            return Ok(JobOutcome::Pulled(
                PullOutcome::RetainedPdfUnavailable,
                None,
            ));
        }
        BrowserPagePull::Stale | BrowserPagePull::Unavailable => {
            return Ok(JobOutcome::Pulled(PullOutcome::Unavailable, None));
        }
    };
    let document_loaded = pdf.is_none() && import.document_loaded();
    let title = import.document_title().map(str::to_owned);
    if headless {
        drop(import);
        observe_web_page(&source, &launch, &frame, &page, &frames).await?;
        return Ok(JobOutcome::Pulled(
            PullOutcome::Frame,
            document_loaded.then_some((page, title)),
        ));
    }
    let shown = timeout(SHOW_DEADLINE, async {
        let (reply, shown) = oneshot::channel();
        frames
            .send(BrowserUpdate::Frame(BrowserFrameImport {
                demand: page.demand.clone(),
                import,
                reply,
            }))
            .await
            .map_err(|_| io::Error::other("browser frame view closed"))?;
        shown
            .await
            .map_err(|_| io::Error::other("browser frame view closed"))
    })
    .await
    .inspect_err(|_| page.demand.trace(format_args!("show timeout")))??;
    page.demand.trace(format_args!("shown={shown}"));
    if shown {
        if pdf.is_none() {
            observe_web_page(&source, &launch, &frame, &page, &frames).await?;
        }
        Ok(JobOutcome::Pulled(
            PullOutcome::Frame,
            document_loaded.then_some((page, title)),
        ))
    } else {
        Ok(JobOutcome::Pulled(PullOutcome::Unavailable, None))
    }
}

async fn observe_web_page(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    page: &PagePull,
    frames: &mpsc::Sender<BrowserUpdate>,
) -> io::Result<()> {
    let observed = source.page_observations(launch, frame).await?;
    if let Some(history) = observed.history {
        let _ = frames
            .send(BrowserUpdate::History {
                demand: page.demand.clone(),
                history,
            })
            .await;
    }
    if let Some(state) = observed.state {
        let _ = frames
            .send(BrowserUpdate::State {
                demand: page.demand.clone(),
                state: Box::new(state),
            })
            .await;
    }
    for opened in observed.opened {
        let _ = frames
            .send(BrowserUpdate::Opened {
                demand: page.demand.clone(),
                page: opened,
            })
            .await;
    }
    if observed.closed {
        let demand = page.demand.clone();
        let _ = frames.send(BrowserUpdate::Closed { demand }).await;
    }
    if let Some(icon) = observed.favicon {
        let observation = icon.map(|icon| FaviconObservation {
            page_url: icon.page_url,
            request_url: icon.request_url,
            response_url: icon.response_url,
            rgba: icon.rgba,
        });
        let _ = frames
            .send(BrowserUpdate::Favicon {
                demand: page.demand.clone(),
                url: page.url.clone(),
                observation,
            })
            .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::{DocumentConnection, DocumentProjection};
    use cate_model::{Batch, BrowserTab, ClientId, Panel, PanelKind, PlacementTarget, WindowId};
    use cate_protocol::DocumentSnapshot;
    use cate_protocol::browser_host::PageMouseButton;

    #[test]
    fn ready_browser_panels_take_turns_and_wrap_in_display_order() {
        let first = demand();
        let second = BrowserCanvasDemand {
            panel: PanelId::new("second-browser").unwrap(),
            ..first.clone()
        };
        let third = BrowserCanvasDemand {
            panel: PanelId::new("third-browser").unwrap(),
            ..first.clone()
        };
        let active = [
            (&first, "https://first.example/".to_owned()),
            (&second, "https://second.example/".to_owned()),
            (&third, "https://third.example/".to_owned()),
        ];
        let order = |last: Option<&PanelId>| {
            active
                .iter()
                .cycle()
                .skip(schedule_start(&active, last))
                .take(active.len())
                .map(|(demand, _)| &demand.panel)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(None), [&first.panel, &second.panel, &third.panel]);
        assert_eq!(
            order(Some(&first.panel)),
            [&second.panel, &third.panel, &first.panel]
        );
        assert_eq!(
            order(Some(&third.panel)),
            [&first.panel, &second.panel, &third.panel]
        );
    }

    #[test]
    fn completing_one_panel_cannot_advance_a_peer_or_retired_viewport() {
        let first = demand();
        let second = BrowserCanvasDemand {
            panel: PanelId::new("second-browser").unwrap(),
            ..first.clone()
        };
        let resized = BrowserCanvasDemand {
            generation: first.generation + 1,
            ..first.clone()
        };
        let mut pages = BrowserPages::default();
        for demand in [&resized, &second] {
            let work = pages.pages.entry(demand.panel.clone()).or_default();
            work.observe(Some((demand, "https://page.example/")), Instant::now());
        }
        let visible = [resized.clone(), second.clone()];
        assert!(!pages.is_current(&first, &visible, None));
        assert!(pages.is_current(&second, &visible, None));
        assert!(!pages.finish_refresh(&first, PullOutcome::Frame));
        assert!(!pages.finish_refresh(&second, PullOutcome::Frame));
        assert!(!pages.pages[&first.panel].refresh.changed_only);
        assert!(pages.pages[&second.panel].refresh.changed_only);
    }

    #[test]
    fn a_hidden_tab_keeps_its_admitted_page_without_scheduling_frames() {
        let page = demand();
        let now = Instant::now();
        let mut work = PageWork::default();
        work.observe(Some((&page, "https://page.example/")), now);
        assert_eq!(work.refresh.take_due(now), Some(false));
        work.refresh.finish(&page, PullOutcome::Frame, now);
        work.observe_drawing(false, now);
        assert_eq!(work.refresh.demand.as_ref(), Some(&page));
        assert_eq!(work.refresh.next_draw(), None);
        work.refresh.finish(&page, PullOutcome::Frame, now);
        assert_eq!(work.refresh.next_draw(), None);
        work.refresh.note(1, now);
        assert_eq!(work.refresh.take_due(now), None);

        work.observe_drawing(true, now);
        assert_eq!(work.refresh.take_due(now), Some(true));
        assert_eq!(work.refresh.demand.as_ref(), Some(&page));
    }

    #[test]
    fn a_tab_behind_another_goes_on_while_an_agent_works_on_it() {
        let now = Instant::now();
        let behind = demand();
        let page = (behind.panel.clone(), behind.tab);
        let mut pages = BrowserPages::default();
        pages.drawn.insert(page.clone(), behind);
        assert_eq!(pages.next_hidden(&[], now), Some(page.clone()));
        let until = now + AUTOMATION_DRAW_GRACE;
        pages.automated.insert(page.clone(), until);
        assert_eq!(pages.next_hidden(&[], now), None);
        assert_eq!(pages.next_hidden(&[], until), Some(page));
    }

    #[test]
    fn a_page_that_goes_elsewhere_loads_once_though_nobody_sees_it() {
        let (page, now) = (demand(), Instant::now());
        let mut work = PageWork::default();
        work.observe(Some((&page, "https://page.example/")), now);
        work.observe_drawing(false, now);
        assert_eq!(work.refresh.take_due(now), None);
        let mut next = page.clone();
        next.navigation += 1;
        work.observe(Some((&next, "https://page.example/next")), now);
        work.observe_drawing(false, now);
        assert_eq!(work.refresh.take_due(now), Some(false));
        work.refresh.finish(&next, PullOutcome::Frame, now);
        work.observe_drawing(false, now);
        work.refresh.note(1, now);
        assert_eq!(work.refresh.take_due(now), None);
    }

    #[test]
    fn a_hidden_tab_stops_drawing_when_automation_grace_ends() {
        let page = demand();
        let now = Instant::now();
        let mut work = PageWork::default();
        work.observe(Some((&page, "https://page.example/")), now);
        work.automation_draw_until = Some(now + AUTOMATION_DRAW_GRACE);
        work.observe_drawing(false, now);
        assert_eq!(work.refresh.take_due(now), Some(false));
        let expired = now + AUTOMATION_DRAW_GRACE;
        work.observe_drawing(false, expired);
        assert_eq!(work.refresh.next_draw(), None);
    }

    fn demand() -> BrowserCanvasDemand {
        BrowserCanvasDemand {
            attachment: 1,
            panel: PanelId::new("fixture-browser").unwrap(),
            tab: 2,
            navigation: 7,
            generation: 1,
            width: 64,
            height: 64,
            scale: 1000,
        }
    }

    #[test]
    fn a_page_is_looked_at_once_for_its_news_and_never_without() {
        let now = Instant::now();
        let first = demand();
        let mut schedule = RefreshSchedule::default();
        schedule.observe(Some(&first), now);
        assert_eq!(schedule.take_due(now), Some(false));
        assert_eq!(schedule.take_due(now), None);
        schedule.finish(&first, PullOutcome::Frame, now);
        assert_eq!(schedule.next_draw(), None);

        schedule.note(1, now);
        assert_eq!(schedule.take_due(now), Some(true));
        // News that comes during a look needs another one.
        schedule.note(2, now);
        schedule.finish(&first, PullOutcome::Unchanged, now);
        assert_eq!(schedule.take_due(now), Some(true));
        schedule.finish(&first, PullOutcome::Unchanged, now);
        schedule.note(2, now);
        assert_eq!(schedule.next_draw(), None);

        schedule.observe(None, now);
        schedule.finish(&first, PullOutcome::Frame, now);
        schedule.note(3, now);
        assert_eq!(schedule.next_draw(), None);

        let replacement = BrowserCanvasDemand {
            generation: 2,
            ..first.clone()
        };
        schedule.observe(Some(&replacement), now);
        schedule.finish(&first, PullOutcome::Frame, now);
        assert_eq!(schedule.take_due(now), Some(false));
    }

    #[test]
    fn browser_page_refresh_stops_after_unavailable_or_repeated_busy() {
        let mut now = Instant::now();
        let demand = demand();
        let mut schedule = RefreshSchedule::default();
        schedule.observe(Some(&demand), now);
        for retry in 0..=BUSY_RETRY_LIMIT {
            assert_eq!(schedule.take_due(now), Some(false));
            assert_eq!(
                schedule.finish(&demand, PullOutcome::Busy, now),
                retry == BUSY_RETRY_LIMIT
            );
            now += BUSY_RETRY;
        }
        assert_eq!(schedule.take_due(now), None);
        schedule.observe(Some(&demand), now);
        assert_eq!(schedule.take_due(now), None);

        let next = BrowserCanvasDemand {
            generation: 2,
            ..demand
        };
        schedule.observe(Some(&next), now);
        assert_eq!(schedule.take_due(now), Some(false));
        assert!(!schedule.finish(
            &BrowserCanvasDemand {
                generation: 1,
                ..next.clone()
            },
            PullOutcome::Unavailable,
            now
        ));
        assert!(schedule.finish(&next, PullOutcome::Unavailable, now));
        assert_eq!(schedule.take_due(now + BUSY_RETRY), None);
        assert!(!schedule.finish(&next, PullOutcome::Frame, now));
        assert!(!schedule.finish(&next, PullOutcome::Unavailable, now));
    }

    #[test]
    fn adoption_fallback_refreshes_the_current_demand_as_a_fresh_pull() {
        let now = Instant::now();
        let demand = demand();
        let mut schedule = RefreshSchedule::default();
        schedule.observe(Some(&demand), now);
        schedule.finish(&demand, PullOutcome::Frame, now);
        schedule.finish(&demand, PullOutcome::AdoptionFallback, now);
        assert_eq!(schedule.take_due(now), Some(false));
        assert_eq!(schedule.take_due(now), None);
    }

    #[test]
    fn navigation_adoption_needs_the_exact_receipt_and_confirmed_replacement() {
        let original = demand();
        let source_url = "http://localhost:8080/frame";
        let target = "http://localhost:8080/replacement";
        let client = ClientId::new("navigation-fixture").unwrap();
        let owner = (
            DocumentConnection::new(client.clone()).attach().unwrap(),
            EpochId::new("navigation-epoch").unwrap(),
        );
        let mut projection = DocumentProjection::new(
            client,
            DocumentSnapshot {
                epoch: owner.1.clone(),
                sequence: 0,
                durable_through: 0,
                document: Document::default(),
                client_counters: Default::default(),
                retired_counters: 0,
                editor_reveals: Default::default(),
                warnings: Vec::new(),
                persistence_problem: None,
            },
        )
        .unwrap();
        let panel = Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let edit = projection
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: original.panel.clone(),
                    panel: panel.clone(),
                    target: PlacementTarget::window(WindowId::main()),
                }],
                discard: Default::default(),
            })
            .unwrap();
        let focus = NavigationFocus {
            attachment: original.attachment,
            panel: None,
            viewed: BTreeSet::from([original.panel.clone()]),
        };
        let browser_focus = NavigationFocus {
            panel: Some(original.panel.clone()),
            ..focus.clone()
        };
        let other_focus = NavigationFocus {
            panel: Some(PanelId::new("other-panel").unwrap()),
            ..focus.clone()
        };
        let mut navigation = NavigationEdit {
            before: PagePull {
                demand: original.clone(),
                url: source_url.into(),
                owner,
                focus: Some(focus.clone()),
            },
            next: original.navigation + 1,
            target: target.into(),
            edit,
            accepted: false,
        };
        let next = BrowserCanvasDemand {
            navigation: navigation.next,
            generation: original.generation + 1,
            ..original.clone()
        };
        assert!(navigation.before.foreground(Some(&focus)));
        assert!(navigation.tracks(Some(&next), Some(&browser_focus), false));
        assert!(!navigation.tracks(Some(&next), Some(&other_focus), false));
        navigation.before.focus = Some(browser_focus.clone());
        assert!(navigation.tracks(Some(&next), Some(&focus), false));
        assert!(!navigation.tracks(Some(&next), Some(&other_focus), false));
        navigation.before.focus = Some(other_focus);
        assert!(!navigation.before.foreground(Some(&focus)));
        assert!(navigation.tracks(Some(&original), Some(&focus), false));
        assert!(navigation.tracks(Some(&next), Some(&focus), false));
        assert!(navigation.tracks(Some(&next), Some(&browser_focus), false));
        assert!(navigation.tracks(None, Some(&focus), false));
        assert!(!navigation.tracks(
            None,
            Some(&NavigationFocus {
                viewed: BTreeSet::new(),
                ..focus.clone()
            }),
            false
        ));
        navigation.before.focus = Some(focus.clone());
        assert!(!navigation.before.foreground(None));
        assert!(navigation.tracks(Some(&original), Some(&focus), false));
        assert!(navigation.tracks(None, Some(&focus), false));
        assert!(navigation.tracks(Some(&next), Some(&focus), false));
        assert!(!navigation.tracks(None, None, false));
        assert!(!navigation.tracks(
            None,
            Some(&NavigationFocus {
                viewed: BTreeSet::new(),
                ..focus.clone()
            }),
            false
        ));
        assert!(!navigation.tracks(
            None,
            Some(&NavigationFocus {
                attachment: original.attachment + 1,
                ..focus.clone()
            }),
            false
        ));
        assert!(!navigation.tracks(
            Some(&BrowserCanvasDemand {
                tab: next.tab + 1,
                ..next.clone()
            }),
            Some(&focus),
            false
        ));

        let mut state = BrowserPanelState::from_panel(&panel).unwrap();
        state.tabs.push(BrowserTab {
            opener: None,
            id: original.tab,
            url: source_url.into(),
            navigation: original.navigation,
            pinned: false,
            title: None,
        });
        assert_eq!(navigation.confirmation(&state), Some(false));
        let last = state.tabs.last_mut().unwrap();
        last.url = target.into();
        last.navigation = next.navigation;
        assert_eq!(navigation.confirmation(&state), Some(true));
        assert!(!navigation.ready_to_adopt(&next, true));
        navigation.accepted = true;
        assert!(!navigation.ready_to_adopt(&next, false));
        assert!(!navigation.ready_to_adopt(&original, true));
        assert!(navigation.ready_to_adopt(&next, true));
        state.tabs.last_mut().unwrap().url = source_url.into();
        assert_eq!(navigation.confirmation(&state), None);
    }

    #[test]
    fn browser_page_wheel_coalesces_only_an_exact_page_and_pointer() {
        let demand = demand();
        let url = "http://localhost:8080/frame";
        let wheel = |x, delta_x, delta_y| Wheel {
            demand: demand.clone(),
            url: url.into(),
            x,
            y: 11,
            delta_x,
            delta_y,
        };
        let merged = wheel(10, 2, -2)
            .coalesce(Some(wheel(
                10,
                MAX_PAGE_SCROLL_DELTA,
                -MAX_PAGE_SCROLL_DELTA,
            )))
            .unwrap();
        assert_eq!(
            (merged.delta_x, merged.delta_y),
            (MAX_PAGE_SCROLL_DELTA, -MAX_PAGE_SCROLL_DELTA)
        );
        assert!(wheel(10, 2, -2).coalesce(Some(wheel(10, -2, 2))).is_none());

        let moved = wheel(12, 2, -2).coalesce(Some(merged)).unwrap();
        assert_eq!((moved.x, moved.delta_x, moved.delta_y), (12, 2, -2));
        assert!(moved.matches(&demand, url));
        assert!(!moved.matches(&demand, "http://localhost:8080/other"));
        let next = BrowserCanvasDemand {
            generation: demand.generation + 1,
            ..demand
        };
        assert!(!moved.matches(&next, url));
    }

    fn pressed(demand: &BrowserCanvasDemand, url: &str, x: u16, y: u16) -> QueuedMouse {
        QueuedMouse {
            demand: demand.clone(),
            url: url.into(),
            event: PageMouse {
                action: PageMouseAction::Down(PageMouseButton::Left),
                modifiers: Default::default(),
                x,
                y,
            },
            order: 0,
        }
    }

    #[test]
    fn mouse_and_keys_reach_the_page_in_order_and_moves_in_a_row_merge() {
        let page = demand();
        let url = "http://localhost:8080/frame";
        let mut work = PageWork::default();
        let event = |order, x, action| {
            let mut event = pressed(&page, url, x, 1);
            event.event.action = action;
            event.order = order;
            event
        };
        event(1, 1, PageMouseAction::Move).enqueue(&mut work.mouse);
        event(2, 2, PageMouseAction::Move).enqueue(&mut work.mouse);
        event(3, 2, PageMouseAction::Down(PageMouseButton::Left)).enqueue(&mut work.mouse);
        work.keys.push_back(QueuedKey {
            demand: page.clone(),
            url: url.into(),
            key: PageKey::Enter.into(),
            focus: Arc::new(BrowserKeyboardFocus::new()),
            order: 4,
        });
        event(5, 2, PageMouseAction::Up(PageMouseButton::Left)).enqueue(&mut work.mouse);
        let orders = |events: Vec<QueuedMouse>| events.iter().map(|e| e.order).collect::<Vec<_>>();
        assert_eq!(work.next_mouse().map(orders), Some(vec![2, 3]));
        assert!(work.next_mouse().is_none());
        work.keys.clear();
        assert_eq!(work.next_mouse().map(orders), Some(vec![5]));
    }

    #[test]
    fn queued_browser_page_click_requires_the_exact_viewport_and_confirmed_url() {
        let viewport = demand();
        let url = "http://localhost:8080/frame";
        let mut click = pressed(&viewport, url, viewport.width - 1, viewport.height - 1);
        assert!(click.matches(&viewport, url));
        assert!(!click.matches(&viewport, "http://localhost:8080/replaced"));
        let resized = BrowserCanvasDemand {
            generation: viewport.generation + 1,
            width: viewport.width + 1,
            ..viewport.clone()
        };
        assert!(!click.matches(&resized, url));
        click.event.x = viewport.width;
        assert!(!click.matches(&viewport, url));
    }

    #[test]
    fn browser_keyboard_queue_is_fifo_bounded_and_retires_with_focus_or_page() {
        let page = demand();
        let url = "http://localhost:8080/frame";
        let focus = Arc::new(BrowserKeyboardFocus::new());
        let key = |index: usize| QueuedKey {
            demand: page.clone(),
            url: url.into(),
            key: PageKey::Text(index.to_string()).into(),
            focus: Arc::clone(&focus),
            order: 0,
        };
        let mut queue = VecDeque::new();
        for index in 0..MAX_PENDING_KEYS + 2 {
            key(index).enqueue(&mut queue);
        }
        assert_eq!(queue.len(), MAX_PENDING_KEYS);
        let text = |key: &QueuedKey| match &key.key {
            PageStroke::Typed(PageKey::Text(text)) => text.clone(),
            key => panic!("{key:?} is not typed text"),
        };
        let first = queue.pop_front().unwrap();
        assert_eq!(text(&first), "0");
        // A busy host gets the same key again before any later one.
        first.retry(&mut queue);
        assert_eq!(text(&queue.pop_front().unwrap()), "0");
        assert_eq!(text(&queue.pop_front().unwrap()), "1");
        assert_eq!(
            text(queue.back().unwrap()),
            (MAX_PENDING_KEYS - 1).to_string()
        );
        let queued = queue.front().unwrap();
        assert!(queued.matches(&page, url));
        assert!(!queued.matches(&page, "http://localhost:8080/changed"));
        let replacement = BrowserCanvasDemand {
            navigation: page.navigation + 1,
            ..page.clone()
        };
        assert!(!queued.matches(&replacement, url));
        focus.retire();
        queue.retain(|key| key.matches(&page, url));
        key(0).enqueue(&mut queue);
        key(0).retry(&mut queue);
        assert!(queue.is_empty());
    }

    #[test]
    fn browser_input_rejects_another_attachment_panel_or_tab_at_the_same_url() {
        let demand = demand();
        let url = "https://page.example/repeated";
        let click = pressed(&demand, url, 10, 11);
        let key = QueuedKey {
            demand: demand.clone(),
            url: url.into(),
            key: PageKey::Enter.into(),
            focus: Arc::new(BrowserKeyboardFocus::new()),
            order: 0,
        };
        let wheel = Wheel {
            demand: demand.clone(),
            url: url.into(),
            x: 10,
            y: 11,
            delta_x: 0,
            delta_y: 1,
        };

        assert!(click.matches(&demand, url));
        assert!(key.matches(&demand, url));
        assert!(wheel.matches(&demand, url));
        let replacements = [
            BrowserCanvasDemand {
                attachment: demand.attachment + 1,
                ..demand.clone()
            },
            BrowserCanvasDemand {
                panel: PanelId::new("other-browser").unwrap(),
                ..demand.clone()
            },
            BrowserCanvasDemand {
                tab: demand.tab + 1,
                ..demand
            },
        ];
        for replacement in replacements {
            assert!(!click.matches(&replacement, url), "{replacement:?}");
            assert!(!key.matches(&replacement, url), "{replacement:?}");
            assert!(!wheel.matches(&replacement, url), "{replacement:?}");
        }
    }

    #[test]
    fn browser_page_demand_uses_exact_confirmed_web_tab_and_navigation() {
        let panel = Panel {
            kind: PanelKind::Browser,
            title: "Browser".into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        let mut state = BrowserPanelState::from_panel(&panel).unwrap();
        state.tabs.push(BrowserTab {
            opener: None,
            id: 2,
            url: "http://localhost:8080/frame".into(),
            navigation: 7,
            pinned: false,
            title: None,
        });
        let mut demand = demand();
        assert_eq!(
            selected_url(&state, &demand),
            Some("http://localhost:8080/frame")
        );
        demand.navigation = 6;
        assert_eq!(selected_url(&state, &demand), None);
        demand.tab = state.active_tab;
        demand.navigation = state.tabs[0].navigation;
        assert_eq!(selected_url(&state, &demand), None);
    }
}
