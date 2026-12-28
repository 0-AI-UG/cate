use super::{
    DesktopBrowserHostConfig, DesktopPdfPreview, DesktopWorkspaceConnection, DesktopWorkspaces,
    PreviewAttachment, profile_directory,
};
use crate::{
    BrowserPagePull, FrameDemand, PageLaunch, PageNews, PageObservations, PageScrollOutcome,
    PageSetup, PdfInteractionOutcome, PdfPageAction, SavedByPage,
    browser::{BrowserHosts, PageAnswer, PageInput, PageQuery},
};
use cate_model::PanelId;
use cate_protocol::ClientDeclaration;
use cate_protocol::browser_host::{
    PageHistoryDirection, PageKey, PageKeyPress, PageKeyUse, PageMouse,
};
use std::{io, path::PathBuf, sync::Arc};

/// Access to the shared browser slot on one admitted workspace attachment.
pub struct DesktopBrowserPageSource {
    browsers: Arc<BrowserHosts>,
    attachment: PreviewAttachment,
    /// The runtime is on this machine, not reached through a network.
    reaches_client_network: bool,
    profile: PathBuf,
    executable: PathBuf,
    pdf_assets: Option<PathBuf>,
    diagram_assets: Option<PathBuf>,
}

impl DesktopWorkspaces {
    pub fn supports_native_pdf(&self) -> bool {
        self.browser_host
            .as_ref()
            .is_some_and(|config| config.routed_pages && config.pdf_assets.is_some())
    }

    pub fn browser_page_source(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<Option<Arc<DesktopBrowserPageSource>>> {
        self.ensure_open()?;
        self.page_hosts().browser_page_source(workspace)
    }

    /// What it takes to serve pages, apart from the windows.
    pub fn page_hosts(&self) -> BrowserPageHosts {
        BrowserPageHosts {
            browsers: Arc::clone(&self.browsers),
            config: self.browser_host.clone(),
            declaration: self.declaration.clone(),
            device: self.data.device.clone(),
        }
    }
}

/// Where a browser host that draws a workspace's pages comes from.
pub trait PageSources: Send + Sync {
    fn browser_page_source(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<Option<Arc<DesktopBrowserPageSource>>>;
}

impl PageSources for DesktopWorkspaces {
    fn browser_page_source(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<Option<Arc<DesktopBrowserPageSource>>> {
        DesktopWorkspaces::browser_page_source(self, workspace)
    }
}

/// The browser hosts of this device, for a workspace no window shows.
#[derive(Clone)]
pub struct BrowserPageHosts {
    browsers: Arc<BrowserHosts>,
    config: Option<DesktopBrowserHostConfig>,
    declaration: ClientDeclaration,
    device: PathBuf,
}

impl BrowserPageHosts {
    /// Whether this device can draw pages at all.
    pub fn available(&self) -> bool {
        self.config.as_ref().is_some_and(|host| host.routed_pages)
    }

    /// Stops the workspace's host once no window shows the workspace. The
    /// future holds nothing of the connection.
    pub fn close<'a>(
        &'a self,
        workspace: &DesktopWorkspaceConnection,
    ) -> impl Future<Output = io::Result<()>> + use<'a> {
        let user = workspace
            .client()
            .map(|client| client.session().core().client().clone());
        let directory = profile_directory(&self.device, workspace);
        async move { self.browsers.release(&directory?, user.as_ref()).await }
    }

    /// Shares the workspace's host until `close`.
    pub fn attach(&self, workspace: &DesktopWorkspaceConnection) -> io::Result<()> {
        if let Some(client) = workspace.client() {
            self.browsers.attach(
                &profile_directory(&self.device, workspace)?,
                client.session().core().client(),
            );
        }
        Ok(())
    }
}

impl PageSources for BrowserPageHosts {
    fn browser_page_source(
        &self,
        workspace: &DesktopWorkspaceConnection,
    ) -> io::Result<Option<Arc<DesktopBrowserPageSource>>> {
        let Some(config) = self.config.as_ref().filter(|host| host.routed_pages) else {
            return Ok(None);
        };
        let Some(attachment) = workspace
            .client()
            .filter(|client| client.declaration() == &self.declaration)
            .and_then(PreviewAttachment::current)
        else {
            return Ok(None);
        };
        Ok(Some(Arc::new(DesktopBrowserPageSource {
            browsers: Arc::clone(&self.browsers),
            attachment,
            reaches_client_network: workspace
                .client()
                .is_some_and(|client| client.runs_on_this_machine()),
            profile: profile_directory(&self.device, workspace)?,
            executable: config.executable.clone(),
            pdf_assets: config.pdf_assets.clone(),
            diagram_assets: config.diagram_assets.clone(),
        })))
    }
}

impl DesktopBrowserPageSource {
    /// Capability of this connector's existing host, once a pull has queried it.
    pub async fn supports_page_slots(&self, launch: &PageLaunch) -> io::Result<Option<bool>> {
        self.browsers
            .page_slot_capability(&self.profile, launch)
            .await
    }

