use super::{
    BrowserControl, BrowserFrameProbe, BrowserHost, BrowserHosts, BrowserInput, BrowserOutput,
    DEADLINE, FrameDemand, HostLaunch, HostProcess, PageLaunch, PageScrollOutcome, ProbePull,
    ResourceStages, WorkspaceHost, close_host,
    host_frames::{PageFavicon, PageSlotOpen, PdfInteractionOutcome},
    macos_broker::{BrokerFrame, MacOsBrowserBroker},
    no_host,
    page_connector::PageConnector,
    page_news::{PageNews, PageNewsDesk},
    pdf::{PdfOrigin, State as PdfState},
    resolve_host, web_proxy,
};
use cate_model::PanelId;
use cate_protocol::browser_host::{
    ADOPT_PAGE_FRAME, OpenedPage, PULL_CHANGED_PAGE_FRAME, PULL_CHANGED_PDF_FRAME, PULL_PAGE_FRAME,
    PULL_PDF_FRAME, PageClickRequest, PageDownload, PageDownloadState, PageFilesUse,
    PageHistoryDirection, PageHistoryState, PageKey, PageKeyPress, PageKeyUse, PageMouse,
    PageScrollRequest, PageState, PdfInteractionRequest, PdfInteractionTarget, RendererStatus,
};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::{
    collections::BTreeSet,
    fmt, io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncRead,
    time::{Instant, timeout},
};
use zeroize::Zeroizing;

// Include code validation and both independently bounded native XPC exchanges.
const BROKER_LAUNCH_DEADLINE: Duration = Duration::from_secs(15);

/// Explicit native page host for callers that supply their own private profile.
pub struct MacosPageHost(BrowserHost);

pub(super) struct PageProcess {
    pub(super) broker: MacOsBrowserBroker,
    pub(super) launch: PageLaunch,
    /// Its pages use this device's network themselves, with the proxy it was
    /// told last.
    direct: bool,
    proxy: Option<Arc<Zeroizing<String>>>,
    /// It knows where pages save files.
    saves: bool,
    /// Finished downloads that a window took over.
    taken_downloads: BTreeSet<u64>,
    navigation: Option<(FrameDemand, u64)>,
    pdf_navigation: Option<PdfOrigin>,
    /// Of the page of slot zero, which keeps it from one PDF to the next.
    pdf_scale: Option<u16>,
    renderer: Option<RendererStatus>,
    retained: RetainedPages,
    news: PageNewsDesk,
}

impl PageProcess {
    /// Every live window leasing the profile's connector shares its host,
    /// and that connector routes every window's page network. One window
    /// at a time keeps exclusive PDF and slotless pages. Slotted web pages
    /// can have more than one view of the same workspace tab.
    pub(super) fn serves(&self, launch: &PageLaunch) -> bool {
        shares_host(&self.launch, launch) && self.direct == launch.is_direct()
    }

    /// Whether `launch`'s window holds the exclusive page. A live window
    /// takes it over once the window holding it has closed.
    fn claim(&mut self, launch: &PageLaunch) -> bool {
        claim_exclusive(&mut self.launch, launch)
    }
}

fn claim_exclusive(holder: &mut PageLaunch, launch: &PageLaunch) -> bool {
    if holder.matches(launch) {
        return true;
    }
    if holder.is_live() || !shares_host(holder, launch) {
        return false;
    }
    *holder = launch.clone();
    true
}

fn shares_host(host: &PageLaunch, requested: &PageLaunch) -> bool {
    requested.is_live() && host.same_connector(requested)
}

#[derive(Debug, PartialEq, Eq)]
enum WindowClose {
    /// The last window leasing the connector closed: stop the host.
    Host,
    /// Other windows still show the profile: release only this window's views.
    Slots,
    /// The host belongs to another connector.
    Nothing,
}

fn window_close(host: &PageLaunch, closing: &PageLaunch) -> WindowClose {
    if !host.same_connector(closing) {
        WindowClose::Nothing
    } else if closing.connector_is_live() {
        WindowClose::Slots
    } else {
        WindowClose::Host
    }
}

#[derive(Default)]
struct RetainedPages(Vec<RetainedPage>);

struct RetainedPage {
    id: NonZeroU64,
    /// The workspace attachment epoch and tab that opened this slot.
    launch: PageLaunch,
    panel: PanelId,
    tab: u64,
    views: Vec<PageView>,
    navigation: Option<(FrameDemand, u64)>,
    displayed: bool,
    history_observed: Option<(FrameDemand, PageHistoryState)>,
    favicon_observed: Option<(u64, u64)>,
    state_observed: Option<(FrameDemand, PageState)>,
    /// The view and the news of the last questions about more than the picture.
    observed: Option<(FrameDemand, u64)>,
    /// Device pixels per CSS pixel in thousandths, as the host last got it.
    scale: Option<u16>,
    /// The last page this one opened that the desktop knows.
    opened: u64,
    closed: bool,
    /// Whether the host draws it, as the host last got it.
    drawn: bool,
    /// The view that has its newest picture.
    taken_by: Option<(PageLaunch, u64)>,
    /// Since when no window shows it, as far as a check saw.
    unseen_since: Option<Instant>,
    /// An agent worked on it, so it stays.
    driven: bool,
}

struct PageView {
    launch: PageLaunch,
    attachment: u64,
    host: u64,
    visible: bool,
}

impl RetainedPage {
    fn owns(&self, launch: &PageLaunch, demand: &FrameDemand) -> bool {
        self.is_tab(demand)
            && self.views.iter().any(|view| {
                view.launch.matches(launch)
                    && view.attachment == demand.attachment
                    && view.host == demand.host
            })
    }

    fn is_tab(&self, demand: &FrameDemand) -> bool {
        self.panel == demand.panel && self.tab == demand.tab
    }

    fn add_view(&mut self, launch: &PageLaunch, demand: &FrameDemand) {
        self.views
            .retain(|view| view.launch.is_live() && !view.launch.matches(launch));
        self.views.push(PageView {
            launch: launch.clone(),
            attachment: demand.attachment,
            host: demand.host,
            visible: true,
        });
    }

    /// Lets the host draw the page only while a window shows it.
    async fn draw_if_seen(&mut self, control: &mut BrowserControl) -> io::Result<()> {
        let seen = self
            .views
            .iter()
            .any(|view| view.visible && view.launch.is_live());
        if self.drawn != seen
            && control.show_page(self.id.get(), seen).await? == PageScrollOutcome::Applied
        {
            self.drawn = seen;
        }
        Ok(())
    }

    fn shared_with_another(&self, launch: &PageLaunch) -> bool {
        self.views
            .iter()
            .any(|view| view.launch.is_live() && !view.launch.matches(launch))
    }
}

/// The Electron app's check of each document: nothing plays and nothing was
/// typed or chosen.
const LOSES_NOTHING: &str = "(() => {
    const roots = [document];
    for (let i = 0; i < roots.length; i++) {
        const root = roots[i];
        if ([...root.querySelectorAll('audio,video')].some(e => !e.paused && !e.ended)) return false;
        if (root.querySelector('[contenteditable]:not([contenteditable=\"false\"])')) return false;
        if (![...root.querySelectorAll('input,textarea,select')].every(e => {
            if (e.tagName === 'SELECT') return [...e.options].every(o => o.selected === o.defaultSelected);
            return e.value === e.defaultValue && (!('checked' in e) || e.checked === e.defaultChecked);
        })) return false;
        for (const element of root.querySelectorAll('*')) {
            if (element.shadowRoot) roots.push(element.shadowRoot);
        }
    }
    return true;
})()";

