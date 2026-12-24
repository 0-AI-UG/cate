use cate_model::PanelId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    agent_rpc::{
        self, EditDiff, EditDiffRequest, EditHistoryCursor, EditHistoryPage, EditHistoryPoll,
        EditHistoryRequest, MAX_EDIT_HISTORY_PAGE, SourceLines,
    },
};
use std::collections::{BTreeMap, VecDeque};

/// Review panels that may query at once; each keeps its own query and watch.
pub const MAX_REVIEW_PANELS: usize = 8;

pub enum AgentReviewQuery {
    History(EditHistoryRequest),
    Diff(EditDiffRequest),
}

pub enum AgentReviewReply {
    History(EditHistoryPage),
    Diff(EditDiff),
}

#[derive(Default)]
struct ReviewLane {
    queued: Option<AgentReviewQuery>,
    pending: Option<(u64, AgentReviewQuery)>,
    reply: Option<Result<AgentReviewReply, RpcError>>,
    /// The page this panel shows and the cursor it was read at. It is read
    /// again once the shared watch passes that cursor.
    observing: Option<EditHistoryPoll>,
    pending_poll: Option<(u64, EditHistoryPoll)>,
    poll_reply: Option<Result<EditHistoryPage, RpcError>>,
}

/// The connection's single edit-history watch. The runtime admits one
/// `agent.pollEditHistory` per connection, so the changed-lines totals and
/// every Review panel share it: panels re-read their own page once the
/// workspace-wide revision passes theirs.
#[derive(Default)]
struct HistoryWatch {
    lines_wanted: bool,
    failed: bool,
    cursor: Option<EditHistoryCursor>,
    /// The request in flight and whether it is a watch from `cursor`.
    pending: Option<(u64, bool)>,
    lines: Option<Vec<SourceLines>>,
}

/// The newest page of every source. It carries every source's line totals
/// and lets the runtime resolve commit matches for the newest edits.
const WATCH_REQUEST: EditHistoryRequest = EditHistoryRequest {
    checkout: None,
    source: None,
    before: None,
    limit: MAX_EDIT_HISTORY_PAGE,
};

/// One review connection multiplexes a query and a history watch per panel.
#[derive(Default)]
pub struct AgentReviewConnection {
    next: u64,
    lanes: BTreeMap<PanelId, ReviewLane>,
    watch: HistoryWatch,
    cancelled: VecDeque<u64>,
}

impl AgentReviewConnection {
    /// Panels beyond [`MAX_REVIEW_PANELS`] are not admitted.
    fn lane(&mut self, panel: &PanelId) -> Option<&mut ReviewLane> {
        if !self.lanes.contains_key(panel) && self.lanes.len() >= MAX_REVIEW_PANELS {
            return None;
        }
        Some(self.lanes.entry(panel.clone()).or_default())
    }

    pub fn submit(&mut self, panel: &PanelId, query: AgentReviewQuery) {
        self.cancel(panel);
        if let Some(lane) = self.lane(panel) {
            lane.queued = Some(query);
        }
    }

    pub fn cancel(&mut self, panel: &PanelId) {
        let Some(lane) = self.lanes.get_mut(panel) else {
            return;
        };
        lane.queued = None;
        lane.reply = None;
        if let Some((id, _)) = lane.pending.take() {
            self.cancelled.push_back(id);
        }
    }

    /// Delivers a newer `request.page` once the workspace's edit history
    /// passes `request.after`.
    pub fn observe(&mut self, panel: &PanelId, request: EditHistoryPoll) {
        // Observing again after a failed watch retries it at the caller's pace.
        self.watch.failed = false;
        if let Some(lane) = self.lane(panel)
            && lane.pending_poll.is_none()
            && lane.poll_reply.is_none()
        {
            lane.observing = Some(request);
        }
    }

    pub fn cancel_observation(&mut self, panel: &PanelId) {
        let Some(lane) = self.lanes.get_mut(panel) else {
            return;
        };
        lane.observing = None;
        lane.poll_reply = None;
        if let Some((id, _)) = lane.pending_poll.take() {
            self.cancelled.push_back(id);
        }
    }

    /// Cancels and forgets every panel that `keep` rejects.
    pub fn retain(&mut self, mut keep: impl FnMut(&PanelId) -> bool) {
        let released: Vec<_> = self
            .lanes
            .keys()
            .filter(|panel| !keep(panel))
            .cloned()
            .collect();
        for panel in released {
            self.cancel(&panel);
            self.cancel_observation(&panel);
            self.lanes.remove(&panel);
        }
    }