    /// The changes of the host's pages, once a pull has started it.
    pub async fn news(&self, launch: &PageLaunch) -> io::Result<Option<PageNews>> {
        self.browsers.page_news(&self.profile, launch).await
    }

    /// The files its pages save, after `cancel` ended these.
    pub async fn downloads(
        &self,
        launch: &PageLaunch,
        cancel: &[u64],
    ) -> io::Result<Vec<SavedByPage>> {
        self.browsers
            .page_downloads(&self.profile, launch, cancel, true)
            .await
    }

    /// The files the pages of `panel` save, without taking any over.
    pub async fn downloads_of(
        &self,
        launch: &PageLaunch,
        panel: &PanelId,
    ) -> io::Result<Vec<SavedByPage>> {
        let mut all = self
            .browsers
            .page_downloads(&self.profile, launch, &[], false)
            .await?;
        all.retain(|one| one.panel.as_ref() == Some(panel));
        Ok(all)
    }

    pub async fn download(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        url: String,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Download(url))
            .await
    }

    /// This window no longer shows the page of that tab.
    pub async fn hide(&self, launch: &PageLaunch, panel: &PanelId, tab: u64) -> io::Result<()> {
        self.browsers
            .hide_page(&self.profile, launch, panel, tab)
            .await
    }

    /// Ends pages no window showed for `idle` that lose nothing by it.
    pub async fn release_idle(
        &self,
        launch: &PageLaunch,
        keep: &std::collections::BTreeSet<(PanelId, u64)>,
        pinned: &std::collections::BTreeSet<(PanelId, u64)>,
        idle: std::time::Duration,
    ) -> io::Result<()> {
        self.browsers
            .release_idle_pages(&self.profile, launch, keep, pinned, idle)
            .await
    }

    /// The title of a tab in the back that this window showed.
    pub async fn title(
        &self,
        launch: &PageLaunch,
        panel: &PanelId,
        tab: u64,
    ) -> io::Result<Option<String>> {
        self.browsers
            .page_title(&self.profile, launch, panel, tab)
            .await
    }

    /// This window's lease on the profile connector all its windows share.
    pub async fn page_connector(&self) -> io::Result<crate::PageConnector> {
        let connector = self
            .browsers
            .lease_connector(&self.profile, self.reaches_client_network)
            .await?;
        Ok(connector.for_page_epoch(self.attachment.epoch.clone()))
    }

    pub fn matches(&self, workspace: &DesktopWorkspaceConnection) -> bool {
        workspace
            .client()
            .is_some_and(|client| self.attachment.matches(client))
    }

    #[expect(clippy::too_many_arguments)]
    pub async fn pull(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        setup: PageSetup,
        url: &str,
        changed_only: bool,
    ) -> io::Result<BrowserPagePull> {
        self.browsers
            .pull_page(
                &self.executable,
                self.profile.clone(),
                self.pdf_assets.as_deref(),
                self.diagram_assets.as_deref(),
                launch,
                demand,
                width,
                height,
                setup,
                url,
                changed_only,
            )
            .await
    }

    pub async fn adopt(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        setup: PageSetup,
        url: &str,
    ) -> io::Result<BrowserPagePull> {
        self.browsers
            .adopt_page(&self.profile, launch, demand, width, height, setup, url)
            .await
    }

    /// Pull a frame from an exact capture already installed on this host.
    #[expect(clippy::too_many_arguments)]
    pub async fn pull_pdf(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        width: u16,
        height: u16,
        scale: u16,
        preview: &DesktopPdfPreview,
        changed_only: bool,
    ) -> io::Result<BrowserPagePull> {
        if !preview.matches_source(&self.profile, &self.attachment) {
            return Ok(BrowserPagePull::Stale);
        }
        self.browsers
            .pull_pdf(
                &self.profile,
                launch,
                demand,
                width,
                height,
                scale,
                preview.origin(),
                changed_only,
            )
            .await
    }

    pub async fn scroll(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        x: u16,
        y: u16,
        dx: i32,
        dy: i32,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(
                &self.profile,
                launch,
                demand,
                PageInput::Scroll { x, y, dx, dy },
            )
            .await
    }