/// Whether the selected page may end. Anything unanswered keeps it.
async fn loses_nothing(control: &mut BrowserControl, navigation: u64) -> io::Result<bool> {
    #[derive(serde::Deserialize)]
    struct Told {
        control: Option<serde::de::IgnoredAny>,
        keep: bool,
    }
    #[derive(serde::Deserialize)]
    struct Framed {
        frame: u32,
    }
    let Ok(told) = control.page_controls(navigation, 0).await? else {
        return Ok(false);
    };
    let told: Told = serde_json::from_str(&told).map_err(io::Error::other)?;
    if told.control.is_some() || told.keep {
        return Ok(false);
    }
    let main = control
        .evaluate_page_script(navigation, LOSES_NOTHING)
        .await?;
    if main.as_deref() != Ok("true") {
        return Ok(false);
    }
    let listed = control
        .frame_script(navigation, None, "function () { return true; }")
        .await?;
    let Ok(listed) = listed else { return Ok(false) };
    let frames: Vec<Framed> = serde_json::from_str(&listed).map_err(io::Error::other)?;
    for frame in frames {
        let inner = control
            .frame_script(navigation, Some(frame.frame), LOSES_NOTHING)
            .await?;
        if inner.as_deref() != Ok("true") {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Debug, PartialEq, Eq)]
enum SlotRoute {
    Selected(Option<NonZeroU64>),
    Rejected(PageScrollOutcome),
}

impl RetainedPages {
    fn matching(&self, launch: &PageLaunch, demand: &FrameDemand) -> Option<&RetainedPage> {
        self.0.iter().find(|page| page.owns(launch, demand))
    }

    fn by_id_mut(&mut self, id: NonZeroU64) -> &mut RetainedPage {
        self.0
            .iter_mut()
            .find(|page| page.id == id)
            .expect("owned retained slot")
    }

    async fn select(
        &mut self,
        control: &mut BrowserControl,
        launch: &PageLaunch,
        demand: &FrameDemand,
        adopt: bool,
    ) -> io::Result<SlotRoute> {
        let id = if let Some(index) = self.0.iter().position(|page| {
            page.owns(launch, demand)
                || (!adopt && page.launch.shares_pages(launch) && page.is_tab(demand))
        }) {
            let page = &self.0[index];
            if page.launch.retains_pages()
                && page
                    .navigation
                    .as_ref()
                    .is_some_and(|(current, _)| current.navigation > demand.navigation)
            {
                return Ok(SlotRoute::Rejected(PageScrollOutcome::Stale));
            }
            let mut page = self.0.remove(index);
            let id = page.id;
            page.add_view(launch, demand);
            page.draw_if_seen(control).await?;
            self.0.push(page);
            id
        } else {
            if adopt {
                return Ok(SlotRoute::Rejected(PageScrollOutcome::Stale));
            }
            let mut opened = control.open_page_slot().await?;
            if matches!(opened, PageSlotOpen::Unavailable) {
                // Reclaim the least recently requested tab when the host is
                // full, never one another live window still shows.
                let Some(oldest) = self
                    .0
                    .iter()
                    .position(|page| !page.shared_with_another(launch))
                else {
                    return Ok(SlotRoute::Rejected(PageScrollOutcome::Busy));
                };
                let retired = control.retire_page_slot(self.0[oldest].id).await?;
                if retired != PageScrollOutcome::Applied {
                    return Ok(SlotRoute::Rejected(retired));
                }
                self.0.remove(oldest);
                opened = control.open_page_slot().await?;
            }
            let id = match opened {
                PageSlotOpen::Opened(id) => id,
                PageSlotOpen::Busy => return Ok(SlotRoute::Rejected(PageScrollOutcome::Busy)),
                PageSlotOpen::Unavailable => {
                    return Ok(SlotRoute::Rejected(PageScrollOutcome::Unavailable));
                }
            };
            if self.0.iter().any(|page| page.id == id) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "browser returned a duplicate slot ID",
                ));
            }
            let mut page = RetainedPage {
                id,
                launch: launch.clone(),
                panel: demand.panel.clone(),
                tab: demand.tab,
                views: Vec::new(),
                navigation: None,
                displayed: false,
                history_observed: None,
                favicon_observed: None,
                state_observed: None,
                observed: None,
                scale: None,
                opened: 0,
                closed: false,
                drawn: true,
                taken_by: None,
                unseen_since: None,
                driven: false,
            };
            page.add_view(launch, demand);
            self.0.push(page);
            id
        };
        Ok(slot_route(
            Some(id),
            control.select_page_slot(Some(id)).await?,
        ))
    }

    /// Release this window's views. Scoped tabs can be mounted in another
    /// window and retain their slots until reclaimed or the profile closes.
    async fn retire_window(
        &mut self,
        control: &mut BrowserControl,
        launch: &PageLaunch,
    ) -> io::Result<()> {
        for page in &mut self.0 {
            page.views.retain(|view| !view.launch.matches(launch));
        }
        while let Some(index) = self
            .0
            .iter()
            .position(|page| !page.launch.retains_pages() && page.launch.matches(launch))
        {
            if control.retire_page_slot(self.0[index].id).await? != PageScrollOutcome::Applied {
                break;
            }
            self.0.remove(index);
        }
        for page in &mut self.0 {
            page.draw_if_seen(control).await?;
        }
        Ok(())
    }

    /// The PDF has a page of its own beside those of the tabs, which stay.
    async fn select_pdf(control: &mut BrowserControl) -> io::Result<SlotRoute> {
        Ok(slot_route(None, control.select_page_slot(None).await?))
    }
}

fn slot_route(id: Option<NonZeroU64>, status: PageScrollOutcome) -> SlotRoute {
    if status == PageScrollOutcome::Applied {
        SlotRoute::Selected(id)
    } else {
        SlotRoute::Rejected(status)
    }
}

pub enum BrowserPagePull {
    Frame(MacosPageImport),
    Unchanged,
    Unavailable,
    Busy,
    Navigation(String),
    Stale,
}

#[derive(Debug)]
struct BrowserPageError {
    phase: &'static str,
    cause: io::Error,
}

impl fmt::Display for BrowserPageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.cause, formatter)
    }
}

impl std::error::Error for BrowserPageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

pub(super) fn page_error(phase: &'static str, cause: io::Error) -> io::Error {
    io::Error::new(cause.kind(), BrowserPageError { phase, cause })
}

/// Return the fixed diagnostic phase and original error for a native Browser pull.
pub fn browser_page_error_context(error: &io::Error) -> Option<(&'static str, &io::Error)> {
    let context = error.get_ref()?.downcast_ref::<BrowserPageError>()?;
    Some((context.phase, &context.cause))
}

async fn bounded_broker_launch<T>(launch: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(BROKER_LAUNCH_DEADLINE, launch)
        .await
        .map_err(|elapsed| {
            page_error(
                "broker-launch",
                io::Error::new(io::ErrorKind::TimedOut, elapsed),
            )
        })?
}

pub(crate) enum PageInput {
    Click {
        x: u16,
        y: u16,
    },
    Scroll {
        x: u16,
        y: u16,
        dx: i32,
        dy: i32,
    },
    Key(PageKey),
    Reload,
    Stop,
    /// Reload after dropping the host's HTTP cache.
    ForceReload,
    Traverse(PageHistoryDirection),
    /// Save what this address holds.
    Download(String),
    /// Move, press or release the primary pointer.
    Pointer {
        x: u16,
        y: u16,
        pointer: cate_protocol::browser_host::PagePointer,
    },
    /// Answer the page's pending alert, confirm or prompt.
    Dialog {
        accept: bool,
        text: Option<String>,
    },
    /// Give the pending file chooser these files (none dismisses it).
    Files(Vec<(String, Vec<u8>)>),
    /// Files the person drags over the page, drops there or pastes.
    Given {
        used: PageFilesUse,
        at: (u16, u16),
        files: Vec<(String, Vec<u8>)>,
    },
    Mouse(Vec<PageMouse>),
    /// What the person chose for a request of the page.
    Answer(cate_protocol::browser_host::PageAnswer),
}

/// A page read that returns data. Hosts without page controls report
/// `Unavailable`.
pub(crate) enum PageQuery {
    /// A key press with modifiers, answered with what the page did with it.
    Press(PageKeyPress),
    /// A script whose JSON result comes back.
    Script(String),
    /// As `Script` in the frame of this number; without one, the function
    /// called on the elements of the frames. See `PAGE_FRAMES`.
    FrameScript(Option<u32>, String),
    /// A login field of the page; a `LoginReply` comes back as JSON.
    Login(cate_protocol::browser_host::LoginCommand),
    /// The viewport as RGBA.
    Capture,
    /// The pending dialog or file chooser and the console messages, as
    /// JSON; with `true` the host forgets the messages after the reply.
    Controls(u8),
}

pub(crate) enum PageAnswer {
    Pressed {
        used: PageKeyUse,
        copied: Option<String>,
    },
    Json(String),
    Rgba {
        width: u16,
        height: u16,
        pixels: Vec<u8>,
    },
}

#[derive(Clone, Copy)]
pub enum PdfPageAction {
    Select { start: (u16, u16), end: (u16, u16) },
    Copy,
    Click((u16, u16)),
}

#[derive(Default)]
pub struct PageObservations {
    pub history: Option<PageHistoryState>,
    pub favicon: Option<Option<PageFavicon>>,
    pub state: Option<PageState>,
    /// Pages this one opened, each reported once.
    pub opened: Vec<OpenedPage>,
    /// The page closed itself, reported once.
    pub closed: bool,
}

/// A file a page saves on this device.
pub struct SavedByPage {
    pub panel: Option<PanelId>,
    pub download: PageDownload,
    /// It is complete, and this window is the one that hands it on.
    pub ends_here: bool,
}

