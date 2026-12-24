use cate_client::{
    AgentReviewQuery, AgentReviewReply, DocumentConnectionState, MAX_REVIEW_PANELS, TrustState,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{Batch, Document, EpochId, Operation, PanelId, PanelKind, WorktreeId};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{
        EditCheckout, EditDiff, EditDiffRequest, EditHistoryPage, EditHistoryPoll,
        EditHistoryRequest, MAX_EDIT_HISTORY_PAGE, RecordedEdit,
    },
    terminal_rpc::SessionId,
};
use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod phase2_desktop_panels_review;
#[cfg(test)]
mod phase2_shared_review;

const MAX_CLOSED_SOURCES: usize = 128;
const MAX_COLLAPSED_COMMITS: usize = 128;
const MAX_HISTORY_PAGES: usize = 128;
/// Expanded files stack their diffs; the oldest closes past this.
const MAX_OPEN_DIFFS: usize = 16;

pub(super) enum ReviewAction {
    Source(Option<SessionId>),
    ToggleCommit(ReviewCommitGroup),
    Refresh,
    /// Legacy "Collapse all files": closes every expanded file's diff.
    CollapseAll,
    Older(Arc<EditHistoryPage>),
    Newer(Arc<EditHistoryPage>),
    File(EditDiffRequest),
    Rows {
        diff: Arc<EditDiff>,
        from: usize,
        to: usize,
    },
}

/// How one Review panel shows its diffs (legacy `DEFAULT_DISPLAY`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReviewDisplay {
    pub split: bool,
    pub word_diff: bool,
    pub wrap: bool,
}

impl Default for ReviewDisplay {
    fn default() -> Self {
        Self {
            split: false,
            word_diff: true,
            wrap: false,
        }
    }
}

/// Each Review panel's display, once changed. Client-only, like legacy.
#[derive(Default)]
pub(super) struct ReviewDisplays(BTreeMap<PanelId, ReviewDisplay>);

impl ReviewDisplays {
    pub(super) fn get(&self, panel: &PanelId) -> ReviewDisplay {
        self.0.get(panel).copied().unwrap_or_default()
    }