    pub async fn click(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        x: u16,
        y: u16,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Click { x, y })
            .await
    }

    pub async fn answer(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        answer: cate_protocol::browser_host::PageAnswer,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Answer(answer))
            .await
    }

    pub async fn mouse(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        events: Vec<PageMouse>,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Mouse(events))
            .await
    }

    pub async fn key(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        key: PageKey,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Key(key))
            .await
    }

    /// Presses a key with modifiers or runs an Edit command in the page.
    /// Returns what the page did with it and what it copied.
    pub async fn press(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        press: PageKeyPress,
    ) -> io::Result<Result<(PageKeyUse, Option<String>), PageScrollOutcome>> {
        Ok(self
            .browsers
            .page_query(&self.profile, launch, demand, PageQuery::Press(press))
            .await?
            .and_then(|answer| match answer {
                PageAnswer::Pressed { used, copied } => Ok((used, copied)),
                _ => Err(PageScrollOutcome::Unavailable),
            }))
    }

    pub async fn reload(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Reload)
            .await
    }

    pub async fn stop(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Stop)
            .await
    }

    pub async fn force_reload(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::ForceReload)
            .await
    }

    /// Runs `script` in the page and returns its JSON result.
    pub async fn evaluate(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        script: String,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        Ok(self
            .browsers
            .page_query(&self.profile, launch, demand, PageQuery::Script(script))
            .await?
            .and_then(|answer| match answer {
                PageAnswer::Json(json) => Ok(json),
                _ => Err(PageScrollOutcome::Unavailable),
            }))
    }

    /// Runs `script` in a frame of the page, or without one lists the
    /// frames by calling it on their elements.
    pub async fn frame_script(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        frame: Option<u32>,
        script: String,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        let query = PageQuery::FrameScript(frame, script);
        Ok(self
            .browsers
            .page_query(&self.profile, launch, demand, query)
            .await?
            .and_then(|answer| match answer {
                PageAnswer::Json(json) => Ok(json),
                _ => Err(PageScrollOutcome::Unavailable),
            }))
    }

    /// Finds or fills a login field of the page.
    pub async fn login(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        command: cate_protocol::browser_host::LoginCommand,
    ) -> io::Result<Result<cate_protocol::browser_host::LoginReply, PageScrollOutcome>> {
        let answer = self
            .browsers
            .page_query(&self.profile, launch, demand, PageQuery::Login(command))
            .await?;
        Ok(answer.and_then(|answer| match answer {
            PageAnswer::Json(json) => {
                serde_json::from_str(&json).map_err(|_| PageScrollOutcome::Unavailable)
            }
            _ => Err(PageScrollOutcome::Unavailable),
        }))
    }

    /// Moves, presses or releases the primary pointer at a viewport point.
    pub async fn pointer(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        x: u16,
        y: u16,
        pointer: cate_protocol::browser_host::PagePointer,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(
                &self.profile,
                launch,
                demand,
                PageInput::Pointer { x, y, pointer },
            )
            .await
    }

    /// Answers the page's pending alert, confirm or prompt.
    pub async fn answer_dialog(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        accept: bool,
        text: Option<String>,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(
                &self.profile,
                launch,
                demand,
                PageInput::Dialog { accept, text },
            )
            .await
    }

    /// Gives the page's pending file chooser these files (none dismisses it).
    pub async fn answer_files(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        files: Vec<(String, Vec<u8>)>,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(&self.profile, launch, demand, PageInput::Files(files))
            .await
    }

    /// Files the person drags over the page, drops there or pastes.
    pub async fn give_files(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        used: cate_protocol::browser_host::PageFilesUse,
        at: (u16, u16),
        files: Vec<(String, Vec<u8>)>,
    ) -> io::Result<PageScrollOutcome> {
        let given = PageInput::Given { used, at, files };
        self.browsers
            .page_input(&self.profile, launch, demand, given)
            .await
    }

    /// The pending dialog or file chooser, the console messages and, if
    /// `flags` asks, the requests, as JSON. See `PAGE_CONTROL`.
    pub async fn controls(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        flags: u8,
    ) -> io::Result<Result<String, PageScrollOutcome>> {
        Ok(self
            .browsers
            .page_query(&self.profile, launch, demand, PageQuery::Controls(flags))
            .await?
            .and_then(|answer| match answer {
                PageAnswer::Json(json) => Ok(json),
                _ => Err(PageScrollOutcome::Unavailable),
            }))
    }

    /// The viewport as the page last painted it: width, height and RGBA.
    pub async fn capture(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
    ) -> io::Result<Result<(u16, u16, Vec<u8>), PageScrollOutcome>> {
        Ok(self
            .browsers
            .page_query(&self.profile, launch, demand, PageQuery::Capture)
            .await?
            .and_then(|answer| match answer {
                PageAnswer::Rgba {
                    width,
                    height,
                    pixels,
                } => Ok((width, height, pixels)),
                _ => Err(PageScrollOutcome::Unavailable),
            }))
    }

    pub async fn traverse(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        direction: PageHistoryDirection,
    ) -> io::Result<PageScrollOutcome> {
        self.browsers
            .page_input(
                &self.profile,
                launch,
                demand,
                PageInput::Traverse(direction),
            )
            .await
    }

    pub async fn page_observations(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
    ) -> io::Result<PageObservations> {
        self.browsers
            .page_observations(&self.profile, launch, demand)
            .await
    }

    pub async fn pdf_interaction(
        &self,
        launch: &PageLaunch,
        demand: &FrameDemand,
        preview: &DesktopPdfPreview,
        action: PdfPageAction,
    ) -> io::Result<PdfInteractionOutcome> {
        if !preview.matches_source(&self.profile, &self.attachment) {
            return Ok(PdfInteractionOutcome::Stale);
        }
        self.browsers
            .pdf_interaction(&self.profile, launch, demand, preview.origin(), action)
            .await
    }

    pub async fn retire(&self, launch: &PageLaunch) -> io::Result<()> {
        self.browsers.close_page_host(&self.profile, launch).await
    }
}