/// Where the Electron app saves them: the person's Downloads.
fn downloads_folder() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let folder = home.join("Downloads");
    (home.is_absolute() && std::fs::create_dir_all(&folder).is_ok()).then_some(folder)
}

/// How a page starts in its slot.
#[derive(Clone, Copy)]
pub struct PageSetup {
    /// Device pixels per CSS pixel in thousandths.
    pub scale: u16,
    /// The page another one opened, for a slot that has none yet.
    pub opened: Option<u64>,
}

enum PageTarget<'a> {
    Web {
        url: &'a str,
        opcode: u8,
        /// Device pixels per CSS pixel in thousandths.
        setup: PageSetup,
    },
    Pdf {
        origin: &'a PdfOrigin,
        scale: u16,
        changed_only: bool,
    },
}

/// An authenticated browser surface and its exact outstanding control grant.
pub struct MacosPageImport {
    native: BrokerFrame,
    document_loaded: bool,
    document_title: Option<String>,
    renderer: RendererStatus,
}

impl MacosPageImport {
    pub fn supports_wheel_input(&self) -> bool {
        self.renderer.supports_page_scroll()
    }

    pub fn supports_primary_click(&self) -> bool {
        self.renderer.supports_page_click()
    }

    /// Whether the page takes the whole mouse.
    pub fn supports_mouse(&self) -> bool {
        self.renderer.supports_page_events()
    }

    pub fn supports_keyboard_input(&self) -> bool {
        self.renderer.supports_page_keyboard()
    }

    pub fn supports_reload(&self) -> bool {
        self.renderer.supports_page_reload()
    }

    pub fn document_loaded(&self) -> bool {
        self.renderer.supports_document_outcomes() && self.document_loaded
    }

    pub fn document_title(&self) -> Option<&str> {
        self.document_title.as_deref()
    }

    /// The picture itself, which the host leaves alone while this buffer or a
    /// frame drawn with it lives. The buffer stays on its thread.
    pub fn into_buffer(self) -> io::Result<CFRetained<CVPixelBuffer>> {
        self.native.into_pixel_buffer()
    }
}

impl MacosPageHost {
    /// The workspace owner supplies an existing private profile directory.
    pub async fn launch(
        profile: &Path,
        pdf_assets: Option<&Path>,
        diagram_assets: Option<&Path>,
        connector: &PageConnector,
    ) -> io::Result<Self> {
        Ok(Self(
            BrowserHost::launch_page(
                profile,
                stages(pdf_assets, diagram_assets),
                connector.page_launch(),
            )
            .await?,
        ))
    }

    pub fn pid(&self) -> u32 {
        let HostProcess::Page(process) = &self.0.process else {
            unreachable!("explicit page launch only owns a brokered host");
        };
        process.broker.pid()
    }

    pub fn set_demand(&mut self, demand: Option<FrameDemand>) {
        if let Some(control) = &mut self.0.control {
            control.set_demand(demand);
        }
    }

    pub async fn pull(
        &mut self,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        url: &str,
    ) -> io::Result<Option<MacosPageImport>> {
        let HostProcess::Page(process) = &self.0.process else {
            return Err(no_host());
        };
        let launch = process.launch.clone();
        Ok(
            match self
                .0
                .pull_frame(
                    &launch,
                    demand,
                    width,
                    height,
                    PageTarget::Web {
                        url,
                        opcode: PULL_PAGE_FRAME,
                        setup: PageSetup {
                            scale: 1000,
                            opened: None,
                        },
                    },
                )
                .await?
            {
                BrowserPagePull::Frame(frame) => Some(frame),
                _ => None,
            },
        )
    }

    pub async fn shutdown(self) -> io::Result<()> {
        self.0.shutdown().await
    }
}

impl BrowserHost {
    pub(super) async fn launch_page(
        profile: &Path,
        stages: ResourceStages,
        launch: PageLaunch,
    ) -> io::Result<Self> {
        if !launch.is_live() {
            return Err(no_host());
        }
        let (port, token) = launch.details();
        let direct = launch.is_direct();
        let native = bounded_broker_launch(MacOsBrowserBroker::launch(
            profile,
            stages.pdf.as_deref(),
            stages.diagram.as_deref(),
            direct,
            port,
            token,
        ))
        .await?;
        let input: BrowserInput = Box::new(native.input);
        let output: BrowserOutput = Box::new(native.output);
        let mut process = HostProcess::Page(PageProcess {
            broker: native.broker,
            launch,
            direct,
            proxy: None,
            saves: false,
            taken_downloads: BTreeSet::new(),
            navigation: None,
            pdf_navigation: None,
            pdf_scale: None,
            renderer: None,
            retained: RetainedPages::default(),
            news: PageNewsDesk::open(native.events),
        });
        let control: BrowserControl = match BrowserFrameProbe::connect(input, output).await {
            Ok(control) => control,
            Err(error) => {
                // The broker already owns a child that may have opened the profile.
                // Keep the startup slot until its bounded reap has been attempted.
                let _ = process.reap().await;
                return Err(page_error("control-handshake", error));
            }
        };
        Ok(Self::accepted(process, control, stages))
    }