    /// Keep the changed lines per agent session current while `wanted`.
    pub fn watch_changed_lines(&mut self, wanted: bool) {
        self.watch.lines_wanted = wanted;
        if !wanted {
            self.watch.lines = None;
        }
    }

    /// The watch stopped on an error; it resumes after
    /// [`Self::retry_changed_lines`].
    pub fn changed_lines_failed(&self) -> bool {
        self.watch.lines_wanted && self.watch.failed
    }

    pub fn retry_changed_lines(&mut self) {
        self.watch.failed = false;
    }

    /// Lines changed per terminal session, once read.
    pub fn changed_lines(&self) -> Option<&[SourceLines]> {
        self.watch.lines.as_deref()
    }

    fn watch_wanted(&self) -> bool {
        self.watch.lines_wanted || self.lanes.values().any(|lane| lane.observing.is_some())
    }

    fn take_watch_request(&mut self) -> Option<Message> {
        if !self.watch_wanted() || self.watch.failed || self.watch.pending.is_some() {
            return None;
        }
        let watch = &mut self.watch;
        let id = self.next.checked_add(1)?;
        let message = match &watch.cursor {
            Some(after) => agent_rpc::PollEditHistory::request(
                id,
                &EditHistoryPoll {
                    page: WATCH_REQUEST,
                    after: after.clone(),
                },
            ),
            None => agent_rpc::EditHistory::request(id, &WATCH_REQUEST),
        }
        .ok()?;
        self.next = id;
        watch.pending = Some((id, watch.cursor.is_some()));
        Some(message)
    }

    fn receive_watch(&mut self, reply: Reply) {
        let watch = &mut self.watch;
        let Some((_, polled)) = watch.pending.take() else {
            return;
        };
        let mut denied = None;
        let page = match reply {
            Reply::Ok(value) if polled => agent_rpc::PollEditHistory::decode_output(value).ok(),
            Reply::Ok(value) => agent_rpc::EditHistory::decode_output(value).ok(),
            Reply::Error(error) => {
                denied = (error.code == RpcErrorCode::Unauthorized).then_some(error);
                None
            }
        };
        let page = page.filter(|page| {
            valid_page(page, &WATCH_REQUEST)
                && watch.cursor.as_ref().is_none_or(|after| {
                    after.epoch == page.cursor.epoch && after.revision <= page.cursor.revision
                })
        });
        match page {
            Some(page) => {
                watch.cursor = Some(page.cursor);
                if watch.lines_wanted {
                    watch.lines = Some(page.lines);
                }
            }
            None => {
                // Read again from scratch once retried.
                watch.cursor = None;
                watch.failed = true;
            }
        }
        // Observing panels learn of revoked trust from the shared watch.
        if let Some(denied) = denied {
            for lane in self.lanes.values_mut() {
                if lane.observing.take().is_some() {
                    lane.poll_reply = Some(Err(denied.clone()));
                }
            }
        }
    }

