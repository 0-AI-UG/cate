//! `cate browser` page operations the runtime routes to this client. Each
//! operation runs as one input job against the page slot that shows the
//! declared tab, and its host outcome goes back as the report.
use super::{BrowserCanvasDemand, BrowserPages, JobOutcome, PageWork, QueuedReload};
use cate_desktop::{
    DesktopBrowserPageSource, DesktopWorkspaceConnection, FrameDemand, PageLaunch,
    PageScrollOutcome,
};
use cate_protocol::{
    browser_data_rpc::{DrivenPage, DrivenPages, PageAction, PageKeyName, PageOperationOutcome},
    browser_host::{MAX_PAGE_KEY_TEXT_BYTES, PageHistoryDirection, PageKey},
};
use std::{io, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};

const UPLOAD_PREPARE_TIMEOUT: Duration = Duration::from_secs(6);
const UPLOAD_ACTION_TIMEOUT: Duration = Duration::from_secs(9);

pub(super) struct DrivenInput {
    pub id: u64,
    pub demand: BrowserCanvasDemand,
    pub url: String,
    pub action: PageAction,
    upload: Option<PreparedUpload>,
}

struct PreparedUpload {
    files: Vec<(String, Vec<u8>)>,
    deadline: Instant,
}

impl BrowserPages {
    /// Declare the shown web pages and take the operations routed to them.
    /// A PDF preview owns the host's only page, so it declares none.
    pub(super) async fn route_operations(
        &mut self,
        connection: &mut DesktopWorkspaceConnection,
        active: &[(&BrowserCanvasDemand, String)],
    ) {
        let Some(client) = connection.client_mut() else {
            return;
        };
        let shown: &[(&BrowserCanvasDemand, String)] =
            if self.pdf.is_some() { &[] } else { active };
        client.declare_driven_browser_pages(DrivenPages {
            pages: shown
                .iter()
                .map(|(demand, _)| driven_page(demand))
                .collect(),
        });
        while let Some(operation) = connection
            .client_mut()
            .and_then(|client| client.take_browser_page_operation())
        {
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
            let Some(work) = self.pages.get_mut(&demand.panel) else {
                self.reports.push((id, PageOperationOutcome::NoRenderer));
                continue;
            };
            if let Some(outcome) = work.drive(id, demand, url, operation.action) {
                self.reports.push((id, outcome));
                continue;
            }
            let driven = work.driven.as_mut().expect("accepted page operation");
            let PageAction::Upload {
                files, drop: false, ..
            } = &driven.action
            else {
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
            PageAction::Click { at } if !inside(at.x, at.y) => {
                return Some(PageOperationOutcome::Refused);
            }
            PageAction::Scroll { at: Some(at), .. } if !inside(at.x, at.y) => {
                return Some(PageOperationOutcome::Refused);
            }
            _ => {}
        }
        self.driven = Some(DrivenInput {
            id,
            demand: demand.clone(),
            url: url.to_owned(),
            action,
            upload: None,
        });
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
        let driven = self.driven.take()?;
        let frame = driven.demand.frame(generation);
        if super::semantic::is_semantic(&driven.action) {
            let (id, action) = (driven.id, driven.action);
            let (width, height) = (driven.demand.width, driven.demand.height);
            let upload = driven.upload;
            let task = async move {
                let answer = match upload {
                    Some(upload) => match timeout_at(
                        upload.deadline,
                        super::semantic::upload(
                            &source,
                            &launch,
                            &frame,
                            action,
                            upload.files,
                            width,
                            height,
                        ),
                    )
                    .await
                    {
                        Ok(answer) => answer?,
                        Err(_) => Ok(super::semantic::failed("the file chooser timed out")),
                    },
                    None => {
                        super::semantic::run(&source, &launch, &frame, action, width, height)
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
        let traversal = match driven.action {
            PageAction::Back => Some(Some(PageHistoryDirection::Back)),
            PageAction::Forward => Some(Some(PageHistoryDirection::Forward)),
            PageAction::Reload => Some(None),
            _ => None,
        };
        if let Some(traversal) = traversal {
            self.reload = Some(QueuedReload {
                demand: driven.demand.clone(),
                url: driven.url,
                sent: true,
                traversal,
                force: false,
            });
            self.wheel = None;
            self.click = None;
            self.keys.clear();
            self.title = None;
        }
        let navigates = traversal.is_some();
        let (width, height) = (driven.demand.width, driven.demand.height);
        let action = driven.action;
        let task = async move {
            let outcome = run(&source, &launch, &frame, action, width, height).await?;
            Ok(JobOutcome::Driven(driven.id, outcome, navigates))
        };
        Some((driven.demand, driven.id, Box::pin(task)))
    }
}

pub(super) type ScheduledInput =
    std::pin::Pin<Box<dyn Future<Output = io::Result<JobOutcome>> + Send>>;

async fn run(
    source: &DesktopBrowserPageSource,
    launch: &PageLaunch,
    frame: &FrameDemand,
    action: PageAction,
    width: u16,
    height: u16,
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
        PageAction::Click { at } => source.click(launch, frame, at.x, at.y).await,
        PageAction::Press { key } => source.key(launch, frame, named_key(key)).await,
        PageAction::Type { text } => {
            for chunk in chunks(&text) {
                let outcome = source
                    .key(launch, frame, PageKey::Text(chunk.to_owned()))
                    .await?;
                if outcome != PageScrollOutcome::Applied {
                    return Ok(outcome);
                }
            }
            Ok(PageScrollOutcome::Applied)
        }
        PageAction::Scroll {
            at,
            delta_x,
            delta_y,
        } => {
            let (x, y) = at.map_or((width / 2, height / 2), |at| (at.x, at.y));
            source.scroll(launch, frame, x, y, delta_x, delta_y).await
        }
        // Semantic operations run through `semantic::run`.
        PageAction::Snapshot { .. }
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
        | PageAction::Network { .. } => Ok(PageScrollOutcome::Busy),
    }
}

fn named_key(key: PageKeyName) -> PageKey {
    match key {
        PageKeyName::Enter => PageKey::Enter,
        PageKeyName::Backspace => PageKey::Backspace,
        PageKeyName::Delete => PageKey::Delete,
        PageKeyName::Tab => PageKey::Tab,
        PageKeyName::Left => PageKey::Left,
        PageKeyName::Right => PageKey::Right,
        PageKeyName::Up => PageKey::Up,
        PageKeyName::Down => PageKey::Down,
        PageKeyName::Home => PageKey::Home,
        PageKeyName::End => PageKey::End,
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
    use cate_model::PanelId;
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
            key: PageKeyName::Enter,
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