    /// Cancellation and framing errors close the control writer.
    async fn pull_frame(
        &mut self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        target: PageTarget<'_>,
    ) -> io::Result<BrowserPagePull> {
        self.drain_query()
            .await
            .map_err(|error| page_error("control-drain", error))?;
        let renderer = self
            .page_renderer()
            .await
            .map_err(|error| page_error("renderer-status", error))?;
        let (setup, pdf_scale) = match target {
            PageTarget::Web { setup, .. } => (Some(setup), None),
            PageTarget::Pdf { scale, .. } => (None, Some(scale)),
        };
        let (payload, mut opcode, pdf) = match target {
            PageTarget::Web { url, opcode, .. } => (url, opcode, None),
            PageTarget::Pdf {
                origin,
                changed_only,
                ..
            } => {
                if !renderer.supports_pdf_frames() {
                    return Ok(BrowserPagePull::Unavailable);
                }
                if !matches!(&self.pdf, PdfState::Open(current) if current == origin) {
                    return Ok(BrowserPagePull::Stale);
                }
                let opcode = if changed_only {
                    PULL_CHANGED_PDF_FRAME
                } else {
                    PULL_PDF_FRAME
                };
                (origin.as_str(), opcode, Some(origin))
            }
        };
        if opcode == PULL_CHANGED_PAGE_FRAME && !renderer.supports_page_updates() {
            return Ok(BrowserPagePull::Unavailable);
        }
        let adopt = opcode == ADOPT_PAGE_FRAME;
        if adopt && !renderer.supports_page_navigation() {
            return Ok(BrowserPagePull::Stale);
        }
        let HostProcess::Page(process) = &mut self.process else {
            return Err(no_host());
        };
        let mut control = self.control.take().ok_or_else(no_host)?;
        let proxy = launch.proxy();
        if process.direct
            && renderer.supports_page_events()
            && process.proxy.as_ref() != Some(&proxy)
        {
            // Before any page of it loads.
            let told = web_proxy::direct(&proxy)?;
            let applied = control
                .set_page_proxy(&told)
                .await
                .map_err(|error| page_error("page-control", error))?;
            if applied != PageScrollOutcome::Applied {
                return Err(page_error("page-proxy", io::ErrorKind::InvalidInput.into()));
            }
            process.proxy = Some(proxy);
        }
        if renderer.supports_page_events() && !std::mem::replace(&mut process.saves, true) {
            // Without the folder there are no downloads.
            if let Some(folder) = downloads_folder() {
                control
                    .save_downloads_in(&folder)
                    .await
                    .map_err(|error| page_error("page-control", error))?;
            }
        }
        let slot = if renderer.supports_page_slots() {
            let route = if pdf.is_some() {
                RetainedPages::select_pdf(&mut control).await
            } else {
                process
                    .retained
                    .select(&mut control, launch, demand, adopt)
                    .await
            };
            match route.map_err(|error| page_error("page-slot", error))? {
                SlotRoute::Selected(id) => id,
                SlotRoute::Rejected(status) => {
                    self.control = Some(control);
                    return Ok(match status {
                        PageScrollOutcome::Busy => BrowserPagePull::Busy,
                        PageScrollOutcome::Unavailable => BrowserPagePull::Unavailable,
                        PageScrollOutcome::Stale => BrowserPagePull::Stale,
                        PageScrollOutcome::Applied => unreachable!("applied slot selected"),
                    });
                }
            }
        } else if !process.claim(launch) {
            // Without slots the host has one implicit page: one window
            // keeps it until that window closes.
            self.control = Some(control);
            return Ok(BrowserPagePull::Busy);
        } else {
            None
        };
        if let (
            Some(id),
            Some(PageSetup {
                opened: Some(opened),
                ..
            }),
        ) = (slot, setup)
            && process.retained.by_id_mut(id).navigation.is_none()
        {
            // It loads the address itself if the opened page is gone.
            control
                .take_opened_page(opened)
                .await
                .map_err(|error| page_error("page-control", error))?;
        }
        if let (Some(id), Some(PageSetup { scale, .. })) = (slot, setup)
            && renderer.supports_page_events()
            && process.retained.by_id_mut(id).scale != Some(scale)
        {
            // Before the frame, so a page never sees another size first.
            let applied = control
                .set_page_zoom(0, scale)
                .await
                .map_err(|error| page_error("page-control", error))?;
            if applied != PageScrollOutcome::Applied {
                self.control = Some(control);
                return Ok(BrowserPagePull::Busy);
            }
            process.retained.by_id_mut(id).scale = Some(scale);
        }
        if let Some(scale) = pdf_scale
            && renderer.supports_page_events()
            && process.pdf_scale != Some(scale)
        {
            let applied = control
                .set_page_zoom(0, scale)
                .await
                .map_err(|error| page_error("page-control", error))?;
            if applied != PageScrollOutcome::Applied {
                self.control = Some(control);
                return Ok(BrowserPagePull::Busy);
            }
            process.pdf_scale = Some(scale);
        }
        process
            .news
            .assign(slot.map_or(0, NonZeroU64::get), &demand.panel, demand.tab);
        let (current, displayed, shared_navigation) = if let Some(id) = slot {
            let page = process.retained.by_id_mut(id);
            if opcode == PULL_CHANGED_PAGE_FRAME
                && page
                    .taken_by
                    .as_ref()
                    .is_some_and(|(window, host)| !window.matches(launch) || *host != demand.host)
            {
                // Another window took the picture this one has not seen.
                opcode = PULL_PAGE_FRAME;
            }
            (
                &mut page.navigation,
                Some(&mut page.displayed),
                page.launch.retains_pages(),
            )
        } else {
            (&mut process.navigation, None, false)
        };
        let previous_pdf = if slot.is_none() {
            process.pdf_navigation.as_ref()
        } else {
            None
        };
        if adopt
            && (previous_pdf.is_some()
                || !current.as_ref().is_some_and(|(last, _)| {
                    last.attachment == demand.attachment
                        && last.panel == demand.panel
                        && last.tab == demand.tab
                        && last.host == demand.host
                        && last.navigation.checked_add(1) == Some(demand.navigation)
                }))
        {
            self.control = Some(control);
            return Ok(BrowserPagePull::Stale);
        }
        if opcode == PULL_CHANGED_PAGE_FRAME && current.is_none() {
            // A fresh slot or a replacement host has no frame to compare,
            // e.g. after the window that launched the shared host closed.
            opcode = PULL_PAGE_FRAME;
        }
        let navigation = match &*current {
            Some((last, sequence))
                if same_page(last, demand, shared_navigation) && previous_pdf == pdf =>
            {
                *sequence
            }
            Some((_, sequence)) => sequence
                .checked_add(1)
                .ok_or_else(|| io::Error::other("browser navigation sequence exhausted"))?,
            None => 1,
        };
        if let Some(displayed) = displayed
            && !current.as_ref().is_some_and(|(last, _)| last == demand)
        {
            *displayed = false;
        }
        if !adopt {
            *current = Some((demand.clone(), navigation));
            if slot.is_none() {
                process.pdf_navigation = pdf.cloned();
            }
        }
        let frame = match control
            .pull_page_record(demand, navigation, width, height, payload, opcode)
            .await
            .map_err(|error| page_error("page-control", error))?
        {
            ProbePull::Frame(frame) => frame,
            response => {
                self.control = Some(control);
                return Ok(match response {
                    ProbePull::Unchanged => BrowserPagePull::Unchanged,
                    ProbePull::Unavailable => BrowserPagePull::Unavailable,
                    ProbePull::Busy => BrowserPagePull::Busy,
                    ProbePull::Navigation(url) => BrowserPagePull::Navigation(url),
                    ProbePull::Stale => BrowserPagePull::Stale,
                    ProbePull::Frame(_) => unreachable!(),
                });
            }
        };
        if frame.document_title().is_some() && !renderer.supports_document_titles() {
            return Err(page_error(
                "page-control",
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected browser title capability",
                ),
            ));
        }
        let native = timeout(
            DEADLINE,
            process
                .broker
                .receive_frame(frame.sequence(), width.into(), height.into()),
        )
        .await
        .map_err(io::Error::other)
        .flatten()
        .map_err(|error| page_error("surface-receive", error))?;
        if native.sequence != frame.sequence() {
            return Err(page_error(
                "surface-receive",
                io::Error::new(io::ErrorKind::InvalidData, "browser frame sequence changed"),
            ));
        }
        if adopt {
            *current = Some((demand.clone(), navigation));
        }
        let document_loaded = frame.document_loaded();
        let document_title = frame.document_title().map(str::to_owned);
        control
            .finish(frame, Some(()))
            .await
            .map_err(|error| page_error("page-control", error))?;
        if let Some(id) = slot {
            let page = process.retained.by_id_mut(id);
            page.taken_by = Some((launch.clone(), demand.host));
            page.displayed = true;
        }
        self.control = Some(control);
        Ok(BrowserPagePull::Frame(MacosPageImport {
            native,
            document_loaded,
            document_title,
            renderer,
        }))
    }

    async fn page_renderer(&mut self) -> io::Result<RendererStatus> {
        let HostProcess::Page(process) = &self.process else {
            return Err(no_host());
        };
        if let Some(renderer) = process.renderer {
            return Ok(renderer);
        }
        let renderer = self.renderer_status().await?;
        if let HostProcess::Page(process) = &mut self.process {
            process.renderer = Some(renderer);
        }
        Ok(renderer)
    }

    async fn select_page_input(
        &mut self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        displayed_only: bool,
    ) -> io::Result<Result<(u64, RendererStatus), PageScrollOutcome>> {
        let HostProcess::Page(process) = &self.process else {
            return Ok(Err(PageScrollOutcome::Stale));
        };
        let (slot, current) = if let Some(page) = process.retained.matching(launch, demand) {
            (
                Some(page.id),
                page.navigation
                    .as_ref()
                    .filter(|_| page.displayed || !displayed_only),
            )
        } else {
            if !process.launch.matches(launch) {
                return Ok(Err(PageScrollOutcome::Stale));
            }
            if let Some(origin) = &process.pdf_navigation
                && !matches!(&self.pdf, PdfState::Open(current) if current == origin)
            {
                return Ok(Err(PageScrollOutcome::Stale));
            }
            let implicit_visible = self
                .control
                .as_ref()
                .is_some_and(|control| control.displayed().is_some());
            (
                None,
                process.navigation.as_ref().filter(|_| implicit_visible),
            )
        };
        let Some((_, navigation)) = current.filter(|(current, _)| current == demand) else {
            return Ok(Err(PageScrollOutcome::Stale));
        };
        let navigation = *navigation;
        self.drain_query().await?;
        let renderer = self.page_renderer().await?;
        let control = self.control.as_mut().ok_or_else(no_host)?;
        if renderer.supports_page_slots() {
            let selected = control.select_page_slot(slot).await?;
            if selected != PageScrollOutcome::Applied {
                return Ok(Err(selected));
            }
        }
        Ok(Ok((navigation, renderer)))
    }

    async fn page_input(
        &mut self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        input: PageInput,
    ) -> io::Result<PageScrollOutcome> {
        // A page may ask before it has drawn, or while it has another size.
        let displayed_only = !matches!(
            input,
            PageInput::Answer(_)
                | PageInput::Files(_)
                | PageInput::Reload
                | PageInput::ForceReload
                | PageInput::Stop
        );
        let (navigation, renderer) = match self
            .select_page_input(launch, demand, displayed_only)
            .await?
        {
            Ok(selected) => selected,
            Err(status) => return Ok(status),
        };
        let control = self.control.as_mut().ok_or_else(no_host)?;
        match input {
            PageInput::ForceReload if renderer.supports_page_controls() => {
                control.force_reload_page(navigation).await
            }
            PageInput::Click { x, y } if renderer.supports_page_click() => {
                control
                    .click_page(PageClickRequest { navigation, x, y })
                    .await
            }
            PageInput::Scroll { x, y, dx, dy } if renderer.supports_page_scroll() => {
                control
                    .scroll_page(PageScrollRequest {
                        navigation,
                        x,
                        y,
                        delta_x: dx,
                        delta_y: dy,
                    })
                    .await
            }
            PageInput::Key(key) if renderer.supports_page_keyboard() => {
                control.key_page(navigation, &key).await
            }
            PageInput::Reload if renderer.supports_page_reload() => {
                control.reload_page(navigation).await
            }
            PageInput::Download(url) if renderer.supports_page_events() => {
                control.download_page(navigation, &url).await
            }
            PageInput::Stop if renderer.supports_page_events() => {
                control.stop_page(navigation).await
            }
            PageInput::Traverse(direction) if renderer.supports_page_slots() => {
                control.traverse_page(navigation, direction).await
            }
            PageInput::Pointer { x, y, pointer } if renderer.supports_page_controls() => {
                control.pointer_page(navigation, x, y, pointer).await
            }
            PageInput::Dialog { accept, text } if renderer.supports_page_controls() => {
                control
                    .answer_page_dialog(navigation, accept, text.as_deref())
                    .await
            }
            PageInput::Mouse(events) if renderer.supports_page_events() => {
                control.mouse_page(navigation, &events).await
            }
            PageInput::Answer(answer) if renderer.supports_page_events() => {
                control.answer_page_request(navigation, &answer).await
            }
            PageInput::Files(files) if renderer.supports_page_controls() => {
                control.answer_page_files(navigation, &files).await
            }
            PageInput::Given { used, at, files } if renderer.supports_page_events() => {
                control.give_page_files(navigation, used, at, &files).await
            }
            _ => Ok(PageScrollOutcome::Unavailable),
        }
    }

    async fn page_query(
        &mut self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        query: PageQuery,
    ) -> io::Result<Result<PageAnswer, PageScrollOutcome>> {
        let (navigation, renderer) = match self.select_page_input(launch, demand, true).await? {
            Ok(selected) => selected,
            Err(status) => return Ok(Err(status)),
        };
        let supported = match query {
            PageQuery::Press(_) => renderer.supports_page_keyboard(),
            _ => renderer.supports_page_controls(),
        };
        if !supported {
            return Ok(Err(PageScrollOutcome::Unavailable));
        }
        let control = self.control.as_mut().ok_or_else(no_host)?;
        Ok(match query {
            PageQuery::Press(press) => control
                .press_page(navigation, &press)
                .await?
                .map(|(used, copied)| PageAnswer::Pressed { used, copied }),
            PageQuery::Script(script) => control
                .evaluate_page_script(navigation, &script)
                .await?
                .map(PageAnswer::Json),
            PageQuery::FrameScript(frame, script) => control
                .frame_script(navigation, frame, &script)
                .await?
                .map(PageAnswer::Json),
            PageQuery::Login(command) => control
                .page_login(navigation, &command)
                .await?
                .map(PageAnswer::Json),
            PageQuery::Capture => {
                control
                    .capture_page(navigation)
                    .await?
                    .map(|(width, height, pixels)| PageAnswer::Rgba {
                        width,
                        height,
                        pixels,
                    })
            }
            PageQuery::Controls(flags) => control
                .page_controls(navigation, flags)
                .await?
                .map(PageAnswer::Json),
        })
    }

    async fn hide_page(
        &mut self,
        launch: &PageLaunch,
        panel: &PanelId,
        tab: u64,
    ) -> io::Result<()> {
        self.drain_query().await?;
        let (HostProcess::Page(process), Some(control)) =
            (&mut self.process, self.control.as_mut())
        else {
            return Err(no_host());
        };
        for page in &mut process.retained.0 {
            if page.panel == *panel && page.tab == tab {
                for view in &mut page.views {
                    view.visible &= !view.launch.matches(launch);
                }
                page.draw_if_seen(control).await?;
            }
        }
        Ok(())
    }

    async fn retire_window_slots(&mut self, launch: &PageLaunch) -> io::Result<()> {
        if !matches!(&self.process, HostProcess::Page(process)
            if process.retained.0.iter().any(|page| page.launch.matches(launch)))
        {
            return Ok(());
        }
        self.drain_query().await?;
        let (HostProcess::Page(process), Some(control)) =
            (&mut self.process, self.control.as_mut())
        else {
            return Err(no_host());
        };
        process.retained.retire_window(control, launch).await
    }
}

