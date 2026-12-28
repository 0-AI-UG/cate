//! `cate browser` page operations the runtime routes to this client. Each
//! operation runs as one input job against the page slot that shows the
//! declared tab, and its host outcome goes back as the report.
use super::driven_press::{AgentClipboard, press};
use super::{BrowserCanvasDemand, BrowserPages, JobOutcome, PageStep, PageWork, QueuedReload};
use cate_desktop::{
    DesktopBrowserPageSource, DesktopWorkspaceConnection, FrameDemand, PageLaunch,
    PageScrollOutcome,
};
use cate_model::PanelId;
use cate_protocol::{
    browser_data_rpc::{
        DrivenPage, DrivenPages, MAX_DRIVEN_PAGES, PageAction, PageOperationOutcome,
        PageOperationResult, PageResult,
    },
    browser_host::{
        MAX_PAGE_KEY_TEXT_BYTES, PageDownload, PageDownloadState, PageHistoryDirection, PageKey,
    },
};
use std::{
    io,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, timeout, timeout_at};

/// How long an operation waits for its page to be drawn.
pub(super) const DRAWN_WAIT: Duration = Duration::from_secs(3);
const UPLOAD_PREPARE_TIMEOUT: Duration = Duration::from_secs(6);
const UPLOAD_ACTION_TIMEOUT: Duration = Duration::from_secs(9);

/// What the window and a running operation know of each other.
#[derive(Default)]
pub(super) struct Watched {
    /// The person clicked or typed in the page since the operation was given.
    taken: AtomicBool,
    /// Where the agent's pointer went last.
    at: Mutex<Option<(u16, u16)>>,
    /// The operation does something, rather than read the page.
    pub acts: bool,
}

impl Watched {
    fn new(action: &PageAction) -> Self {
        Self {
            acts: matches!(
                action,
                PageAction::Click { .. }
                    | PageAction::FillLogin { .. }
                    | PageAction::FillSignup { .. }
                    | PageAction::ClickElement { .. }
                    | PageAction::Type { .. }
                    | PageAction::Press { .. }
                    | PageAction::Fill { .. }
                    | PageAction::Hover { .. }
                    | PageAction::Check { .. }
                    | PageAction::Select { .. }
                    | PageAction::Drag { .. }
                    | PageAction::Scroll { .. }
                    | PageAction::SelectText { .. }
                    | PageAction::Upload { .. }
            ),
            ..Self::default()
        }
    }

    pub fn taken(&self) -> bool {
        self.taken.load(Ordering::Relaxed)
    }