    /// A panel whose page predates the watched revision reads it again.
    fn take_observation_request(&mut self) -> Option<Message> {
        let cursor = self.watch.cursor.as_ref()?;
        let next = &mut self.next;
        for lane in self.lanes.values_mut() {
            let Some(observing) = &lane.observing else {
                continue;
            };
            if lane.pending_poll.is_some()
                || observing.after.epoch != cursor.epoch
                || observing.after.revision >= cursor.revision
            {
                continue;
            }
            let poll = lane.observing.take().expect("observed page");
            let message = next.checked_add(1).and_then(|id| {
                agent_rpc::EditHistory::request(id, &poll.page)
                    .ok()
                    .map(|message| (id, message))
            });
            let Some((id, message)) = message else {
                lane.poll_reply = Some(Err(error(RpcErrorCode::Internal)));
                continue;
            };
            *next = id;
            lane.pending_poll = Some((id, poll));
            return Some(message);
        }
        None
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancelled.pop_front() {
            return Some(Message::Cancel { id });
        }
        if let Some(message) = self.take_watch_request() {
            return Some(message);
        }
        if let Some(message) = self.take_observation_request() {
            return Some(message);
        }
        let next = &mut self.next;
        for lane in self.lanes.values_mut() {
            if let Some(query) = lane.queued.take() {
                let message = next.checked_add(1).and_then(|id| {
                    let request = match &query {
                        AgentReviewQuery::History(request) => {
                            agent_rpc::EditHistory::request(id, request)
                        }
                        AgentReviewQuery::Diff(request) => {
                            agent_rpc::ReadEditDiff::request(id, request)
                        }
                    };
                    request.ok().map(|message| (id, message))
                });
                let Some((id, message)) = message else {
                    lane.reply = Some(Err(error(RpcErrorCode::Internal)));
                    continue;
                };
                *next = id;
                lane.pending = Some((id, query));
                return Some(message);
            }
        }
        None
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        if self.watch.pending.is_some_and(|(pending, _)| pending == id) {
            self.receive_watch(reply);
            return;
        }
        for lane in self.lanes.values_mut() {
            if lane
                .pending_poll
                .as_ref()
                .is_some_and(|(pending, _)| *pending == id)
            {
                let (_, request) = lane.pending_poll.take().expect("matching history read");
                lane.poll_reply = Some(match reply {
                    Reply::Ok(value) => agent_rpc::EditHistory::decode_output(value)
                        .ok()
                        .filter(|page| {
                            page.cursor.epoch == request.after.epoch
                                && page.cursor.revision >= request.after.revision
                                && valid_page(page, &request.page)
                        })
                        .ok_or_else(|| error(RpcErrorCode::Internal)),
                    Reply::Error(error) => Err(error),
                });
                return;
            }
            if lane
                .pending
                .as_ref()
                .is_some_and(|(pending, _)| *pending == id)
            {
                let (_, query) = lane.pending.take().expect("matching review query");
                lane.reply = Some(match reply {
                    Reply::Ok(value) => {
                        let response = match query {
                            AgentReviewQuery::History(request) => {
                                agent_rpc::EditHistory::decode_output(value)
                                    .ok()
                                    .filter(|page| valid_page(page, &request))
                                    .map(AgentReviewReply::History)
                            }
                            AgentReviewQuery::Diff(request) => {
                                agent_rpc::ReadEditDiff::decode_output(value)
                                    .ok()
                                    .filter(|diff| {
                                        diff.file.changed.path == request.path
                                            && diff.page == request.page
                                    })
                                    .map(AgentReviewReply::Diff)
                            }
                        };
                        response.ok_or_else(|| error(RpcErrorCode::Internal))
                    }
                    Reply::Error(error) => Err(error),
                });
                return;
            }
        }
    }

    pub fn expire(&mut self, id: u64) {
        if self.watch.pending.is_some_and(|(pending, _)| pending == id) {
            self.cancelled.push_back(id);
            self.receive_watch(Reply::Error(error(RpcErrorCode::DeadlineExceeded)));
            return;
        }
        for lane in self.lanes.values_mut() {
            if lane
                .pending_poll
                .as_ref()
                .is_some_and(|(pending, _)| *pending == id)
            {
                lane.pending_poll = None;
                self.cancelled.push_back(id);
                lane.poll_reply = Some(Err(error(RpcErrorCode::DeadlineExceeded)));
                return;
            }
            if lane
                .pending
                .as_ref()
                .is_some_and(|(pending, _)| *pending == id)
            {
                lane.pending = None;
                self.cancelled.push_back(id);
                lane.reply = Some(Err(error(RpcErrorCode::DeadlineExceeded)));
                return;
            }
        }
    }

    pub fn take_reply(&mut self, panel: &PanelId) -> Option<Result<AgentReviewReply, RpcError>> {
        self.lanes.get_mut(panel)?.reply.take()
    }

    pub fn take_observation(
        &mut self,
        panel: &PanelId,
    ) -> Option<Result<EditHistoryPage, RpcError>> {
        self.lanes.get_mut(panel)?.poll_reply.take()
    }
}

fn valid_page(page: &EditHistoryPage, request: &EditHistoryRequest) -> bool {
    page.records.len() <= usize::from(request.limit)
        && page.records.windows(2).all(|pair| pair[0].id > pair[1].id)
        && page.records.iter().all(|record| {
            record.id != 0
                && record.id <= page.cursor.revision
                && request.before.is_none_or(|before| record.id < before)
                && request
                    .source
                    .as_ref()
                    .is_none_or(|source| record.source.panel == *source)
                && record.source.valid()
                && record.pull_request != Some(0)
                && !record.files.is_empty()
        })
        && page
            .next
            .is_none_or(|next| page.records.last().is_some_and(|record| record.id == next))
        && page.valid_lines(request)
}