impl BrowserHosts {
    pub(crate) async fn page_slot_capability(
        &self,
        directory: &Path,
        launch: &PageLaunch,
    ) -> io::Result<Option<bool>> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(None);
        };
        let entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        let Some(WorkspaceHost::Running(host)) = entry.as_ref() else {
            return Ok(None);
        };
        match &host.process {
            HostProcess::Page(process) if process.serves(launch) => {
                Ok(process.renderer.map(RendererStatus::supports_page_slots))
            }
            _ => Ok(None),
        }
    }

    /// What changes on the pages of this connector's host, once it runs.
    pub(crate) async fn page_news(
        &self,
        directory: &Path,
        launch: &PageLaunch,
    ) -> io::Result<Option<PageNews>> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(None);
        };
        let entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        Ok(match entry.as_ref() {
            Some(WorkspaceHost::Running(host)) => match &host.process {
                HostProcess::Page(process) if process.serves(launch) => {
                    Some(process.news.subscribe())
                }
                _ => None,
            },
            _ => None,
        })
    }

    /// The files pages of this host save, after `cancel` ended these. With
    /// `hand_on`, the caller takes over those that are now complete.
    pub(crate) async fn page_downloads(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        cancel: &[u64],
        hand_on: bool,
    ) -> io::Result<Vec<SavedByPage>> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(Vec::new());
        };
        let mut entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(Vec::new());
        };
        if !matches!(&host.process, HostProcess::Page(process) if process.serves(launch)) {
            return Ok(Vec::new());
        }
        host.drain_query().await?;
        let (HostProcess::Page(process), Some(control)) =
            (&mut host.process, host.control.as_mut())
        else {
            return Err(no_host());
        };
        for id in cancel {
            // It may have ended by itself.
            control.cancel_page_download(*id).await?;
        }
        let downloads = control.page_downloads().await?;
        Ok(downloads
            .into_iter()
            .map(|download| SavedByPage {
                panel: process
                    .retained
                    .0
                    .iter()
                    .find(|page| page.id.get() == download.slot)
                    .map(|page| page.panel.clone()),
                ends_here: hand_on
                    && download.state == PageDownloadState::Completed
                    && process.taken_downloads.insert(download.id),
                download,
            })
            .collect())
    }

    /// The title of a tab in the back that this window showed.
    pub(crate) async fn page_title(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        panel: &PanelId,
        tab: u64,
    ) -> io::Result<Option<String>> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(None);
        };
        let mut entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(None);
        };
        host.drain_query().await?;
        let (HostProcess::Page(process), Some(control)) =
            (&mut host.process, host.control.as_mut())
        else {
            return Ok(None);
        };
        let page =
            process.retained.0.iter().find(|page| {
                process.launch.matches(launch) && page.panel == *panel && page.tab == tab
            });
        match page {
            Some(page) => control.page_title(page.id.get()).await,
            None => Ok(None),
        }
    }

    /// Ends pages no window showed for `idle` and that lose nothing by it,
    /// as the Electron app does. `keep` names tabs an agent works on or the
    /// person pinned.
    pub(crate) async fn release_idle_pages(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        keep: &BTreeSet<(PanelId, u64)>,
        pinned: &BTreeSet<(PanelId, u64)>,
        idle: Duration,
    ) -> io::Result<()> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(());
        };
        let mut entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(());
        };
        host.drain_query().await?;
        let (HostProcess::Page(process), Some(control)) =
            (&mut host.process, host.control.as_mut())
        else {
            return Ok(());
        };
        if !process.launch.matches(launch) {
            return Ok(());
        }
        let now = Instant::now();
        let mut due = Vec::new();
        for page in &mut process.retained.0 {
            let tab = (page.panel.clone(), page.tab);
            page.driven |= keep.contains(&tab);
            let seen = page
                .views
                .iter()
                .any(|view| view.visible && view.launch.is_live());
            if seen {
                page.unseen_since = None;
                continue;
            }
            let since = *page.unseen_since.get_or_insert(now);
            // A page that could go back cannot be loaded again as it was.
            let history = page
                .history_observed
                .as_ref()
                .is_some_and(|(_, history)| !history.back && !history.forward);
            if !page.driven
                && !pinned.contains(&tab)
                && history
                && now.duration_since(since) >= idle
                && let Some((_, navigation)) = page.navigation
            {
                due.push((page.id, navigation));
            }
        }
        for (id, navigation) in due {
            if control.select_page_slot(Some(id)).await? != PageScrollOutcome::Applied
                || !loses_nothing(control, navigation).await?
                || control.retire_page_slot(id).await? != PageScrollOutcome::Applied
            {
                // Asked again after another idle time.
                if let Some(page) = process.retained.0.iter_mut().find(|page| page.id == id) {
                    page.unseen_since = Some(now);
                }
                continue;
            }
            process.retained.0.retain(|page| page.id != id);
        }
        Ok(())
    }

    /// This window no longer shows that tab.
    pub(crate) async fn hide_page(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        panel: &PanelId,
        tab: u64,
    ) -> io::Result<()> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(());
        };
        let mut entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        match entry.as_mut() {
            Some(WorkspaceHost::Running(host)) if matches!(&host.process, HostProcess::Page(process) if process.serves(launch)) => {
                host.hide_page(launch, panel, tab).await
            }
            _ => Ok(()),
        }
    }

    // The worker polls its connector independently of the profile slot.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn pull_page(
        &self,
        executable: &Path,
        directory: PathBuf,
        pdf: Option<&Path>,
        diagram: Option<&Path>,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        setup: PageSetup,
        url: &str,
        changed_only: bool,
    ) -> io::Result<BrowserPagePull> {
        let mut entry = self
            .launch_slot(&directory)
            .await
            .map_err(|error| page_error("profile-slot", error))?;
        let host = Self::ensure_mode(
            &mut entry,
            executable,
            directory,
            stages(pdf, diagram),
            HostLaunch::Page(launch.clone()),
        )
        .await?;
        let opcode = if changed_only {
            PULL_CHANGED_PAGE_FRAME
        } else {
            PULL_PAGE_FRAME
        };
        host.pull_frame(
            launch,
            demand,
            width,
            height,
            PageTarget::Web { url, opcode, setup },
        )
        .await
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn open_page_pdf(
        &self,
        executable: &Path,
        directory: PathBuf,
        pdf: &Path,
        diagram: Option<&Path>,
        launch: &PageLaunch,
        length: u64,
        source: impl AsyncRead + Unpin,
    ) -> io::Result<PdfOrigin> {
        let mut entry = self.launch_slot(&directory).await?;
        let host = Self::ensure_mode(
            &mut entry,
            executable,
            directory,
            stages(Some(pdf), diagram),
            HostLaunch::Page(launch.clone()),
        )
        .await?;
        let claimed = match &mut host.process {
            HostProcess::Page(process) => process.claim(launch),
            _ => false,
        };
        if !claimed {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another window is showing the workspace browser",
            ));
        }
        if !host.page_renderer().await?.supports_pdf_frames() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "native PDF renderer is unavailable",
            ));
        }
        host.replace_pdf_snapshot(length, source).await
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn pull_pdf(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        scale: u16,
        origin: &PdfOrigin,
        changed_only: bool,
    ) -> io::Result<BrowserPagePull> {
        self.pull_running_frame(
            directory,
            launch,
            demand,
            width,
            height,
            PageTarget::Pdf {
                origin,
                scale,
                changed_only,
            },
        )
        .await
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn adopt_page(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        setup: PageSetup,
        url: &str,
    ) -> io::Result<BrowserPagePull> {
        self.pull_running_frame(
            directory,
            launch,
            demand,
            width,
            height,
            PageTarget::Web {
                url,
                opcode: ADOPT_PAGE_FRAME,
                setup,
            },
        )
        .await
    }

    async fn pull_running_frame(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        target: PageTarget<'_>,
    ) -> io::Result<BrowserPagePull> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(BrowserPagePull::Stale);
        };
        let mut entry = timeout(DEADLINE, slot.lock()).await.map_err(|_| {
            page_error(
                "profile-slot",
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "browser control admission deadline",
                ),
            )
        })?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(BrowserPagePull::Stale);
        };
        let exclusive = matches!(target, PageTarget::Pdf { .. });
        if !matches!(&host.process, HostProcess::Page(process)
            if process.serves(launch) && (!exclusive || process.launch.matches(launch)))
        {
            return Ok(BrowserPagePull::Stale);
        }
        host.pull_frame(launch, demand, width, height, target).await
    }

    pub(crate) async fn page_input(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
        input: PageInput,
    ) -> io::Result<PageScrollOutcome> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(PageScrollOutcome::Stale);
        };
        let mut entry = timeout(DEADLINE, slot.lock()).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "browser control admission deadline",
            )
        })?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(PageScrollOutcome::Stale);
        };
        if !matches!(&host.process, HostProcess::Page(process) if process.serves(launch)) {
            return Ok(PageScrollOutcome::Stale);
        }
        host.page_input(launch, demand, input).await
    }

    pub(crate) async fn page_query(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
        query: PageQuery,
    ) -> io::Result<Result<PageAnswer, PageScrollOutcome>> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(Err(PageScrollOutcome::Stale));
        };
        let mut entry = timeout(DEADLINE, slot.lock()).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "browser control admission deadline",
            )
        })?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(Err(PageScrollOutcome::Stale));
        };
        if !matches!(&host.process, HostProcess::Page(process) if process.serves(launch)) {
            return Ok(Err(PageScrollOutcome::Stale));
        }
        host.page_query(launch, demand, query).await
    }

    pub(crate) async fn page_observations(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
    ) -> io::Result<PageObservations> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(PageObservations::default());
        };
        let mut entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(PageObservations::default());
        };
        let id = match &host.process {
            HostProcess::Page(process) if process.serves(launch) => process
                .retained
                .matching(launch, demand)
                .map(|page| page.id),
            _ => None,
        };
        let Some(id) = id else {
            return Ok(PageObservations::default());
        };
        let Ok((navigation, renderer)) = host.select_page_input(launch, demand, false).await?
        else {
            return Ok(PageObservations::default());
        };
        if !renderer.supports_page_slots() {
            return Ok(PageObservations::default());
        }
        let HostProcess::Page(process) = &mut host.process else {
            unreachable!()
        };
        let news = process.news.state_revision(&demand.panel, demand.tab);
        let page = process.retained.by_id_mut(id);
        let asked = Some((demand.clone(), news));
        if page.observed == asked {
            return Ok(PageObservations::default());
        }
        let revision = page
            .favicon_observed
            .filter(|(nav, _)| *nav == navigation)
            .map_or(0, |(_, revision)| revision);
        let control = host.control.as_mut().ok_or_else(no_host)?;
        // First, as the host tells of every change after this answer.
        let mut state = if renderer.supports_page_events() {
            control.page_state(navigation).await?
        } else {
            None
        };
        let history = control.page_history(navigation).await?.filter(|history| {
            page.history_observed
                .as_ref()
                .is_none_or(|(last, state)| last != demand || state != history)
        });
        if let Some(history) = history {
            page.history_observed = Some((demand.clone(), history));
        }
        let favicon = control
            .page_favicon(navigation, revision)
            .await?
            .map(|(revision, icon)| {
                page.favicon_observed = Some((navigation, revision));
                icon
            });
        let mut opened = Vec::new();
        let mut closed = false;
        if let Some(state) = &mut state {
            // Their numbers grow.
            opened = std::mem::take(&mut state.opened);
            opened.retain(|one| one.id > page.opened);
            page.opened = opened.iter().map(|one| one.id).fold(page.opened, u64::max);
            closed = state.closed && !page.closed;
            page.closed = state.closed;
        }
        page.observed = asked;
        let state = state.filter(|state| {
            page.state_observed
                .as_ref()
                .is_none_or(|(last, seen)| last != demand || seen != state)
        });
        if let Some(state) = &state {
            page.state_observed = Some((demand.clone(), state.clone()));
        }
        Ok(PageObservations {
            history,
            favicon,
            state,
            opened,
            closed,
        })
    }

    pub(crate) async fn pdf_interaction(
        &self,
        directory: &Path,
        launch: &PageLaunch,
        demand: &FrameDemand,
        expected: &PdfOrigin,
        action: PdfPageAction,
    ) -> io::Result<PdfInteractionOutcome> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(PdfInteractionOutcome::Stale);
        };
        let mut entry = timeout(DEADLINE, slot.lock())
            .await
            .map_err(io::Error::other)?;
        let Some(WorkspaceHost::Running(host)) = entry.as_mut() else {
            return Ok(PdfInteractionOutcome::Stale);
        };
        if !matches!(&host.process, HostProcess::Page(process)
            if process.launch.is_live() && process.launch.matches(launch)
                && process.pdf_navigation.as_ref() == Some(expected))
            || !matches!(&host.pdf, PdfState::Open(origin) if origin == expected)
        {
            return Ok(PdfInteractionOutcome::Stale);
        }
        let Ok((navigation, renderer)) = host.select_page_input(launch, demand, true).await? else {
            return Ok(PdfInteractionOutcome::Stale);
        };
        if !renderer.supports_pdf_frames() {
            return Ok(PdfInteractionOutcome::Unavailable);
        }
        let origin = expected
            .as_str()
            .as_bytes()
            .try_into()
            .map_err(io::Error::other)?;
        let target = PdfInteractionTarget { navigation, origin };
        let request = match action {
            PdfPageAction::Select { start, end } => {
                PdfInteractionRequest::Select { target, start, end }
            }
            PdfPageAction::Copy => PdfInteractionRequest::Copy { target },
            PdfPageAction::Click(point) => PdfInteractionRequest::Click { target, point },
        };
        host.control
            .as_mut()
            .ok_or_else(no_host)?
            .interact_pdf(request)
            .await
    }

    pub(crate) async fn close_page_host(
        &self,
        directory: &Path,
        launch: &PageLaunch,
    ) -> io::Result<()> {
        let Some(slot) = self.hosts.lock().await.get(directory).cloned() else {
            return Ok(());
        };
        let mut entry = slot.lock().await;
        if matches!(
            entry.as_ref(),
            Some(WorkspaceHost::Starting { mode, .. })
                if !matches!(mode, HostLaunch::Page(starting)
                    if window_close(starting, launch) == WindowClose::Host)
        ) {
            return Ok(());
        }
        let Some(host) = resolve_host(&mut entry).await? else {
            return Ok(());
        };
        let HostProcess::Page(process) = &host.process else {
            return Ok(());
        };
        match window_close(&process.launch, launch) {
            WindowClose::Host => close_host(&mut entry).await,
            // Other windows still show this profile, whichever window
            // launched it: release only this window's views.
            WindowClose::Slots => host.retire_window_slots(launch).await,
            WindowClose::Nothing => Ok(()),
        }
    }
}