    pub fn point(&self, at: (u16, u16)) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner) = Some(at);
    }

    pub fn pointed(&self) -> Option<(u16, u16)> {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What an operation answers once the person used its page.
pub(super) fn preempted() -> PageOperationResult {
    super::semantic::failed("browser-action-preempted-by-user: the person is using the page")
}

pub(super) struct DrivenInput {
    watched: Arc<Watched>,
    pub id: u64,
    pub demand: BrowserCanvasDemand,
    pub url: String,
    pub action: PageAction,
    upload: Option<PreparedUpload>,
    clipboard: AgentClipboard,
    /// The workspace is on this computer, so paths here mean something to it.
    local: bool,
}

struct PreparedUpload {
    files: Vec<(String, Vec<u8>)>,
    deadline: Instant,
}

impl BrowserPages {
    /// The person clicked or typed in the page of `panel`: what an agent is
    /// doing there stops, and what waits for it is not started.
    pub(super) fn taken_over(&mut self, panel: &PanelId) {
        if let Some(work) = self.pages.get_mut(panel) {
            if let Some(watched) = &work.watched {
                watched.taken.store(true, Ordering::Relaxed);
            }
            if let Some(driven) = work.driven.take() {
                self.answers.push((driven.id, preempted()));
            }
        }
        for (operation, _) in self
            .held
            .extract_if(.., |(held, _)| &held.page.panel == panel)
        {
            self.answers.push((operation.id, preempted()));
        }
    }

    /// Declare the shown web pages and take the operations routed to them.
    /// While a PDF preview is open there are none.
    pub(super) async fn route_operations(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        active: &[(&BrowserCanvasDemand, String)],
    ) {
        if connection.client_mut().is_none() {
            return;
        }
        let shown: &[(&BrowserCanvasDemand, String)] =
            if self.pdf.is_some() { &[] } else { active };
        let pages: Vec<_> = shown
            .iter()
            .filter(|(demand, _)| !self.is_woken(demand))
            .take(MAX_DRIVEN_PAGES)
            .map(|(demand, _)| driven_page(demand))
            .collect();
        let parked = match self.pdf {
            Some(_) => Vec::new(),
            None => self.parked(connection, &pages),
        };
        if let Some(client) = connection.client_mut() {
            client.declare_driven_browser_pages(DrivenPages { pages, parked });
        }
        let now = Instant::now();
        let queued = std::mem::take(&mut self.held);
        for (operation, drawn_by) in queued {
            let id = operation.id;
            let Some((demand, url)) = shown
                .iter()
                .find(|(demand, _)| demand.panel == operation.page.panel)
            else {
                self.reports.push((id, PageOperationOutcome::NoRenderer));
                continue;
            };
            if driven_page(demand) != operation.page {
                self.reports.push((id, PageOperationOutcome::Stale));
                continue;
            }
            if self.loading(demand, drawn_by, now) {
                self.held.push((operation, drawn_by));
                continue;
            }
            let Some(work) = self.pages.get_mut(&demand.panel) else {
                self.reports.push((id, PageOperationOutcome::NoRenderer));
                continue;
            };
            if let Some(outcome) = work.drive(id, demand, url, operation.action.clone()) {
                // A page that just got another size or address is drawn soon.
                match outcome == PageOperationOutcome::NoRenderer && now < drawn_by {
                    true => self.held.push((operation, drawn_by)),
                    false => self.reports.push((id, outcome)),
                }
                continue;
            }
            let driven = work.driven.as_mut().expect("accepted page operation");
            driven.clipboard = self.agent_clipboard.clone();
            driven.local = matches!(connection, DesktopWorkspaceConnection::Local(_));
            self.release
                .driven
                .insert((demand.panel.clone(), demand.tab));
            self.automated.insert(
                (demand.panel.clone(), demand.tab),
                Instant::now() + super::AUTOMATION_DRAW_GRACE,
            );
            let PageAction::Upload { files, .. } = &driven.action else {
                continue;
            };
            let Some(client) = connection.client_mut() else {
                work.driven = None;
                self.reports.push((id, PageOperationOutcome::NoRenderer));
                break;
            };
            let deadline = Instant::now() + UPLOAD_ACTION_TIMEOUT;
            let prepared = timeout(
                UPLOAD_PREPARE_TIMEOUT,
                client.read_browser_upload_files(files),
            )
            .await;
            match prepared {
                Ok(Ok(files))
                    if super::confirmed_url(connection, demand).as_deref() == Some(url) =>
                {
                    driven.upload = Some(PreparedUpload { files, deadline });
                    continue;
                }
                Ok(Ok(_)) => self.reports.push((id, PageOperationOutcome::Stale)),
                Ok(Err(error)) => self
                    .answers
                    .push((id, super::semantic::failed(error.to_string()))),
                Err(_) => self.answers.push((
                    id,
                    super::semantic::failed("workspace file transfer timed out"),
                )),
            }
            work.driven = None;
        }
        self.flush_reports(connection);
    }

    pub(super) fn flush_reports(&mut self, connection: &mut DesktopWorkspaceConnection) {
        for work in self.pages.values_mut() {
            self.reports.append(&mut work.settled);
        }
        let Some(client) = connection.client_mut() else {
            self.reports.clear();
            self.answers.clear();
            return;
        };
        // Reports beyond the connection's bound are dropped; the runtime then
        // answers the caller with a timeout instead of an invented result.
        for (id, outcome) in self.reports.drain(..) {
            client.report_browser_page_operation(id, outcome);
        }
        for (id, result) in self.answers.drain(..) {
            client.report_browser_page_result(id, result);
        }
    }
}

/// `url` as the page at `page` means it, if a page may download it.
fn download_address(page: &str, url: Option<&str>) -> Option<String> {
    let page = url::Url::parse(page).ok()?;
    let wanted = match url {
        Some(url) => page.join(url).ok()?,
        None => page,
    };
    matches!(wanted.scheme(), "http" | "https").then(|| wanted.into())
}

/// The newest first, as the Electron app prints them. File names are a site's.
fn download_list<'a>(
    downloads: impl DoubleEndedIterator<Item = &'a PageDownload>,
    local: bool,
) -> String {
    let rows: Vec<_> = downloads
        .rev()
        .map(|download| {
            let state = match download.state {
                PageDownloadState::Progressing => "progressing",
                PageDownloadState::Completed => "completed",
                PageDownloadState::Cancelled => "cancelled",
                PageDownloadState::Interrupted => "interrupted",
            };
            let clean = |text: &str| text.replace(char::is_control, " ");
            let path = match local {
                true => clean(&download.path),
                false => "-".into(),
            };
            format!("{state}\t{}\t{path}", clean(&download.filename))
        })
        .collect();
    if rows.is_empty() {
        return "(no downloads)".into();
    }
    format!("STATE\tFILE\tPATH\n{}", rows.join("\n"))
}