    pub(super) fn toggle(&mut self, panel: &PanelId, option: ReviewOption) {
        let display = option.toggled(self.get(panel));
        self.0.insert(panel.clone(), display);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReviewOption {
    Split,
    WordDiff,
    Wrap,
}

impl ReviewOption {
    pub(super) fn get(self, display: ReviewDisplay) -> bool {
        match self {
            Self::Split => display.split,
            Self::WordDiff => display.word_diff,
            Self::Wrap => display.wrap,
        }
    }

    /// `display` with this option flipped.
    pub(super) fn toggled(self, mut display: ReviewDisplay) -> ReviewDisplay {
        let value = match self {
            Self::Split => &mut display.split,
            Self::WordDiff => &mut display.word_diff,
            Self::Wrap => &mut display.wrap,
        };
        *value = !*value;
        display
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ReviewScreen {
    pub available: bool,
    pub layout_editable: bool,
    pub panel: Option<PanelId>,
    pub source: Option<SessionId>,
    pub sources: Arc<Vec<ReviewSource>>,
    pub page: Option<Arc<EditHistoryPage>>,
    collapsed_commits: Arc<Vec<ReviewCommitGroup>>,
    /// Expanded files in the order they were opened, each with its diff.
    pub open: Arc<Vec<OpenReviewFile>>,
    /// The shown history page, counted from the newest.
    pub history_page: usize,
    pub loading: bool,
    pub error: Option<&'static str>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct OpenReviewFile {
    pub request: EditDiffRequest,
    pub record: Arc<RecordedEdit>,
    /// The shown page of the captured diff, once loaded.
    pub diff: Option<Arc<EditDiff>>,
    pub page: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReviewCommitGroup {
    pull_request: Option<u32>,
    pub(super) commit: String,
}

impl ReviewCommitGroup {
    pub(super) fn for_record(record: &RecordedEdit) -> Option<Self> {
        Some(Self {
            pull_request: record.pull_request,
            commit: record.commit()?.id.clone(),
        })
    }

    fn contains(&self, record: &RecordedEdit) -> bool {
        self.pull_request == record.pull_request
            && record
                .commit()
                .is_some_and(|commit| commit.id == self.commit)
    }
}

impl ReviewScreen {
    /// A Review panel that has no live session yet.
    pub(super) fn idle(available: bool) -> Self {
        Self {
            available,
            ..Default::default()
        }
    }

    pub(super) fn open_file(&self, request: &EditDiffRequest) -> Option<&OpenReviewFile> {
        self.open.iter().find(|open| &open.request == request)
    }

    /// Records of expanded files that a live update pushed off the page.
    pub(super) fn retained_records(&self) -> impl Iterator<Item = &RecordedEdit> {
        let mut seen = Vec::new();
        self.open
            .iter()
            .map(|open| open.record.as_ref())
            .filter(move |record| {
                let shown = self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.records.iter().any(|row| row.id == record.id));
                let first = !seen.contains(&record.id);
                seen.push(record.id);
                first && !shown
            })
    }

    pub(super) fn record_collapsed(&self, record: &RecordedEdit) -> bool {
        self.collapsed_commits
            .iter()
            .any(|group| group.contains(record))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReviewSource {
    pub id: SessionId,
    pub label: String,
}

/// What every live Review panel shows, keyed by panel.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ReviewScreens {
    pub available: bool,
    pub layout_editable: bool,
    pub panels: BTreeMap<PanelId, Arc<ReviewScreen>>,
}

impl ReviewScreens {
    pub(super) fn panel(&self, panel: &PanelId) -> Option<&ReviewScreen> {
        self.panels.get(panel).map(Arc::as_ref)
    }
}

/// One review session per demanded Review panel.
#[derive(Default)]
pub(super) struct ReviewSessions {
    sessions: BTreeMap<PanelId, ReviewSession>,
    screens: ReviewScreens,
}

impl ReviewSessions {
    pub fn screen(&self) -> &ReviewScreens {
        &self.screens
    }

    pub fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        wanted: &[PanelId],
        layout_editable: bool,
    ) {
        let mut client = client;
        let wanted = &wanted[..wanted.len().min(MAX_REVIEW_PANELS)];
        self.sessions.retain(|panel, _| wanted.contains(panel));
        if let Some(client) = client.as_deref_mut() {
            let sessions = &self.sessions;
            client
                .agent_review()
                .retain(|panel| sessions.contains_key(panel));
        }
        for panel in wanted {
            self.sessions.entry(panel.clone()).or_default().reconcile(
                client.as_deref_mut(),
                panel,
                layout_editable,
            );
        }
        self.screens.available = client.as_deref().and_then(review_epoch).is_some();
        self.screens.layout_editable = self.screens.available && layout_editable;
        self.sync();
    }

    pub fn observe(&self, client: &mut LocalReconnectSession) {
        for (panel, session) in &self.sessions {
            session.observe(client, panel);
        }
    }

    pub fn act(
        &mut self,
        client: &mut LocalReconnectSession,
        panel: &PanelId,
        action: ReviewAction,
    ) {
        if let Some(session) = self.sessions.get_mut(panel) {
            session.act(client, panel, action);
            self.sync();
        }
    }

    fn sync(&mut self) {
        let Self { sessions, screens } = self;
        screens
            .panels
            .retain(|panel, _| sessions.contains_key(panel));
        for (panel, session) in sessions.iter() {
            if screens.panel(panel) != Some(session.screen()) {
                screens
                    .panels
                    .insert(panel.clone(), Arc::new(session.screen().clone()));
            }
        }
    }
}

#[derive(Default)]
struct ReviewSession {
    screen: ReviewScreen,
    epoch: Option<EpochId>,
    /// The checkout the panel works in; it shows only the edits made there.
    checkout: Option<WorktreeId>,
    /// The source picked in each checkout (Electron's `worktreeStates`).
    picked: BTreeMap<Option<WorktreeId>, SessionId>,
    cursors: Vec<u64>,
    closed: Vec<SessionId>,
    /// The recorded panel title of each `closed` source that has one.
    closed_titles: Vec<(SessionId, String)>,
    /// The expanded file whose diff the one reply slot is loading.
    in_flight: Option<EditDiffRequest>,
}

impl ReviewSession {
    fn screen(&self) -> &ReviewScreen {
        &self.screen
    }

    fn reconcile(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        panel: &PanelId,
        layout_editable: bool,
    ) {
        let mut client = client;
        let epoch = client.as_deref().and_then(review_epoch).cloned();
        let ready_panel = client
            .as_deref()
            .filter(|_| epoch.is_some())
            .and_then(|client| {
                let document = client.session().core().projection()?.confirmed();
                document
                    .document
                    .panels
                    .get(panel)
                    .filter(|record| record.kind == PanelKind::Review)
                    .map(|record| (panel.clone(), record.worktree.clone()))
            });
        let (ready_panel, checkout) = ready_panel.unzip();
        let checkout = checkout.flatten();
        let same_review = self.epoch == epoch && self.screen.panel == ready_panel;
        if !same_review || self.checkout != checkout {
            let available = epoch.is_some();
            if !same_review {
                self.picked.clear();
            }
            self.epoch = epoch;
            self.screen = ReviewScreen {
                available,
                panel: ready_panel,
                source: self.picked.get(&checkout).cloned(),
                ..Default::default()
            };
            self.checkout = checkout;
            self.cursors.clear();
            self.closed.clear();
            self.closed_titles.clear();
            self.in_flight = None;
            if let Some(client) = client.as_deref_mut() {
                client.agent_review().cancel(panel);
                client.agent_review().cancel_observation(panel);
                if self.screen.panel.is_some() {
                    self.history(client, panel);
                    let _ = client.refresh_terminal_sessions();
                }
            }
        }
        self.screen.layout_editable = self.screen.available && layout_editable;
        if self.screen.panel.is_none() {
            return;
        }
        let Some(client) = client else {
            return;
        };
        if let Some(reply) = client.agent_review().take_reply(panel) {
            self.screen.loading = false;
            let loaded = self.in_flight.take();
            match reply {
                Ok(AgentReviewReply::History(page)) => {
                    self.install_page(page);
                }
                Ok(AgentReviewReply::Diff(diff)) => {
                    if let Some(request) = loaded
                        && let Some(open) = Arc::make_mut(&mut self.screen.open)
                            .iter_mut()
                            .find(|open| open.request == request && open.page == diff.page as usize)
                    {
                        open.diff = Some(Arc::new(diff));
                    }
                }
                Err(error) => {
                    if let Some(request) = loaded {
                        Arc::make_mut(&mut self.screen.open).retain(|open| open.request != request);
                    }
                    self.screen.error = Some(match error.code {
                        RpcErrorCode::Gone => {
                            "This recorded edit has expired. Refresh the history."
                        }
                        RpcErrorCode::Unauthorized => {
                            "Workspace trust is required to review agent edits."
                        }
                        _ => "Could not load the recorded agent edits.",
                    });
                }
            }
            self.load_next_diff(client, panel);
        }
        match client.agent_review().take_observation(panel) {
            Some(Ok(page)) => self.install_page(page),
            Some(Err(error)) if error.code == RpcErrorCode::Unauthorized => {
                client.agent_review().cancel(panel);
                self.screen.page = None;
                self.clear_files();
                self.screen.sources = Arc::default();
                self.screen.loading = false;
                self.screen.error = Some("Workspace trust is required to review agent edits.");
                self.closed.clear();
                self.closed_titles.clear();
                return;
            }
            _ => {}
        }
        self.sources(client);
    }

    fn observe(&self, client: &mut LocalReconnectSession, panel: &PanelId) {
        let Some(page) = &self.screen.page else {
            return;
        };
        if self.screen.panel.is_some() && review_epoch(client) == self.epoch.as_ref() {
            client.agent_review().observe(
                panel,
                EditHistoryPoll {
                    page: self.history_request(),
                    after: page.cursor.clone(),
                },
            );
        }
    }

    fn act(&mut self, client: &mut LocalReconnectSession, panel: &PanelId, action: ReviewAction) {
        if self.screen.panel.as_ref() != Some(panel) || review_epoch(client) != self.epoch.as_ref()
        {
            return;
        }
        match action {
            ReviewAction::Source(source)
                if self.screen.source != source
                    && source.as_ref().is_none_or(|selected| {
                        self.screen.sources.iter().any(|row| row.id == *selected)
                    }) =>
            {
                match &source {
                    Some(source) => self.picked.insert(self.checkout.clone(), source.clone()),
                    None => self.picked.remove(&self.checkout),
                };
                self.screen.source = source;
                self.cursors.clear();
                self.history(client, panel);
            }
            ReviewAction::Source(Some(source)) if self.screen.layout_editable => {
                self.follow(client, panel, source);
            }
            ReviewAction::ToggleCommit(group) => self.toggle_commit(group),
            ReviewAction::Refresh => {
                self.cursors.clear();
                self.history(client, panel);
                let _ = client.refresh_terminal_sessions();
            }
            ReviewAction::Older(page)
                if self.observes_page(&page) && self.cursors.len() < MAX_HISTORY_PAGES =>
            {
                if let Some(next) = page.next {
                    self.cursors.push(next);
                    self.history(client, panel);
                }
            }
            ReviewAction::Newer(page)
                if self.observes_page(&page) && self.cursors.pop().is_some() =>
            {
                self.history(client, panel);
            }
            ReviewAction::File(file) => {
                let Some(record) = self.record_for(&file).cloned() else {
                    return;
                };
                self.screen.error = None;
                if self.screen.open_file(&file).is_some() {
                    Arc::make_mut(&mut self.screen.open).retain(|open| open.request != file);
                    if self.in_flight.as_ref() == Some(&file) {
                        self.in_flight = None;
                        self.screen.loading = false;
                        client.agent_review().cancel(panel);
                    }
                } else {
                    let record = Arc::new(record);
                    let open = Arc::make_mut(&mut self.screen.open);
                    if open.len() == MAX_OPEN_DIFFS {
                        let closed = open.remove(0);
                        if self.in_flight.as_ref() == Some(&closed.request) {
                            self.in_flight = None;
                            self.screen.loading = false;
                            client.agent_review().cancel(panel);
                        }
                    }
                    open.push(OpenReviewFile {
                        request: file,
                        record,
                        diff: None,
                        page: 0,
                    });
                }
                self.load_next_diff(client, panel);
            }
            ReviewAction::CollapseAll => {
                if self.collapse_all() {
                    client.agent_review().cancel(panel);
                }
            }
            ReviewAction::Rows { diff, from, to } => {
                self.turn_diff_page(&diff, from, to);
                self.load_next_diff(client, panel);
            }
            _ => {}
        }
    }

    /// Moves Review to the checkout the terminal of `source` works in and
    /// picks it there (Electron's `switchCheckout`).
    fn follow(&mut self, client: &mut LocalReconnectSession, panel: &PanelId, source: SessionId) {
        let checkout = client.session().core().projection().and_then(|projection| {
            let panels = &projection.confirmed().document.panels;
            Some(panels.get(&source.panel)?.worktree.clone())
        });
        let Some(checkout) = checkout.filter(|checkout| *checkout != self.checkout) else {
            return;
        };
        let moved = client.submit(Batch {
            operations: vec![Operation::SetPanelWorktree {
                id: panel.clone(),
                worktree: checkout.clone(),
            }],
            discard: Default::default(),
        });
        if moved.is_ok() {
            self.picked.insert(checkout, source);
        } else {
            self.screen.error = Some("Review could not move to the agent's worktree.");
        }
    }

    fn observes_page(&self, page: &Arc<EditHistoryPage>) -> bool {
        self.screen
            .page
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, page))
    }

    /// Requests the diff of the first expanded file that has none yet.
    fn load_next_diff(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        if self.in_flight.is_some() || self.screen.loading {
            return;
        }
        if let Some(open) = self.screen.open.iter().find(|open| open.diff.is_none()) {
            let request = EditDiffRequest {
                page: open.page as u32,
                ..open.request.clone()
            };
            self.in_flight = Some(open.request.clone());
            self.screen.loading = true;
            client
                .agent_review()
                .submit(panel, AgentReviewQuery::Diff(request));
        }
    }

    fn turn_diff_page(&mut self, diff: &Arc<EditDiff>, from: usize, to: usize) {
        let Some(index) = self.screen.open.iter().position(|open| {
            open.page == from
                && open
                    .diff
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, diff))
        }) else {
            return;
        };
        if self.record_for(&self.screen.open[index].request).is_some() {
            let open = &mut Arc::make_mut(&mut self.screen.open)[index];
            open.page = to;
            open.diff = None;
        }
    }