fn stages(pdf: Option<&Path>, diagram: Option<&Path>) -> ResourceStages {
    ResourceStages {
        pdf: pdf.map(Path::to_owned),
        diagram: diagram.map(Path::to_owned),
    }
}

fn same_page(last: &FrameDemand, next: &FrameDemand, shared_navigation: bool) -> bool {
    last.panel == next.panel
        && last.tab == next.tab
        && last.navigation == next.navigation
        && (shared_navigation || (last.attachment == next.attachment && last.host == next.host))
}

#[cfg(test)]
mod phase2_browser_memory_policy;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::browser_host::{OPEN_PAGE_SLOT, RETIRE_PAGE_SLOT, SELECT_PAGE_SLOT};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex, split};

    #[tokio::test]
    async fn retained_panel_switch_preserves_its_navigation_and_a_pdf_leaves_the_pages_alone() {
        let (client, host) = duplex(64);
        let (reader, writer) = split(client);
        let mut control = BrowserControl::accepted(Box::new(writer), Box::new(reader));
        let (mut reader, mut writer) = split(host);
        let fake_host = async {
            for (opcode, selector, opened) in [
                (OPEN_PAGE_SLOT, None, Some(1_u64)),
                (SELECT_PAGE_SLOT, Some(1), None),
                (OPEN_PAGE_SLOT, None, Some(2)),
                (SELECT_PAGE_SLOT, Some(2), None),
                (SELECT_PAGE_SLOT, Some(1), None),
                (SELECT_PAGE_SLOT, Some(0), None),
            ] {
                assert_eq!(reader.read_u8().await.unwrap(), opcode);
                if let Some(selector) = selector {
                    assert_eq!(reader.read_u64().await.unwrap(), selector);
                }
                writer.write_u8(0).await.unwrap();
                if let Some(id) = opened {
                    writer.write_u64(id).await.unwrap();
                }
            }
        };
        let connector = PageConnector::bind((std::net::Ipv4Addr::LOCALHOST, 0).into(), [7; 32])
            .await
            .unwrap();
        let launch = connector.page_launch();
        let desktop = async {
            let first = FrameDemand {
                attachment: 1,
                panel: PanelId::new("one").unwrap(),
                tab: 1,
                navigation: 1,
                viewport: 1,
                host: 1,
            };
            let second = FrameDemand {
                panel: PanelId::new("two").unwrap(),
                ..first.clone()
            };
            let mut retained = RetainedPages::default();
            let a = NonZeroU64::new(1).unwrap();
            let b = NonZeroU64::new(2).unwrap();
            assert_eq!(
                retained
                    .select(&mut control, &launch, &first, false)
                    .await
                    .unwrap(),
                SlotRoute::Selected(Some(a))
            );
            retained.by_id_mut(a).navigation = Some((first.clone(), 42));
            retained.by_id_mut(a).displayed = true;
            assert_eq!(
                retained
                    .select(&mut control, &launch, &second, false)
                    .await
                    .unwrap(),
                SlotRoute::Selected(Some(b))
            );
            assert_eq!(
                retained
                    .select(&mut control, &launch, &first, true)
                    .await
                    .unwrap(),
                SlotRoute::Selected(Some(a))
            );
            assert_eq!(
                retained.matching(&launch, &first).unwrap().navigation,
                Some((first, 42))
            );
            assert!(!retained.matching(&launch, &second).unwrap().displayed);
            assert_eq!(
                RetainedPages::select_pdf(&mut control).await.unwrap(),
                SlotRoute::Selected(None)
            );
            assert_eq!(retained.0.len(), 2);
        };
        tokio::join!(fake_host, desktop);
    }

    /// Two windows showing one workspace share its host. Each keeps its own
    /// page slots: the other window can neither select, reclaim nor retire
    /// them, and its close retires only its own slots.
    #[tokio::test]
    async fn windows_sharing_a_host_cannot_take_or_close_each_others_pages() {
        const OK: u8 = 0;
        const UNAVAILABLE: u8 = 1;
        let (client, host) = duplex(256);
        let (reader, writer) = split(client);
        let mut control = BrowserControl::accepted(Box::new(writer), Box::new(reader));
        let (mut reader, mut writer) = split(host);
        let fake_host = async {
            for (opcode, selector, status, opened) in [
                // The first window opens and shows its page.
                (OPEN_PAGE_SLOT, None, OK, Some(1_u64)),
                (SELECT_PAGE_SLOT, Some(1), OK, None),
                // The second window shows the same panel in its own slot.
                (OPEN_PAGE_SLOT, None, OK, Some(2)),
                (SELECT_PAGE_SLOT, Some(2), OK, None),
                // The host is full: the second window reclaims its own slot,
                // never the first window's older one.
                (OPEN_PAGE_SLOT, None, UNAVAILABLE, None),
                (RETIRE_PAGE_SLOT, Some(2), OK, None),
                (OPEN_PAGE_SLOT, None, OK, Some(3)),
                (SELECT_PAGE_SLOT, Some(3), OK, None),
                // Full again for the first window: nothing of the second
                // window's is reclaimed, so the first reuses its own.
                (OPEN_PAGE_SLOT, None, UNAVAILABLE, None),
                (RETIRE_PAGE_SLOT, Some(1), OK, None),
                (OPEN_PAGE_SLOT, None, OK, Some(4)),
                (SELECT_PAGE_SLOT, Some(4), OK, None),
                // Closing the second window retires only its slot.
                (RETIRE_PAGE_SLOT, Some(3), OK, None),
            ] {
                assert_eq!(reader.read_u8().await.unwrap(), opcode);
                if let Some(selector) = selector {
                    assert_eq!(reader.read_u64().await.unwrap(), selector);
                }
                writer.write_u8(status).await.unwrap();
                if let Some(id) = opened {
                    writer.write_u64(id).await.unwrap();
                }
            }
        };
        let bind = || PageConnector::bind((std::net::Ipv4Addr::LOCALHOST, 0).into(), [7; 32]);
        let first_window = bind().await.unwrap();
        let second_window = first_window.lease();
        let first = first_window.page_launch();
        let second = second_window.page_launch();
        let desktop = async {
            // Both windows count their own attachments and hosts, so the
            // same panel arrives with an identical demand from each.
            let page = FrameDemand {
                attachment: 1,
                panel: PanelId::new("browser").unwrap(),
                tab: 1,
                navigation: 1,
                viewport: 1,
                host: 1,
            };
            let other_tab = FrameDemand {
                tab: 2,
                ..page.clone()
            };
            let id = |id| SlotRoute::Selected(NonZeroU64::new(id));
            let mut retained = RetainedPages::default();
            assert_eq!(
                retained
                    .select(&mut control, &first, &page, false)
                    .await
                    .unwrap(),
                id(1)
            );
            // Adoption cannot take over the first window's page.
            assert_eq!(
                retained
                    .select(&mut control, &second, &page, true)
                    .await
                    .unwrap(),
                SlotRoute::Rejected(PageScrollOutcome::Stale)
            );
            assert_eq!(
                retained
                    .select(&mut control, &second, &page, false)
                    .await
                    .unwrap(),
                id(2)
            );
            assert_eq!(retained.matching(&first, &page).unwrap().id.get(), 1);
            assert_eq!(retained.matching(&second, &page).unwrap().id.get(), 2);
            assert_eq!(
                retained
                    .select(&mut control, &second, &other_tab, false)
                    .await
                    .unwrap(),
                id(3)
            );
            assert_eq!(retained.matching(&first, &page).unwrap().id.get(), 1);
            assert_eq!(
                retained
                    .select(&mut control, &first, &other_tab, false)
                    .await
                    .unwrap(),
                id(4)
            );
            retained.retire_window(&mut control, &second).await.unwrap();
            assert!(retained.matching(&second, &other_tab).is_none());
            assert_eq!(retained.matching(&first, &other_tab).unwrap().id.get(), 4);
            assert_eq!(retained.0.len(), 1);
        };
        tokio::join!(fake_host, desktop);
    }

    #[tokio::test]
    async fn a_second_window_keeps_the_same_loaded_workspace_tab_when_the_first_closes() {
        let (client, host) = duplex(256);
        let (reader, writer) = split(client);
        let mut control = BrowserControl::accepted(Box::new(writer), Box::new(reader));
        let (mut reader, mut writer) = split(host);
        let fake_host = async {
            assert_eq!(reader.read_u8().await.unwrap(), OPEN_PAGE_SLOT);
            writer.write_u8(0).await.unwrap();
            writer.write_u64(1).await.unwrap();
            // Both views, including the surviving view after close, use the
            // original slot. The host hears once which one it is.
            assert_eq!(reader.read_u8().await.unwrap(), SELECT_PAGE_SLOT);
            assert_eq!(reader.read_u64().await.unwrap(), 1);
            writer.write_u8(0).await.unwrap();
            assert_eq!(reader.read_u8().await.unwrap(), OPEN_PAGE_SLOT);
            writer.write_u8(0).await.unwrap();
            writer.write_u64(2).await.unwrap();
            assert_eq!(reader.read_u8().await.unwrap(), SELECT_PAGE_SLOT);
            assert_eq!(reader.read_u64().await.unwrap(), 2);
            writer.write_u8(0).await.unwrap();
        };
        let first = PageConnector::bind((std::net::Ipv4Addr::LOCALHOST, 0).into(), [7; 32])
            .await
            .unwrap()
            .for_page_epoch(cate_model::EpochId::new("workspace").unwrap());
        let second = first.lease();
        let later_epoch = second
            .lease()
            .for_page_epoch(cate_model::EpochId::new("workspace-restarted").unwrap());
        let first_launch = first.page_launch();
        let second_launch = second.page_launch();
        let next_launch = later_epoch.page_launch();
        let desktop = async {
            let first_demand = FrameDemand {
                attachment: 1,
                panel: PanelId::new("browser").unwrap(),
                tab: 1,
                navigation: 2,
                viewport: 1,
                host: 1,
            };
            let second_demand = FrameDemand {
                attachment: 3,
                viewport: 9,
                host: 2,
                ..first_demand.clone()
            };
            let slot = NonZeroU64::new(1).unwrap();
            let mut retained = RetainedPages::default();
            assert_eq!(
                retained
                    .select(&mut control, &first_launch, &first_demand, false)
                    .await
                    .unwrap(),
                SlotRoute::Selected(Some(slot))
            );
            retained.by_id_mut(slot).navigation = Some((first_demand.clone(), 42));
            retained.by_id_mut(slot).displayed = true;
            assert!(retained.matching(&second_launch, &second_demand).is_none());
            assert_eq!(
                retained
                    .select(&mut control, &second_launch, &second_demand, false)
                    .await
                    .unwrap(),
                SlotRoute::Selected(Some(slot))
            );
            let page = retained.matching(&second_launch, &second_demand).unwrap();
            let (loaded, sequence) = page.navigation.as_ref().unwrap();
            assert!(same_page(
                loaded,
                &second_demand,
                page.launch.retains_pages()
            ));
            assert_eq!(*sequence, 42);
            drop(first);
            retained
                .retire_window(&mut control, &first_launch)
                .await
                .unwrap();
            assert!(retained.matching(&first_launch, &first_demand).is_none());
            assert_eq!(
                retained
                    .select(&mut control, &second_launch, &second_demand, false)
                    .await
                    .unwrap(),
                SlotRoute::Selected(Some(slot))
            );
            let stale = FrameDemand {
                navigation: 1,
                ..second_demand.clone()
            };
            assert_eq!(
                retained
                    .select(&mut control, &second_launch, &stale, false)
                    .await
                    .unwrap(),
                SlotRoute::Rejected(PageScrollOutcome::Stale)
            );
            assert_eq!(
                retained
                    .select(&mut control, &next_launch, &second_demand, false)
                    .await
                    .unwrap(),
                SlotRoute::Selected(NonZeroU64::new(2))
            );
        };
        tokio::join!(fake_host, desktop);
    }

    #[tokio::test]
    async fn a_live_window_shares_the_host_another_window_launched() {
        let bind = || PageConnector::bind((std::net::Ipv4Addr::LOCALHOST, 0).into(), [7; 32]);
        let owner = bind().await.unwrap();
        let other = owner.lease();
        let host = owner.page_launch();
        assert!(shares_host(&host, &owner.page_launch()));
        assert!(shares_host(&host, &other.page_launch()));
        // Another profile's connector never shares this host.
        assert!(!shares_host(&host, &bind().await.unwrap().page_launch()));
        // A closed window's lease neither acts on the host nor keeps it.
        let retired = other.page_launch();
        drop(other);
        assert!(!shares_host(&host, &retired));
        assert_eq!(window_close(&host, &retired), WindowClose::Slots);
        // Closing the launching window keeps the host for the others.
        let other = owner.lease();
        let launching = owner.page_launch();
        drop(owner);
        assert!(shares_host(&host, &other.page_launch()));
        assert_eq!(window_close(&host, &launching), WindowClose::Slots);
        let last = other.page_launch();
        drop(other);
        assert_eq!(window_close(&host, &last), WindowClose::Host);
        let unrelated = bind().await.unwrap().page_launch();
        assert_eq!(window_close(&host, &unrelated), WindowClose::Nothing);
    }

    #[tokio::test]
    async fn a_live_window_takes_over_the_exclusive_page_of_a_closed_window() {
        let owner = PageConnector::bind((std::net::Ipv4Addr::LOCALHOST, 0).into(), [7; 32])
            .await
            .unwrap();
        let other = owner.lease();
        let mut host = owner.page_launch();
        assert!(!claim_exclusive(&mut host, &other.page_launch()));
        drop(owner);
        assert!(claim_exclusive(&mut host, &other.page_launch()));
        assert!(host.matches(&other.page_launch()));
    }

    #[test]
    fn browser_page_error_preserves_kind_and_original_cause() {
        let errno = rustix::io::Errno::ACCESS.raw_os_error();
        let original = io::Error::from_raw_os_error(errno);
        let message = original.to_string();
        assert!(browser_page_error_context(&original).is_none());

        let wrapped = page_error("broker-launch", original);
        let (phase, cause) = browser_page_error_context(&wrapped).unwrap();
        assert_eq!(phase, "broker-launch");
        assert_eq!(wrapped.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(wrapped.to_string(), message);
        assert_eq!(cause.raw_os_error(), Some(errno));
    }

    #[tokio::test(start_paused = true)]
    async fn broker_launch_preserves_inner_phase_and_errno() {
        let errno = rustix::io::Errno::TIMEDOUT.raw_os_error();
        let error = bounded_broker_launch(async {
            Err::<(), _>(page_error(
                "broker-xpc",
                io::Error::from_raw_os_error(errno),
            ))
        })
        .await
        .unwrap_err();
        let (phase, cause) = browser_page_error_context(&error).unwrap();
        assert_eq!(phase, "broker-xpc");
        assert_eq!(cause.raw_os_error(), Some(errno));
    }

    #[tokio::test(start_paused = true)]
    async fn broker_launch_allows_validation_and_both_exchanges() {
        let launch = || async {
            // Each XPC exchange completes within its own five-second limit.
            tokio::time::sleep(Duration::from_secs(2)).await;
            tokio::time::sleep(Duration::from_secs(4)).await;
            tokio::time::sleep(Duration::from_secs(4)).await;
            Ok(())
        };
        assert!(timeout(DEADLINE, launch()).await.is_err());
        bounded_broker_launch(launch()).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn broker_launch_keeps_a_bounded_aggregate_deadline() {
        let started = tokio::time::Instant::now();
        let error = bounded_broker_launch(std::future::pending::<io::Result<()>>())
            .await
            .unwrap_err();
        assert_eq!(started.elapsed(), BROKER_LAUNCH_DEADLINE);
        let (phase, cause) = browser_page_error_context(&error).unwrap();
        assert_eq!(phase, "broker-launch");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            cause
                .get_ref()
                .is_some_and(|source| source.is::<tokio::time::error::Elapsed>())
        );
    }
}