pub(super) fn driven_page(demand: &BrowserCanvasDemand) -> DrivenPage {
    DrivenPage {
        panel: demand.panel.clone(),
        tab: demand.tab,
        navigation: demand.navigation,
    }
}

pub(super) fn report(outcome: PageScrollOutcome) -> PageOperationOutcome {
    match outcome {
        PageScrollOutcome::Applied => PageOperationOutcome::Done,
        PageScrollOutcome::Stale => PageOperationOutcome::Stale,
        PageScrollOutcome::Unavailable => PageOperationOutcome::NoRenderer,
        PageScrollOutcome::Busy => PageOperationOutcome::Refused,
    }
}

impl PageWork {
    /// Accept an operation for the page this work shows, or settle it now.
    pub(super) fn drive(
        &mut self,
        id: u64,
        demand: &BrowserCanvasDemand,
        url: &str,
        action: PageAction,
    ) -> Option<PageOperationOutcome> {
        if self.refresh.demand.as_ref() != Some(demand) || !self.refresh.changed_only {
            return Some(PageOperationOutcome::NoRenderer);
        }
        if self.driven.is_some() || self.reload.is_some() || self.navigation.is_some() {
            return Some(PageOperationOutcome::Refused);
        }
        let inside = |x, y| demand.contains(x, y);
        match &action {
            PageAction::Click { at, .. } if !inside(at.x, at.y) => {
                return Some(PageOperationOutcome::Refused);
            }
            _ => {}
        }
        let watched = Arc::new(Watched::new(&action));
        if let PageAction::Click { at, .. } = &action {
            watched.point((at.x, at.y));
        }
        self.driven = Some(DrivenInput {
            id,
            demand: demand.clone(),
            url: url.to_owned(),
            action,
            upload: None,
            clipboard: AgentClipboard::default(),
            local: false,
            watched: Arc::clone(&watched),
        });
        self.watched = Some(watched);
        None
    }

    /// The operation's input job. History steps and reloads also hold the
    /// page's reload slot so user input waits for the next frame.
    pub(super) fn driven_job(
        &mut self,
        source: Arc<DesktopBrowserPageSource>,
        launch: PageLaunch,
        generation: u64,
    ) -> Option<(BrowserCanvasDemand, u64, ScheduledInput)> {
        let watched = Arc::clone(&self.driven.as_ref()?.watched);
        let (demand, id, task) = self.operation_job(source, launch, generation)?;
        let task = async move {
            let started = Instant::now();
            let outcome = task.await?;
            Ok(match outcome {
                _ if watched.taken() => JobOutcome::Answered(id, preempted()),
                JobOutcome::Driven(id, PageScrollOutcome::Busy, _)
                    if started.elapsed() >= UNRESPONSIVE_AFTER =>
                {
                    JobOutcome::Answered(id, super::semantic::failed(UNRESPONSIVE))
                }
                outcome => outcome,
            })
        };
        Some((demand, id, Box::pin(task)))
    }