    fn history(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        self.screen.page = None;
        self.clear_files();
        self.screen.error = None;
        self.screen.history_page = self.cursors.len();
        self.screen.loading = true;
        client.agent_review().cancel_observation(panel);
        client
            .agent_review()
            .submit(panel, AgentReviewQuery::History(self.history_request()));
    }

    fn history_request(&self) -> EditHistoryRequest {
        EditHistoryRequest {
            checkout: Some(EditCheckout::of(self.checkout.as_ref())),
            source: self
                .screen
                .source
                .as_ref()
                .map(|source| source.panel.clone()),
            before: self.cursors.last().copied(),
            limit: MAX_EDIT_HISTORY_PAGE,
        }
    }

    /// Closes every expanded file. True when a diff reply was pending.
    fn collapse_all(&mut self) -> bool {
        self.screen.open = Arc::default();
        let pending = self.in_flight.take().is_some();
        if pending {
            self.screen.loading = false;
        }
        pending
    }

    fn clear_files(&mut self) {
        self.screen.open = Arc::default();
        self.in_flight = None;
    }

    fn toggle_commit(&mut self, group: ReviewCommitGroup) {
        if !self
            .screen
            .page
            .iter()
            .flat_map(|page| &page.records)
            .chain(self.screen.open.iter().map(|open| open.record.as_ref()))
            .any(|record| group.contains(record))
        {
            return;
        }
        let collapsed = Arc::make_mut(&mut self.screen.collapsed_commits);
        if let Some(index) = collapsed.iter().position(|current| *current == group) {
            collapsed.remove(index);
        } else {
            if collapsed.len() == MAX_COLLAPSED_COMMITS {
                collapsed.remove(0);
            }
            collapsed.push(group);
        }
    }