fn error(code: RpcErrorCode) -> RpcError {
    RpcError {
        code,
        message: "Review request did not complete.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{EpochId, PanelId};
    use cate_protocol::agent_rpc::EditHistoryCursor;

    fn review() -> PanelId {
        PanelId::new("review").unwrap()
    }

    fn cursor(revision: u64) -> EditHistoryCursor {
        EditHistoryCursor {
            epoch: EpochId::new("fixture").unwrap(),
            revision,
        }
    }

    #[test]
    fn changed_lines_read_then_watch_from_the_cursor() {
        let mut connection = AgentReviewConnection::default();
        assert_eq!(connection.take_request(), None);
        connection.watch_changed_lines(true);
        let Some(Message::Request { id: 1, method, .. }) = connection.take_request() else {
            panic!("history read");
        };
        assert_eq!(method, agent_rpc::EDIT_HISTORY);
        // One request at a time.
        assert_eq!(connection.take_request(), None);
        let source = PanelId::new("agent-terminal").unwrap();
        let page = |revision, additions| EditHistoryPage {
            cursor: cursor(revision),
            records: vec![],
            next: None,
            incomplete: false,
            lines: vec![SourceLines {
                source: source.clone(),
                additions,
                deletions: 2,
            }],
        };
        connection.receive(1, agent_rpc::EditHistory::reply(&page(3, 5)).unwrap());
        assert_eq!(connection.changed_lines().unwrap()[0].additions, 5);
        let Some(Message::Request { id: 2, method, .. }) = connection.take_request() else {
            panic!("watch");
        };
        assert_eq!(method, agent_rpc::POLL_EDIT_HISTORY);
        // An older revision is not admitted; the watch stops until retried.
        connection.receive(2, agent_rpc::PollEditHistory::reply(&page(2, 9)).unwrap());
        assert!(connection.changed_lines_failed());
        assert_eq!(connection.take_request(), None);
        connection.retry_changed_lines();
        let Some(Message::Request { id: 3, method, .. }) = connection.take_request() else {
            panic!("history read again");
        };
        assert_eq!(method, agent_rpc::EDIT_HISTORY);
        // A duplicate source is malformed.
        let mut duplicate = page(4, 1);
        duplicate.lines.push(duplicate.lines[0].clone());
        connection.receive(3, agent_rpc::EditHistory::reply(&duplicate).unwrap());
        assert!(connection.changed_lines_failed());
        connection.watch_changed_lines(false);
        assert_eq!(connection.changed_lines(), None);
    }

    #[test]
    fn agent_review_replacement_fences_the_exact_cancelled_reply() {
        let mut connection = AgentReviewConnection::default();
        let history = |before| {
            AgentReviewQuery::History(EditHistoryRequest {
                checkout: None,
                source: None,
                before,
                limit: 8,
            })
        };
        connection.submit(&review(), history(None));
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        connection.submit(&review(), history(Some(13)));
        assert_eq!(connection.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        let reply = || {
            agent_rpc::EditHistory::reply(&EditHistoryPage {
                cursor: cursor(0),
                records: vec![],
                next: None,
                incomplete: false,
                lines: Vec::new(),
            })
            .unwrap()
        };
        connection.receive(1, reply());
        assert!(connection.take_reply(&review()).is_none());
        connection.receive(2, reply());
        assert!(matches!(
            connection.take_reply(&review()),
            Some(Ok(AgentReviewReply::History(_)))
        ));
    }

    #[test]
    fn agent_review_rejects_history_for_another_terminal_source() {
        use cate_model::AgentProvider;
        use cate_protocol::agent_rpc::{EditCoverage, EditFile, RecordedEdit};
        use cate_protocol::file_rpc::FilePath;
        use cate_protocol::repository_rpc::{ChangeKind, ChangedFile};
        use cate_protocol::terminal_rpc::SessionId;

        let panel = |name: &str| PanelId::new(name).unwrap();
        let mut connection = AgentReviewConnection::default();
        connection.submit(
            &review(),
            AgentReviewQuery::History(EditHistoryRequest {
                checkout: None,
                source: Some(panel("terminal")),
                before: None,
                limit: 8,
            }),
        );
        let _ = connection.take_request();
        let reply = agent_rpc::EditHistory::reply(&EditHistoryPage {
            cursor: cursor(42),
            records: vec![RecordedEdit {
                id: 42,
                source: SessionId {
                    epoch: EpochId::new("fixture").unwrap(),
                    panel: panel("other"),
                    generation: 1,
                },
                provider: AgentProvider::Codex.into(),
                conversation: "fixture".into(),
                turn: None,
                created_at: None,
                pull_request: None,
                source_title: None,
                files: vec![EditFile {
                    changed: ChangedFile {
                        path: FilePath::Utf8("fixture.txt".into()),
                        previous_path: None,
                        kind: ChangeKind::Added,
                    },
                    coverage: EditCoverage::Unavailable,
                    additions: None,
                    deletions: None,
                    commit: None,
                    uncommitted: false,
                }],
            }],
            next: None,
            incomplete: false,
            lines: Vec::new(),
        })
        .unwrap();
        connection.receive(1, reply);
        assert!(
            matches!(connection.take_reply(&review()), Some(Err(error)) if error.code == RpcErrorCode::Internal)
        );
    }

    fn method(message: Option<Message>) -> (u64, String) {
        match message {
            Some(Message::Request { id, method, .. }) => (id, method.to_string()),
            other => panic!("expected a request, got {other:?}"),
        }
    }

    fn empty_page(revision: u64) -> EditHistoryPage {
        EditHistoryPage {
            cursor: cursor(revision),
            records: vec![],
            next: None,
            incomplete: false,
            lines: Vec::new(),
        }
    }

    #[test]
    fn agent_edit_watch_and_diff_are_independent_and_cancel_exactly() {
        let mut connection = AgentReviewConnection::default();
        let observation = EditHistoryPoll {
            after: cursor(3),
            page: EditHistoryRequest {
                checkout: None,
                source: None,
                before: None,
                limit: 8,
            },
        };
        connection.observe(&review(), observation.clone());
        // The shared watch reads the history first.
        assert_eq!(
            method(connection.take_request()),
            (1, agent_rpc::EDIT_HISTORY.into())
        );
        connection.submit(
            &review(),
            AgentReviewQuery::Diff(EditDiffRequest {
                record: 3,
                path: cate_protocol::file_rpc::FilePath::Utf8("sample.txt".into()),
                page: 0,
            }),
        );
        assert_eq!(
            method(connection.take_request()),
            (2, agent_rpc::READ_EDIT_DIFF.into())
        );
        connection.receive(1, agent_rpc::EditHistory::reply(&empty_page(4)).unwrap());
        // Then watches from its cursor while the panel re-reads its newer page.
        assert_eq!(
            method(connection.take_request()),
            (3, agent_rpc::POLL_EDIT_HISTORY.into())
        );
        assert_eq!(
            method(connection.take_request()),
            (4, agent_rpc::EDIT_HISTORY.into())
        );
        connection.receive(4, agent_rpc::EditHistory::reply(&empty_page(4)).unwrap());
        assert_eq!(
            connection.take_observation(&review()),
            Some(Ok(empty_page(4)))
        );
        connection.observe(&review(), observation);
        connection.receive(
            3,
            agent_rpc::PollEditHistory::reply(&empty_page(5)).unwrap(),
        );
        assert_eq!(
            method(connection.take_request()),
            (5, agent_rpc::POLL_EDIT_HISTORY.into())
        );
        assert_eq!(
            method(connection.take_request()),
            (6, agent_rpc::EDIT_HISTORY.into())
        );
        connection.cancel_observation(&review());
        assert_eq!(connection.take_request(), Some(Message::Cancel { id: 6 }));
        connection.receive(6, agent_rpc::EditHistory::reply(&empty_page(5)).unwrap());
        assert!(connection.take_observation(&review()).is_none());
        connection.expire(2);
        assert!(
            matches!(connection.take_reply(&review()), Some(Err(error)) if error.code == RpcErrorCode::DeadlineExceeded)
        );
    }

    /// The runtime admits one history watch per connection: the changed
    /// lines and a source-filtered Review panel share it, and the panel
    /// reads its own page once an edit lands.
    #[test]
    fn changed_lines_and_a_filtered_review_panel_share_one_watch() {
        let source = PanelId::new("empty").unwrap();
        let filtered = EditHistoryRequest {
            checkout: None,
            source: Some(source.clone()),
            before: None,
            limit: 8,
        };
        let mut connection = AgentReviewConnection::default();
        connection.watch_changed_lines(true);
        assert_eq!(
            method(connection.take_request()),
            (1, agent_rpc::EDIT_HISTORY.into())
        );
        connection.receive(1, agent_rpc::EditHistory::reply(&empty_page(7)).unwrap());
        assert_eq!(
            method(connection.take_request()),
            (2, agent_rpc::POLL_EDIT_HISTORY.into())
        );
        connection.observe(
            &review(),
            EditHistoryPoll {
                page: filtered.clone(),
                after: cursor(7),
            },
        );
        // Nothing newer yet, and never a second watch.
        assert_eq!(connection.take_request(), None);
        let mut landed = empty_page(8);
        landed.lines.push(SourceLines {
            source: source.clone(),
            additions: 1,
            deletions: 0,
        });
        connection.receive(2, agent_rpc::PollEditHistory::reply(&landed).unwrap());
        assert_eq!(connection.changed_lines().unwrap()[0].additions, 1);
        assert_eq!(
            method(connection.take_request()),
            (3, agent_rpc::POLL_EDIT_HISTORY.into())
        );
        let Some(Message::Request {
            id: 4,
            method,
            params,
        }) = connection.take_request()
        else {
            panic!("the panel's page read");
        };
        assert_eq!(method, agent_rpc::EDIT_HISTORY);
        assert_eq!(
            agent_rpc::EditHistory::decode_params(params).unwrap(),
            filtered
        );
        assert_eq!(connection.take_request(), None);
        connection.receive(4, agent_rpc::EditHistory::reply(&landed).unwrap());
        assert_eq!(connection.take_observation(&review()), Some(Ok(landed)));
    }

    #[test]
    fn review_panels_query_and_watch_independently() {
        let mut connection = AgentReviewConnection::default();
        let first = PanelId::new("first").unwrap();
        let second = PanelId::new("second").unwrap();
        let history = AgentReviewQuery::History(EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 8,
        });
        let page = empty_page(1);
        connection.submit(&first, history);
        connection.submit(
            &second,
            AgentReviewQuery::History(EditHistoryRequest {
                checkout: None,
                source: None,
                before: None,
                limit: 8,
            }),
        );
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        assert!(matches!(
            connection.take_request(),
            Some(Message::Request { id: 2, .. })
        ));
        connection.receive(2, agent_rpc::EditHistory::reply(&page).unwrap());
        assert!(connection.take_reply(&first).is_none());
        assert!(matches!(
            connection.take_reply(&second),
            Some(Ok(AgentReviewReply::History(_)))
        ));

        let poll = EditHistoryPoll {
            after: cursor(1),
            page: EditHistoryRequest {
                checkout: None,
                source: None,
                before: None,
                limit: 8,
            },
        };
        connection.observe(&first, poll.clone());
        connection.observe(&second, poll);
        // One shared watch read, then one page read per panel.
        assert_eq!(
            method(connection.take_request()),
            (3, agent_rpc::EDIT_HISTORY.into())
        );
        connection.receive(3, agent_rpc::EditHistory::reply(&empty_page(2)).unwrap());
        assert_eq!(
            method(connection.take_request()),
            (4, agent_rpc::POLL_EDIT_HISTORY.into())
        );
        assert_eq!(
            method(connection.take_request()),
            (5, agent_rpc::EDIT_HISTORY.into())
        );
        assert_eq!(
            method(connection.take_request()),
            (6, agent_rpc::EDIT_HISTORY.into())
        );
        // Closing the first panel cancels its query and watch only.
        connection.retain(|panel| *panel != first);
        assert_eq!(connection.take_request(), Some(Message::Cancel { id: 1 }));
        assert_eq!(connection.take_request(), Some(Message::Cancel { id: 5 }));
        assert_eq!(connection.take_request(), None);
        connection.receive(5, agent_rpc::EditHistory::reply(&empty_page(2)).unwrap());
        connection.receive(6, agent_rpc::EditHistory::reply(&empty_page(2)).unwrap());
        assert!(connection.take_observation(&first).is_none());
        assert_eq!(
            connection.take_observation(&second),
            Some(Ok(empty_page(2)))
        );

        let mut capped = AgentReviewConnection::default();
        for index in 0..=MAX_REVIEW_PANELS {
            capped.submit(
                &PanelId::new(format!("panel-{index}")).unwrap(),
                AgentReviewQuery::Diff(EditDiffRequest {
                    record: 1,
                    path: cate_protocol::file_rpc::FilePath::Utf8("sample.txt".into()),
                    page: 0,
                }),
            );
        }
        let mut admitted = 0;
        while capped.take_request().is_some() {
            admitted += 1;
        }
        assert_eq!(admitted, MAX_REVIEW_PANELS);
    }
}