    fn operation_job(
        &mut self,
        source: Arc<DesktopBrowserPageSource>,
        launch: PageLaunch,
        generation: u64,
    ) -> Option<(BrowserCanvasDemand, u64, ScheduledInput)> {
        let driven = self.driven.take()?;
        let watched = Arc::clone(&driven.watched);
        let frame = driven.demand.frame(generation);
        if let PageAction::Download { url } = &driven.action {
            let (id, wanted) = (driven.id, download_address(&driven.url, url.as_deref()));
            let task = async move {
                let Some(wanted) = wanted else {
                    return Ok(JobOutcome::Answered(
                        id,
                        super::semantic::failed("only http and https addresses can be downloaded"),
                    ));
                };
                Ok(match source.download(&launch, &frame, wanted).await? {
                    PageScrollOutcome::Applied => {
                        JobOutcome::Answered(id, PageOperationResult::Done { result: None })
                    }
                    outcome => JobOutcome::Driven(id, outcome, false),
                })
            };
            return Some((driven.demand, id, Box::pin(task)));
        }
        if driven.action == PageAction::Downloads {
            let (id, local, panel) = (driven.id, driven.local, driven.demand.panel.clone());
            let task = async move {
                let downloads = source.downloads_of(&launch, &panel).await?;
                let text = download_list(downloads.iter().map(|one| &one.download), local);
                Ok(JobOutcome::Answered(
                    id,
                    PageOperationResult::Done {
                        result: Some(PageResult::Text { text }),
                    },
                ))
            };
            return Some((driven.demand, id, Box::pin(task)));
        }
        // What an action changes is told against what the page showed before it.
        let remembers = watched.acts || matches!(driven.action, PageAction::Wait { .. });
        if super::semantic::is_semantic(&driven.action) {
            let (id, action) = (driven.id, driven.action);
            let (width, height) = (driven.demand.width, driven.demand.height);
            let upload = driven.upload;
            let task = async move {
                if remembers {
                    super::semantic::remember(&source, &launch, &frame, &watched).await?;
                }
                let answer = match upload {
                    Some(upload) => match timeout_at(
                        upload.deadline,
                        super::semantic::upload(
                            &source,
                            &launch,
                            &frame,
                            action,
                            upload.files,
                            (width, height),
                            &watched,
                        ),
                    )
                    .await
                    {
                        Ok(answer) => answer?,
                        Err(_) => Ok(super::semantic::failed("the file chooser timed out")),
                    },
                    None => {
                        super::semantic::run(
                            &source, &launch, &frame, action, width, height, &watched,
                        )
                        .await?
                    }
                };
                Ok(match answer {
                    Ok(result) => JobOutcome::Answered(id, result),
                    Err(outcome) => JobOutcome::Driven(id, outcome, false),
                })
            };
            return Some((driven.demand, id, Box::pin(task)));
        }
        let step = match driven.action {
            PageAction::Back => Some(PageStep::Traverse(PageHistoryDirection::Back)),
            PageAction::Forward => Some(PageStep::Traverse(PageHistoryDirection::Forward)),
            PageAction::Reload => Some(PageStep::Reload),
            _ => None,
        };
        if let Some(step) = step {
            self.reload = Some(QueuedReload {
                demand: driven.demand.clone(),
                url: driven.url,
                sent: true,
                step,
            });
            self.wheel = None;
            self.mouse.clear();
            self.keys.clear();
            self.title = None;
        }
        let navigates = step.is_some();
        let (action, clipboard) = (driven.action, driven.clipboard);
        let task = async move {
            if remembers {
                super::semantic::remember(&source, &launch, &frame, &watched).await?;
            }
            let outcome = run(&source, &launch, &frame, action, &clipboard, &watched).await?;
            Ok(JobOutcome::Driven(driven.id, outcome, navigates))
        };
        Some((driven.demand, driven.id, Box::pin(task)))
    }
}

/// The host gives a page's script this long; a page busy for longer is stuck.
const UNRESPONSIVE_AFTER: Duration = Duration::from_secs(4);
const UNRESPONSIVE: &str = "browser-page-unresponsive: The page stopped responding (a script \
    keeps it busy). Wait and retry, or restart it: cate browser reload.";

pub(super) type ScheduledInput =
    std::pin::Pin<Box<dyn Future<Output = io::Result<JobOutcome>> + Send>>;