    fn install_page(&mut self, page: EditHistoryPage) {
        if self.epoch.as_ref() != Some(&page.cursor.epoch)
            || self
                .screen
                .page
                .as_ref()
                .is_some_and(|current| current.cursor.revision >= page.cursor.revision)
        {
            return;
        }
        let mut closed = Vec::with_capacity(MAX_CLOSED_SOURCES);
        let open = Arc::clone(&self.screen.open);
        let selected_source = open.iter().map(|open| &open.record.source);
        let page_sources = page.records.iter().map(|record| &record.source);
        for source in self
            .screen
            .source
            .iter()
            .chain(selected_source)
            .chain(page_sources)
            .chain(&self.closed)
        {
            if !closed.contains(source) {
                closed.push(source.clone());
                if closed.len() == MAX_CLOSED_SOURCES {
                    break;
                }
            }
        }
        let recorded = page
            .records
            .iter()
            .chain(open.iter().map(|open| open.record.as_ref()))
            .filter_map(|record| Some((&record.source, record.source_title.as_ref()?)));
        let titles = recorded
            .chain(self.closed_titles.iter().map(|(id, title)| (id, title)))
            .fold(
                Vec::new(),
                |mut titles: Vec<(SessionId, String)>, (id, title)| {
                    if closed.contains(id) && titles.iter().all(|(known, _)| known != id) {
                        titles.push((id.clone(), title.clone()));
                    }
                    titles
                },
            );
        self.closed_titles = titles;
        self.closed = closed;
        for (index, open) in open.iter().enumerate() {
            if let Some(latest) = page
                .records
                .iter()
                .find(|record| record.id == open.record.id)
                && open.record.as_ref() != latest
            {
                Arc::make_mut(&mut self.screen.open)[index].record = Arc::new(latest.clone());
            }
        }
        self.screen.page = Some(Arc::new(page));
    }