async fn run(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    action: PageAction,
    clipboard: &AgentClipboard,
    watched: &Watched,
) -> io::Result<PageScrollOutcome> {
    match action {
        PageAction::Back => {
            source
                .traverse(launch, frame, PageHistoryDirection::Back)
                .await
        }
        PageAction::Forward => {
            source
                .traverse(launch, frame, PageHistoryDirection::Forward)
                .await
        }
        PageAction::Reload => source.reload(launch, frame).await,
        PageAction::Click { at, options } => {
            super::semantic::click(source, launch, frame, (at.x, at.y), options, watched).await
        }
        PageAction::Press { press: key } => press(source, launch, frame, key, clipboard).await,
        PageAction::Type { text } => {
            for chunk in chunks(&text) {
                if watched.taken() {
                    return Ok(PageScrollOutcome::Busy);
                }
                let key = source.key(launch, frame, PageKey::Text(chunk.to_owned()));
                let outcome = super::semantic::delivering(source, launch, frame, key).await?;
                if outcome != PageScrollOutcome::Applied {
                    return Ok(outcome);
                }
            }
            Ok(PageScrollOutcome::Applied)
        }
        // The runtime turns these two into its own steps.
        PageAction::Login { .. } | PageAction::Signup { .. } => Ok(PageScrollOutcome::Busy),
        // Semantic operations run through `semantic::run`.
        PageAction::Observe { .. }
        | PageAction::FindLogin { .. }
        | PageAction::FillLogin { .. }
        | PageAction::FillSignup { .. }
        | PageAction::Snapshot { .. }
        | PageAction::Scroll { .. }
        | PageAction::Find { .. }
        | PageAction::ClickElement { .. }
        | PageAction::Fill { .. }
        | PageAction::Attribute { .. }
        | PageAction::Wait { .. }
        | PageAction::SelectText { .. }
        | PageAction::Screenshot
        | PageAction::Hover { .. }
        | PageAction::Check { .. }
        | PageAction::Select { .. }
        | PageAction::Drag { .. }
        | PageAction::Upload { .. }
        | PageAction::Dialog { .. }
        | PageAction::Console { .. }
        | PageAction::Network { .. }
        | PageAction::Download { .. }
        | PageAction::Downloads => Ok(PageScrollOutcome::Busy),
    }
}

/// Host-sized pieces of `text`, split on character boundaries.
pub(super) fn chunks(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(MAX_PAGE_KEY_TEXT_BYTES);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (piece, tail) = rest.split_at(end);
        pieces.push(piece);
        rest = tail;
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::super::PullOutcome;
    use super::*;
    use cate_protocol::browser_data_rpc::PagePoint;
    use tokio::time::Instant;

    fn demand() -> BrowserCanvasDemand {
        BrowserCanvasDemand {
            attachment: 1,
            panel: PanelId::new("browser").unwrap(),
            tab: 2,
            navigation: 3,
            generation: 4,
            width: 100,
            height: 50,
            scale: 1000,
        }
    }

    #[test]
    fn typed_text_splits_into_host_sized_pieces_on_character_boundaries() {
        let text = "é".repeat(40);
        let pieces = chunks(&text);
        assert!(
            pieces
                .iter()
                .all(|piece| piece.len() <= MAX_PAGE_KEY_TEXT_BYTES)
        );
        assert_eq!(pieces.concat(), text);
        assert_eq!(pieces.len(), 2);
    }

    #[test]
    fn a_page_accepts_one_operation_only_while_it_shows_frames() {
        let mut work = PageWork::default();
        let demand = demand();
        assert_eq!(
            work.drive(1, &demand, "http://localhost/", PageAction::Reload),
            Some(PageOperationOutcome::NoRenderer)
        );
        work.refresh.demand = Some(demand.clone());
        work.refresh.changed_only = true;
        let outside = PageAction::Click {
            at: PagePoint { x: 100, y: 0 },
            options: Default::default(),
        };
        assert_eq!(
            work.drive(2, &demand, "http://localhost/", outside),
            Some(PageOperationOutcome::Refused)
        );
        assert_eq!(
            work.drive(3, &demand, "http://localhost/", PageAction::Reload),
            None
        );
        assert_eq!(
            work.drive(4, &demand, "http://localhost/", PageAction::Back),
            Some(PageOperationOutcome::Refused)
        );
    }

    #[test]
    #[ignore = "gap: browser-concurrent-action-serialization"]
    fn a_live_page_accepts_a_second_click_while_the_first_is_pending() {
        let demand = demand();
        let mut work = PageWork::default();
        work.refresh.demand = Some(demand.clone());
        work.refresh.changed_only = true;
        let url = "http://localhost/";
        let click = PageAction::Click {
            at: PagePoint { x: 20, y: 20 },
            options: Default::default(),
        };
        assert_eq!(work.drive(1, &demand, url, click.clone()), None);
        assert_eq!(
            work.drive(2, &demand, url, click),
            None,
            "a second click on the same live page must wait behind the first instead of being refused"
        );
    }

    #[test]
    fn a_fresh_compact_frame_accepts_a_click_after_a_mobile_viewport_round_trip() {
        let url = "http://localhost/receipt";
        let compact = BrowserCanvasDemand {
            width: 640,
            height: 480,
            ..demand()
        };
        let mobile = BrowserCanvasDemand {
            generation: compact.generation + 1,
            width: 390,
            height: 844,
            ..compact.clone()
        };
        let returned = BrowserCanvasDemand {
            generation: mobile.generation + 1,
            ..compact.clone()
        };
        let now = Instant::now();
        let mut work = PageWork::default();
        for viewport in [&compact, &mobile] {
            work.observe(Some((viewport, url)), now);
            work.refresh.finish(viewport, PullOutcome::Frame, now);
        }
        work.observe(Some((&returned, url)), now);
        work.refresh.finish(&mobile, PullOutcome::Frame, now);

        let click = PageAction::Click {
            at: PagePoint { x: 570, y: 430 },
            options: Default::default(),
        };
        assert_eq!(
            work.drive(1, &returned, url, click.clone()),
            Some(PageOperationOutcome::NoRenderer)
        );
        work.refresh.finish(&returned, PullOutcome::Frame, now);
        assert_eq!(work.drive(2, &returned, url, click.clone()), None);
        let queued = work.driven.take().unwrap();
        assert_eq!(
            (queued.id, queued.demand, queued.action),
            (2, returned, click)
        );
    }

    #[test]
    fn viewport_replacement_retires_a_queued_driver_click_before_dispatch() {
        let current = demand();
        let resized = BrowserCanvasDemand {
            generation: current.generation + 1,
            width: 80,
            ..current.clone()
        };
        let url = "http://localhost:9000/private-click";
        let now = Instant::now();
        let mut work = PageWork::default();
        work.observe(Some((&current, url)), now);
        work.refresh.finish(&current, PullOutcome::Frame, now);
        let click = PageAction::Click {
            at: PagePoint { x: 20, y: 20 },
            options: Default::default(),
        };
        assert_eq!(work.drive(17, &current, url, click.clone()), None);

        work.observe(Some((&resized, url)), now);
        assert!(work.driven.is_none());
        assert_eq!(work.settled, [(17, PageOperationOutcome::Stale)]);
        assert_eq!(
            work.drive(18, &resized, url, click.clone()),
            Some(PageOperationOutcome::NoRenderer)
        );
        work.refresh.finish(&resized, PullOutcome::Frame, now);
        assert_eq!(work.drive(19, &resized, url, click), None);
        assert_eq!(work.driven.unwrap().demand, resized);
    }

    #[test]
    fn fresh_target_free_key_actions_use_the_replacement_document() {
        let old = demand();
        let replacement = BrowserCanvasDemand {
            navigation: old.navigation + 1,
            generation: old.generation + 1,
            ..old.clone()
        };
        let first = "http://localhost:9000/first";
        let second = "http://localhost:9000/second";
        let now = Instant::now();
        let mut work = PageWork::default();
        work.observe(Some((&old, first)), now);
        work.refresh.finish(&old, PullOutcome::Frame, now);
        let key = PageAction::Press {
            press: "Enter".parse().unwrap(),
        };
        assert_eq!(work.drive(1, &old, first, key.clone()), None);
        work.observe(Some((&replacement, second)), now);
        work.refresh.finish(&replacement, PullOutcome::Frame, now);
        assert_eq!(work.settled, [(1, PageOperationOutcome::Stale)]);
        assert!(work.driven.is_none());
        assert_eq!(work.drive(2, &replacement, second, key.clone()), None);
        let current = work.driven.unwrap();
        assert_eq!(current.demand, replacement);
        assert_eq!(current.url, second);
        assert_eq!(current.action, key);
    }
}