    fn record_for(&self, file: &EditDiffRequest) -> Option<&RecordedEdit> {
        self.screen
            .page
            .as_ref()
            .and_then(|page| page.records.iter().find(|record| record.id == file.record))
            .or_else(|| {
                // An expanded file's summary stays visible when a live update pushes it off the page.
                self.screen
                    .open
                    .iter()
                    .map(|open| open.record.as_ref())
                    .find(|record| record.id == file.record)
            })
            .filter(|record| {
                !self.screen.record_collapsed(record)
                    && record
                        .files
                        .iter()
                        .any(|entry| entry.changed.path == file.path)
            })
    }

    fn sources(&mut self, client: &LocalReconnectSession) {
        let session = client.session();
        let Some(projection) = session.core().projection() else {
            return;
        };
        let snapshot = projection.confirmed();
        let document = &snapshot.document;
        let live: Vec<_> = session
            .terminal_sessions()
            .catalog()
            .filter(|catalog| catalog.epoch == snapshot.epoch)
            .into_iter()
            .flat_map(|catalog| &catalog.sessions)
            .map(|session| &session.id)
            .filter(|id| document.panels.contains_key(&id.panel))
            .collect();
        let mut sources: Vec<_> = live
            .iter()
            .filter(|id| document.panels[&id.panel].worktree == self.checkout)
            .map(|id| ReviewSource {
                id: (*id).clone(),
                label: source_label(document, id),
            })
            .collect();
        let live_count = sources.len();
        for id in &self.closed {
            if sources[..live_count].iter().any(|source| source.id == *id) {
                continue;
            }
            // A terminal that moved to another checkout keeps its edits here.
            let label = if live.contains(&id) {
                source_label(document, id)
            } else {
                closed_source_label(
                    self.closed_titles
                        .iter()
                        .find(|(known, _)| known == id)
                        .map(|(_, title)| title.as_str()),
                )
            };
            sources.push(ReviewSource {
                id: id.clone(),
                label,
            });
        }
        if *self.screen.sources != sources {
            self.screen.sources = Arc::new(sources);
        }
    }
}

fn source_label(document: &Document, id: &SessionId) -> String {
    document
        .panels
        .get(&id.panel)
        .filter(|panel| !panel.title.is_empty())
        .map_or_else(|| "Terminal".into(), |panel| panel.title.clone())
}

/// A closed source keeps the panel title recorded with its edits.
fn closed_source_label(title: Option<&str>) -> String {
    title.filter(|title| !title.is_empty()).map_or_else(
        || "Closed terminal".into(),
        |title| format!("{title} (closed)"),
    )
}

fn review_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    let session = client.session();
    let trust = session.trust()?;
    let epoch = &session.core().projection()?.confirmed().epoch;
    (session.core().state() == DocumentConnectionState::Live
        && trust.state() == TrustState::Trusted
        && trust.snapshot()?.cursor.epoch == *epoch)
        .then_some(epoch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(
        request: EditDiffRequest,
        record: &RecordedEdit,
        diff: Option<Arc<EditDiff>>,
        page: usize,
    ) -> Arc<Vec<OpenReviewFile>> {
        Arc::new(vec![OpenReviewFile {
            request,
            record: Arc::new(record.clone()),
            diff,
            page,
        }])
    }
    use cate_model::AgentProvider;
    fn commit(id: &str) -> EditCommit {
        EditCommit {
            id: id.into(),
            message: None,
            date: None,
        }
    }
    use cate_protocol::{
        agent_rpc::{EditCommit, EditCoverage, EditFile, EditHistoryCursor},
        file_rpc::FilePath,
        repository_rpc::{ChangeKind, ChangedFile, DiffHunk, DiffSide, FileDiff},
    };

    #[test]
    fn each_review_panel_keeps_its_own_session_and_screen() {
        let panel = |index: usize| PanelId::new(format!("review-{index}")).unwrap();
        let mut sessions = ReviewSessions::default();
        let wanted: Vec<_> = (0..MAX_REVIEW_PANELS + 2).map(panel).collect();
        sessions.reconcile(None, &wanted, true);
        assert_eq!(sessions.screen().panels.len(), MAX_REVIEW_PANELS);
        assert!(!sessions.screen().layout_editable);
        let first = sessions.screen().panels[&panel(0)].clone();

        // A panel's own filter survives while the other panels change.
        sessions.sessions.get_mut(&panel(1)).unwrap().screen.source = Some(SessionId {
            epoch: EpochId::new("review-panels").unwrap(),
            panel: PanelId::new("agent").unwrap(),
            generation: 1,
        });
        sessions.reconcile(None, &[panel(1), panel(0)], true);
        let screens = sessions.screen();
        assert_eq!(screens.panels.len(), 2);
        assert!(Arc::ptr_eq(&screens.panels[&panel(0)], &first));
        assert!(screens.panel(&panel(1)).unwrap().source.is_some());
        assert!(screens.panel(&panel(0)).unwrap().source.is_none());
        assert!(screens.panel(&panel(2)).is_none());

        sessions.reconcile(None, &[], true);
        assert!(sessions.screen().panels.is_empty());
    }

    #[test]
    fn pagination_requires_the_exact_displayed_history_and_diff_pages() {
        let epoch = EpochId::new("review-pagination").unwrap();
        let file = EditFile {
            changed: ChangedFile {
                path: FilePath::Utf8("fixture.txt".into()),
                previous_path: None,
                kind: ChangeKind::Added,
            },
            coverage: EditCoverage::Fragment,
            additions: None,
            deletions: None,
            commit: None,
            uncommitted: false,
        };
        let record = RecordedEdit {
            id: 1,
            source: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("source").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            created_at: None,
            files: vec![file.clone()],
        };
        let history = EditHistoryPage {
            cursor: EditHistoryCursor { epoch, revision: 1 },
            records: vec![record.clone()],
            next: Some(record.id),
            incomplete: false,
            lines: Vec::new(),
        };
        let diff = Arc::new(EditDiff {
            file,
            page: 0,
            pages: 1,
            sections: Vec::new(),
            fragment: Some(FileDiff {
                old: DiffSide::Missing,
                new: DiffSide::Text {
                    text: "line\n".repeat(401),
                },
                hunks: Some(vec![DiffHunk {
                    old_start: 0,
                    old_end: 0,
                    new_start: 0,
                    new_end: 401,
                }]),
            }),
        });
        let mut session = ReviewSession {
            epoch: Some(history.cursor.epoch.clone()),
            screen: ReviewScreen {
                open: opened(
                    EditDiffRequest {
                        record: record.id,
                        path: diff.file.changed.path.clone(),
                        page: 0,
                    },
                    &record,
                    Some(diff.clone()),
                    0,
                ),
                ..Default::default()
            },
            ..Default::default()
        };

        session.install_page(history.clone());
        let observed = session.screen.page.clone().unwrap();
        assert!(session.observes_page(&observed));
        assert!(!session.observes_page(&Arc::new(history.clone())));
        let mut refreshed = history;
        refreshed.cursor.revision += 1;
        session.install_page(refreshed);
        assert!(!session.observes_page(&observed));
        assert!(session.observes_page(session.screen.page.as_ref().unwrap()));

        session.turn_diff_page(&diff, 0, 1);
        assert_eq!(session.screen.open[0].page, 1);
        // The next page has to be read before the buttons can turn again.
        assert!(session.screen.open[0].diff.is_none());
        session.turn_diff_page(&diff, 1, 2);
        assert_eq!(session.screen.open[0].page, 1);

        // Closing and reopening the same file produces a fresh capture.
        let reopened = Arc::new(diff.as_ref().clone());
        let open = &mut Arc::make_mut(&mut session.screen.open)[0];
        open.diff = Some(reopened.clone());
        open.page = 0;
        session.turn_diff_page(&diff, 0, 1);
        assert_eq!(session.screen.open[0].page, 0);
        session.turn_diff_page(&reopened, 0, 1);
        assert_eq!(session.screen.open[0].page, 1);
    }

    #[test]
    fn commit_groups_collapse_independently_without_replacing_the_selected_diff() {
        let epoch = EpochId::new("review-collapse").unwrap();
        let original = RecordedEdit {
            id: 1,
            source: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("source").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            pull_request: Some(42),
            source_title: None,
            created_at: None,
            files: vec![EditFile {
                changed: ChangedFile {
                    path: FilePath::Utf8("fixture.txt".into()),
                    previous_path: None,
                    kind: ChangeKind::Added,
                },
                coverage: EditCoverage::Unavailable,
                additions: None,
                deletions: None,
                commit: Some(commit("0123456789abcdef0123456789abcdef01234567")),
                uncommitted: false,
            }],
        };
        let committed = |hash: Option<&str>| {
            let mut files = original.files.clone();
            files[0].commit = hash.map(commit);
            files
        };
        let same_group = RecordedEdit {
            id: 2,
            ..original.clone()
        };
        let other_bucket = RecordedEdit {
            id: 3,
            pull_request: None,
            ..original.clone()
        };
        let other_commit = RecordedEdit {
            id: 4,
            files: committed(Some("fedcba9876543210fedcba9876543210fedcba98")),
            ..original.clone()
        };
        let conversation = RecordedEdit {
            id: 5,
            files: committed(None),
            ..original.clone()
        };
        let request = |record: &RecordedEdit| EditDiffRequest {
            record: record.id,
            path: record.files[0].changed.path.clone(),
            page: 0,
        };
        let diff = Arc::new(EditDiff {
            file: original.files[0].clone(),
            page: 0,
            pages: 1,
            sections: Vec::new(),
            fragment: None,
        });
        let page = EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            records: vec![
                conversation.clone(),
                other_commit.clone(),
                other_bucket.clone(),
                same_group.clone(),
                original.clone(),
            ],
            next: None,
            incomplete: false,
            lines: Vec::new(),
        };
        let mut session = ReviewSession {
            screen: ReviewScreen {
                open: opened(request(&original), &original, Some(diff.clone()), 2),
                ..Default::default()
            },
            epoch: Some(epoch),
            ..Default::default()
        };
        session.install_page(page.clone());
        assert!(
            page.records
                .iter()
                .all(|edit| !session.screen.record_collapsed(edit))
        );

        let group = ReviewCommitGroup::for_record(&original).unwrap();
        session.toggle_commit(group.clone());
        for edit in [&original, &same_group] {
            assert!(session.screen.record_collapsed(edit));
            assert!(session.record_for(&request(edit)).is_none());
        }
        for edit in [&other_bucket, &other_commit, &conversation] {
            assert!(!session.screen.record_collapsed(edit));
            assert_eq!(session.record_for(&request(edit)), Some(edit));
        }

        let mut refreshed = page;
        refreshed.cursor.revision += 1;
        refreshed.records.retain(|edit| edit.id != original.id);
        session.install_page(refreshed);
        assert!(session.screen.record_collapsed(&same_group));
        assert!(session.record_for(&request(&same_group)).is_none());

        session.toggle_commit(group);
        assert_eq!(session.record_for(&request(&same_group)), Some(&same_group));
        assert_eq!(session.screen.open[0].request, request(&original));
        assert!(Arc::ptr_eq(
            session.screen.open[0].diff.as_ref().unwrap(),
            &diff
        ));
        assert_eq!(session.screen.open[0].page, 2);
    }

    #[test]
    fn expanded_files_stack_their_own_diffs_and_pages() {
        let epoch = EpochId::new("review-stack").unwrap();
        let file = |path: &str| EditFile {
            changed: ChangedFile {
                path: FilePath::Utf8(path.into()),
                previous_path: None,
                kind: ChangeKind::Modified,
            },
            coverage: EditCoverage::Unavailable,
            additions: None,
            deletions: None,
            commit: None,
            uncommitted: false,
        };
        let record = RecordedEdit {
            id: 3,
            source: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("source").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            created_at: None,
            files: vec![file("one.txt"), file("two.txt")],
        };
        let open = |index: usize| {
            let diff = Arc::new(EditDiff {
                file: record.files[index].clone(),
                page: 0,
                pages: 1,
                sections: Vec::new(),
                fragment: None,
            });
            OpenReviewFile {
                request: EditDiffRequest {
                    record: record.id,
                    path: record.files[index].changed.path.clone(),
                    page: 0,
                },
                record: Arc::new(record.clone()),
                diff: Some(diff),
                page: 0,
            }
        };
        let (first, second) = (open(0), open(1));
        let mut session = ReviewSession {
            epoch: Some(epoch),
            screen: ReviewScreen {
                open: Arc::new(vec![first.clone(), second.clone()]),
                ..Default::default()
            },
            ..Default::default()
        };
        // Both stay open; a retained record is listed once.
        assert_eq!(session.screen.retained_records().count(), 1);
        assert!(session.screen.open_file(&first.request).is_some());
        session.turn_diff_page(second.diff.as_ref().unwrap(), 0, 1);
        assert_eq!(session.screen.open[0].page, 0);
        assert_eq!(session.screen.open[1].page, 1);
        session.clear_files();
        assert!(session.screen.open.is_empty());
        // Collapse All closes every file and releases a pending diff reply.
        session.screen.open = Arc::new(vec![first.clone(), second]);
        session.in_flight = Some(first.request.clone());
        session.screen.loading = true;
        assert!(session.collapse_all());
        assert!(session.screen.open.is_empty() && !session.screen.loading);
        assert!(session.in_flight.is_none() && !session.collapse_all());
    }

    #[test]
    fn a_closed_source_keeps_the_title_recorded_with_its_edits() {
        let epoch = EpochId::new("review-titles").unwrap();
        let source = |panel: &str| SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new(panel).unwrap(),
            generation: 1,
        };
        let record = |id, panel: &str, title: Option<&str>| RecordedEdit {
            id,
            source: source(panel),
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            pull_request: None,
            source_title: title.map(str::to_owned),
            created_at: None,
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
        };
        let mut session = ReviewSession {
            epoch: Some(epoch.clone()),
            ..Default::default()
        };
        let page = |revision, records| EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision,
            },
            records,
            next: None,
            incomplete: false,
            lines: Vec::new(),
        };
        session.install_page(page(
            2,
            vec![
                record(2, "named", Some("Fix checkout races")),
                record(1, "untitled", None),
            ],
        ));
        fn title(session: &ReviewSession, id: &SessionId) -> Option<String> {
            session
                .closed_titles
                .iter()
                .find(|(known, _)| known == id)
                .map(|(_, title)| title.clone())
        }
        assert_eq!(
            closed_source_label(title(&session, &source("named")).as_deref()),
            "Fix checkout races (closed)"
        );
        assert_eq!(
            closed_source_label(title(&session, &source("untitled")).as_deref()),
            "Closed terminal"
        );

        // A later page without that source still remembers its title.
        session.install_page(page(3, vec![record(3, "untitled", None)]));
        assert_eq!(
            title(&session, &source("named")).as_deref(),
            Some("Fix checkout races")
        );
    }

    #[test]
    fn history_keeps_current_sources_selectable_after_the_closed_source_cache_fills() {
        let epoch = EpochId::new("review-cache").unwrap();
        let source = |generation| SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new("source").unwrap(),
            generation,
        };
        let record = |id, generation| RecordedEdit {
            id,
            source: source(generation),
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            created_at: None,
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
        };
        let limit = MAX_CLOSED_SOURCES as u64;
        let retained = record(1, limit);
        let mut session = ReviewSession {
            screen: ReviewScreen {
                open: opened(
                    EditDiffRequest {
                        record: retained.id,
                        path: retained.files[0].changed.path.clone(),
                        page: 0,
                    },
                    &retained,
                    None,
                    0,
                ),
                ..Default::default()
            },
            epoch: Some(epoch.clone()),
            closed: (1..=limit).map(source).collect(),
            ..Default::default()
        };
        session.install_page(EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision: 3,
            },
            records: vec![record(3, limit + 1), record(2, limit + 1)],
            next: None,
            incomplete: false,
            lines: Vec::new(),
        });
        assert_eq!(session.closed.len(), MAX_CLOSED_SOURCES);
        assert_eq!(session.closed[0], retained.source);
        assert_eq!(session.closed[1], source(limit + 1));
        assert_eq!(session.closed[2], source(1));
        assert!(!session.closed.contains(&source(limit - 1)));

        let filtered = source(limit + 2);
        session.screen.source = Some(filtered.clone());
        session.clear_files();
        session.install_page(EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision: 3,
            },
            records: Vec::new(),
            next: None,
            incomplete: false,
            lines: Vec::new(),
        });
        assert_eq!(session.closed.len(), MAX_CLOSED_SOURCES);
        assert_eq!(session.closed[0], retained.source);
        session.screen.page = None;
        session.install_page(EditHistoryPage {
            cursor: EditHistoryCursor { epoch, revision: 3 },
            records: Vec::new(),
            next: None,
            incomplete: false,
            lines: Vec::new(),
        });
        assert_eq!(session.closed.len(), MAX_CLOSED_SOURCES);
        assert_eq!(session.closed[0], filtered);
    }

    #[test]
    fn commit_association_preserves_the_selected_diff_and_row_page() {
        let epoch = EpochId::new("review-grouping").unwrap();
        let mut record = RecordedEdit {
            id: 1,
            source: SessionId {
                epoch: epoch.clone(),
                panel: PanelId::new("source").unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            pull_request: None,
            source_title: None,
            created_at: None,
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
        };
        let other_path = FilePath::Utf8("second.txt".into());
        let mut other_file = record.files[0].clone();
        other_file.changed.path = other_path.clone();
        record.files.push(other_file);
        let page = EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            records: vec![record.clone()],
            next: None,
            incomplete: false,
            lines: Vec::new(),
        };
        let file = EditDiffRequest {
            record: 1,
            path: record.files[0].changed.path.clone(),
            page: 0,
        };
        let diff = Arc::new(EditDiff {
            file: record.files[0].clone(),
            page: 0,
            pages: 1,
            sections: Vec::new(),
            fragment: None,
        });
        let mut session = ReviewSession {
            epoch: Some(epoch),
            screen: ReviewScreen {
                page: Some(Arc::new(page.clone())),
                open: opened(file.clone(), &record, Some(diff.clone()), 2),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut updated = page;
        updated.cursor.revision = 2;
        for file in &mut updated.records[0].files {
            file.commit = Some(commit("0123456789abcdef0123456789abcdef01234567"));
        }
        session.install_page(updated.clone());
        assert_eq!(
            Some(session.screen.open[0].record.as_ref()),
            updated.records.first()
        );
        assert_eq!(session.screen.open[0].request, file);
        assert!(Arc::ptr_eq(
            session.screen.open[0].diff.as_ref().unwrap(),
            &diff
        ));
        assert_eq!(session.screen.open[0].page, 2);

        updated.cursor.revision = 3;
        updated.records[0].pull_request = Some(42);
        session.install_page(updated.clone());
        assert_eq!(
            Some(session.screen.open[0].record.as_ref()),
            updated.records.first()
        );
        assert_eq!(session.screen.open[0].request, file);
        assert!(Arc::ptr_eq(
            session.screen.open[0].diff.as_ref().unwrap(),
            &diff
        ));
        assert_eq!(session.screen.open[0].page, 2);

        let retained = Arc::clone(&session.screen.open[0].record);
        let mut newer_record = updated.records[0].clone();
        let unrelated_path = FilePath::Utf8("newer.txt".into());
        newer_record.files[0].changed.path = unrelated_path.clone();
        let new_record_count = u64::from(MAX_EDIT_HISTORY_PAGE);
        updated.cursor.revision += new_record_count;
        updated.records = (2..=new_record_count + 1)
            .rev()
            .map(|id| RecordedEdit {
                id,
                ..newer_record.clone()
            })
            .collect();
        updated.next = Some(2);
        session.install_page(updated);
        assert_eq!(session.screen.open[0].request, file);
        assert!(Arc::ptr_eq(
            session.screen.open[0].diff.as_ref().unwrap(),
            &diff
        ));
        assert_eq!(session.screen.open[0].page, 2);

        let sibling = EditDiffRequest {
            record: retained.id,
            path: other_path,
            page: 0,
        };
        assert_eq!(session.record_for(&sibling), Some(retained.as_ref()));
        assert_eq!(
            session.record_for(&EditDiffRequest {
                record: retained.id,
                path: unrelated_path,
                page: 0
            }),
            None
        );
        session.clear_files();
        assert_eq!(session.record_for(&sibling), None);
    }
}

#[cfg(test)]
mod phase2_client_named_views;
