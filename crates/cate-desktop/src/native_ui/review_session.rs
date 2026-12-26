use super::review_tree::{Folds, RowKey, Tree};
use cate_client::{
    AgentReviewQuery, AgentReviewReply, DocumentConnectionState, MAX_REVIEW_PANELS, TrustState,
};
use cate_desktop::LocalReconnectSession;
use cate_model::{Batch, EpochId, Operation, PanelId, PanelKind, WorktreeId};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{
        EditChanges, EditChangesRequest, EditCheckout, EditDiff, EditDiffRequest,
        EditHistoryCursor, RecordedEdit,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[cfg(test)]
mod phase2_desktop_panels_review;
#[cfg(test)]
mod phase2_shared_review;

pub(super) enum ReviewAction {
    /// Shows the edits of one terminal, or of all.
    Source(Option<PanelId>),
    /// Opens or closes a row of the tree.
    Toggle(RowKey),
    Refresh,
    /// Legacy "Collapse all files": closes every file and edit.
    CollapseAll,
    /// Turns to another page of an open edit's diff.
    DiffPage {
        edit: RowKey,
        page: u32,
    },
    /// Reads the diff of an open edit again.
    Reload(RowKey),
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
    pub source: Option<PanelId>,
    /// The terminals of the canvas area it is of; None shows all.
    pub among: Option<Arc<BTreeSet<PanelId>>>,
    pub sources: Arc<Vec<ReviewSource>>,
    /// Every edit recorded in the checkout, newest first, once `loaded`.
    pub records: Arc<Vec<Arc<RecordedEdit>>>,
    pub loaded: bool,
    pub folds: Arc<Folds>,
    /// The diff of every edit that was opened, by [`RowKey::Edit`].
    pub diffs: Arc<BTreeMap<RowKey, OpenDiff>>,
    pub loading: bool,
    pub error: Option<&'static str>,
}

/// One page of the diff of an opened edit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct OpenDiff {
    pub page: u32,
    pub state: DiffState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum DiffState {
    #[default]
    Loading,
    Shown(Arc<EditDiff>),
    Failed,
}

impl ReviewScreen {
    /// A Review panel that has no live session yet.
    pub(super) fn idle(available: bool) -> Self {
        Self {
            available,
            ..Default::default()
        }
    }

    /// The edits of the picked terminal, or of all, in its area.
    pub(super) fn shown(&self) -> impl Iterator<Item = &Arc<RecordedEdit>> {
        let source = self.source.as_ref();
        let within = move |record: &&Arc<RecordedEdit>| {
            let panel = &record.source.panel;
            let among = self.among.as_ref();
            source.is_none_or(|source| panel == source)
                && among.is_none_or(|among| among.contains(panel))
        };
        self.records.iter().filter(within)
    }

    /// The name a record's terminal goes by.
    pub(super) fn title<'a>(&'a self, record: &'a RecordedEdit) -> &'a str {
        self.sources
            .iter()
            .find(|source| source.panel == record.source.panel)
            .map(|source| source.label.as_str())
            .or(record.source_title.as_deref())
            .unwrap_or("Closed terminal")
    }

    /// The edits whose diff is open, top to bottom.
    fn open_edits(&self) -> Vec<(RowKey, EditDiffRequest)> {
        Tree::new(
            self.shown(),
            |_, _| true,
            self.source.is_some(),
            &self.folds,
        )
        .rows
        .iter()
        .filter_map(|row| row.open_edit())
        .map(|edit| (edit.key(), edit.request()))
        .collect()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReviewSource {
    pub panel: PanelId,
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
    /// What was folded in the panels that are not on screen now.
    folds: BTreeMap<PanelId, Arc<Folds>>,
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
        for (panel, session) in &self.sessions {
            if !wanted.contains(panel) {
                let folds = Arc::clone(&session.screen.folds);
                self.folds.insert(panel.clone(), folds);
            }
        }
        self.sessions.retain(|panel, _| wanted.contains(panel));
        if let Some(client) = client.as_deref_mut() {
            let sessions = &self.sessions;
            client
                .agent_review()
                .retain(|panel| sessions.contains_key(panel));
        }
        for panel in wanted {
            let session = self.sessions.entry(panel.clone()).or_insert_with(|| {
                let mut session = ReviewSession::default();
                session.screen.folds = self.folds.remove(panel).unwrap_or_default();
                session
            });
            session.reconcile(client.as_deref_mut(), panel, layout_editable);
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
        let Self {
            sessions, screens, ..
        } = self;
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
    /// Every record of the checkout, as far as it was read.
    known: BTreeMap<u64, Arc<RecordedEdit>>,
    /// Where reading goes on.
    cursor: Option<EditHistoryCursor>,
    /// The terminals whose edits were read, each with its last recorded title.
    recorded: Vec<(PanelId, Option<String>)>,
    /// The edit and page whose diff the one reply slot is loading.
    in_flight: Option<(RowKey, u32)>,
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
        let source = client
            .as_deref()
            .and_then(|client| stored_source(client, panel, checkout.as_ref()));
        let same_review = self.epoch == epoch && self.screen.panel == ready_panel;
        if !same_review || self.checkout != checkout {
            let available = epoch.is_some();
            self.epoch = epoch;
            self.screen = ReviewScreen {
                available,
                panel: ready_panel,
                source: source.clone(),
                folds: Arc::clone(&self.screen.folds),
                ..Default::default()
            };
            self.checkout = checkout;
            self.known.clear();
            self.cursor = None;
            self.recorded.clear();
            self.in_flight = None;
            if let Some(client) = client.as_deref_mut() {
                client.agent_review().cancel(panel);
                client.agent_review().cancel_observation(panel);
                if self.screen.panel.is_some() {
                    self.read(client, panel, false);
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
        self.show_source(client, panel, source);
        self.show_area(client, panel);
        self.take_reply(client, panel);
        match client.agent_review().take_observation(panel) {
            Some(Ok(changes)) => self.install(changes),
            Some(Err(error)) if error.code == RpcErrorCode::Unauthorized => {
                client.agent_review().cancel(panel);
                self.known.clear();
                self.cursor = None;
                self.in_flight = None;
                self.screen.records = Arc::default();
                self.screen.loaded = false;
                self.screen.sources = Arc::default();
                self.screen.loading = false;
                self.screen.error = Some("Workspace trust is required to review agent edits.");
                self.recorded.clear();
                return;
            }
            _ => {}
        }
        self.sources(client);
    }

    /// Takes the answer to the last read. A diff that cannot be read says so
    /// at its own file only.
    fn take_reply(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        if let Some(reply) = client.agent_review().take_reply(panel) {
            let loaded = self.in_flight.take();
            match reply {
                Ok(AgentReviewReply::Changes(changes)) => {
                    let more = changes.more;
                    self.install(changes);
                    if more {
                        self.read(client, panel, false);
                    }
                }
                Ok(AgentReviewReply::Diff(diff)) => {
                    if let Some((edit, page)) = loaded
                        && page == diff.page
                    {
                        self.set_diff(edit, page, DiffState::Shown(Arc::new(diff)));
                    }
                }
                Err(error) => match loaded {
                    Some((edit, page)) if error.code != RpcErrorCode::Unauthorized => {
                        self.set_diff(edit, page, DiffState::Failed);
                    }
                    _ => {
                        // Read from the beginning the next time.
                        self.known.clear();
                        self.cursor = None;
                        self.screen.loading = false;
                        self.screen.error = Some(match error.code {
                            RpcErrorCode::Unauthorized => {
                                "Workspace trust is required to review agent edits."
                            }
                            _ => "Could not load the recorded agent edits.",
                        });
                    }
                },
            }
            self.load_next_diff(client, panel);
        }
    }

    fn observe(&self, client: &mut LocalReconnectSession, panel: &PanelId) {
        if self.screen.loaded
            && !self.screen.loading
            && self.screen.panel.is_some()
            && review_epoch(client) == self.epoch.as_ref()
        {
            client.agent_review().observe(panel, self.request(false));
        }
    }

    fn act(&mut self, client: &mut LocalReconnectSession, panel: &PanelId, action: ReviewAction) {
        if self.screen.panel.as_ref() != Some(panel) || review_epoch(client) != self.epoch.as_ref()
        {
            return;
        }
        match action {
            ReviewAction::Source(source) => {
                let picked = client.submit(Batch {
                    operations: vec![Operation::SetReviewSource {
                        id: panel.clone(),
                        worktree: self.checkout.clone(),
                        source,
                    }],
                    discard: Default::default(),
                });
                match picked {
                    Ok(_) => {
                        let source = stored_source(client, panel, self.checkout.as_ref());
                        self.show_source(client, panel, source);
                    }
                    Err(_) => self.screen.error = Some("Could not update the review scope."),
                }
            }
            ReviewAction::Toggle(row) => {
                Arc::make_mut(&mut self.screen.folds).toggle(row);
                self.release_diffs(client, panel);
                self.load_next_diff(client, panel);
            }
            ReviewAction::Refresh => {
                self.read(client, panel, true);
                let _ = client.refresh_terminal_sessions();
            }
            ReviewAction::CollapseAll => {
                Arc::make_mut(&mut self.screen.folds).collapse_files();
                self.release_diffs(client, panel);
            }
            ReviewAction::DiffPage { edit, page } => {
                self.set_diff(edit, page, DiffState::Loading);
                self.load_next_diff(client, panel);
            }
            ReviewAction::Reload(edit) => {
                if let Some(diff) = self.screen.diffs.get(&edit) {
                    let page = diff.page;
                    self.set_diff(edit, page, DiffState::Loading);
                    self.load_next_diff(client, panel);
                }
            }
        }
    }

    fn show_source(
        &mut self,
        client: &mut LocalReconnectSession,
        panel: &PanelId,
        source: Option<PanelId>,
    ) {
        if self.screen.source != source {
            self.screen.source = source;
            self.release_diffs(client, panel);
            self.load_next_diff(client, panel);
        }
    }

    /// The area's edits follow the panels that move in and out of it.
    fn show_area(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        let among = client.session().core().projection().and_then(|known| {
            let document = known.visible();
            document.reviewed_panels(document.panels.get(panel)?)
        });
        if self.screen.among.as_deref() != among.as_ref() {
            self.screen.among = among.map(Arc::new);
            self.release_diffs(client, panel);
            self.load_next_diff(client, panel);
        }
    }

    /// Requests the diff of the first open edit that has none yet.
    fn load_next_diff(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        if self.in_flight.is_some() || self.screen.loading {
            return;
        }
        let next = self
            .screen
            .open_edits()
            .into_iter()
            .find_map(|(edit, request)| {
                let open = self.screen.diffs.get(&edit).cloned().unwrap_or_default();
                (open.state == DiffState::Loading).then_some((edit, request, open.page))
            });
        if let Some((edit, request, page)) = next {
            self.set_diff(edit.clone(), page, DiffState::Loading);
            self.in_flight = Some((edit, page));
            let request = EditDiffRequest { page, ..request };
            client
                .agent_review()
                .submit(panel, AgentReviewQuery::Diff(request));
        }
    }

    fn set_diff(&mut self, edit: RowKey, page: u32, state: DiffState) {
        Arc::make_mut(&mut self.screen.diffs).insert(edit, OpenDiff { page, state });
    }

    /// Forgets the text of closed edits; they keep their page.
    fn release_diffs(&mut self, client: &mut LocalReconnectSession, panel: &PanelId) {
        let open: BTreeSet<_> = self
            .screen
            .open_edits()
            .into_iter()
            .map(|(edit, _)| edit)
            .collect();
        for (edit, diff) in Arc::make_mut(&mut self.screen.diffs) {
            if !open.contains(edit) {
                diff.state = DiffState::Loading;
            }
        }
        if self
            .in_flight
            .take_if(|(edit, _)| !open.contains(edit))
            .is_some()
        {
            client.agent_review().cancel(panel);
        }
    }

    /// Reads what the history holds after the cursor. With `refresh`, Git is
    /// looked at first.
    fn read(&mut self, client: &mut LocalReconnectSession, panel: &PanelId, refresh: bool) {
        self.screen.error = None;
        self.screen.loading = true;
        self.in_flight = None;
        client.agent_review().cancel_observation(panel);
        client
            .agent_review()
            .submit(panel, AgentReviewQuery::Changes(self.request(refresh)));
    }

    fn request(&self, refresh: bool) -> EditChangesRequest {
        EditChangesRequest {
            checkout: Some(EditCheckout::of(self.checkout.as_ref())),
            after: self.cursor.clone(),
            refresh,
        }
    }

    /// Shows the history as soon as all of it was read.
    fn install(&mut self, changes: EditChanges) {
        if self.epoch.as_ref() != Some(&changes.cursor.epoch) {
            return;
        }
        let changed = !changes.records.is_empty() || !changes.removed.is_empty();
        for id in &changes.removed {
            self.known.remove(id);
        }
        for record in changes.records {
            self.known.insert(record.id, Arc::new(record));
        }
        self.cursor = Some(changes.cursor);
        if changes.more {
            return;
        }
        self.screen.loading = false;
        let complete = self.known.len() == self.screen.records.len();
        if self.screen.loaded && !changed && complete {
            return;
        }
        self.screen.loaded = true;
        // Newest first: the first title of a terminal is its last one.
        let mut titles: BTreeMap<&PanelId, usize> = BTreeMap::new();
        self.recorded.clear();
        for record in self.known.values().rev() {
            let place = *titles.entry(&record.source.panel).or_insert_with(|| {
                let panel = record.source.panel.clone();
                self.recorded.push((panel, None));
                self.recorded.len() - 1
            });
            let title = &mut self.recorded[place].1;
            if title.is_none() {
                title.clone_from(&record.source_title);
            }
        }
        self.screen.records = Arc::new(self.known.values().rev().cloned().collect());
    }

    fn sources(&mut self, client: &LocalReconnectSession) {
        let session = client.session();
        let Some(projection) = session.core().projection() else {
            return;
        };
        let snapshot = projection.confirmed();
        let document = &snapshot.document;
        let title = |panel: &PanelId| {
            let title = &document.panels.get(panel)?.title;
            (!title.is_empty()).then(|| title.clone())
        };
        let mut sources: Vec<ReviewSource> = Vec::new();
        // A closed terminal, and one that moved to another checkout, keeps
        // its edits here.
        let recorded = self
            .recorded
            .iter()
            .map(|(panel, title)| (panel, title.as_ref()));
        for (panel, recorded) in recorded {
            let label = title(panel)
                .or_else(|| recorded.cloned())
                .unwrap_or_else(|| untitled(panel));
            sources.push(ReviewSource {
                panel: panel.clone(),
                label,
            });
        }
        if *self.screen.sources != sources {
            self.screen.sources = Arc::new(sources);
        }
    }
}

/// The terminal whose edits the Review `panel` shows in `checkout`.
fn stored_source(
    client: &LocalReconnectSession,
    panel: &PanelId,
    checkout: Option<&WorktreeId>,
) -> Option<PanelId> {
    let document = client.session().core().projection()?.visible();
    cate_model::review::review_source(document.panels.get(panel)?, checkout)
}

/// Shows the edits of the terminal `source` in the Review panel `review`,
/// which moves to that terminal's checkout `worktree` (Electron
/// `openAgentChanges`).
pub(super) fn retarget(
    review: &PanelId,
    worktree: Option<WorktreeId>,
    source: PanelId,
) -> Vec<Operation> {
    vec![
        Operation::SetPanelWorktree {
            id: review.clone(),
            worktree: worktree.clone(),
        },
        Operation::SetReviewSource {
            id: review.clone(),
            worktree,
            source: Some(source),
        },
    ]
}

/// The name of a terminal that has no title.
fn untitled(panel: &PanelId) -> String {
    let id: String = panel.as_str().chars().take(8).collect();
    format!("Terminal {id}")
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
impl ReviewScreen {
    /// The row of the file that `request` names.
    fn file_row(&self, request: &EditDiffRequest) -> RowKey {
        let mut records = self.records.iter();
        let record = records.find(|record| record.id == request.record);
        let panel = record.expect("a shown record").source.panel.clone();
        RowKey::File(panel, request.path.clone())
    }

    /// The diff of an open edit, once it is read.
    fn shown_diff(&self, request: &EditDiffRequest) -> Option<&Arc<EditDiff>> {
        let edit = RowKey::Edit(request.record, request.path.clone());
        self.open_edits().iter().find(|(open, _)| *open == edit)?;
        match &self.diffs.get(&edit)?.state {
            DiffState::Shown(diff) => Some(diff),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;
    use cate_protocol::{
        agent_rpc::{EditCommit, EditCoverage, EditFile, EditHistoryCursor},
        file_rpc::FilePath,
        repository_rpc::{ChangeKind, ChangedFile},
        terminal_rpc::SessionId,
    };

    fn commit(id: &str) -> EditCommit {
        EditCommit {
            id: id.into(),
            message: None,
            date: None,
        }
    }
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
        sessions.sessions.get_mut(&panel(1)).unwrap().screen.source =
            Some(PanelId::new("agent").unwrap());
        sessions.reconcile(None, &[panel(1), panel(0)], true);
        let screens = sessions.screen();
        assert_eq!(screens.panels.len(), 2);
        assert!(Arc::ptr_eq(&screens.panels[&panel(0)], &first));
        assert!(screens.panel(&panel(1)).unwrap().source.is_some());
        assert!(screens.panel(&panel(0)).unwrap().source.is_none());
        assert!(screens.panel(&panel(2)).is_none());

        // What was folded stays so while the panel is off screen.
        let row = RowKey::Terminal(PanelId::new("agent").unwrap());
        let session = sessions.sessions.get_mut(&panel(1)).unwrap();
        Arc::make_mut(&mut session.screen.folds).toggle(row.clone());
        sessions.reconcile(None, &[], true);
        assert!(sessions.screen().panels.is_empty());
        sessions.reconcile(None, &[panel(1)], true);
        assert!(!sessions.screen().panels[&panel(1)].folds.is_open(&row));
    }

    fn record(id: u64, source: &str, title: Option<&str>) -> RecordedEdit {
        RecordedEdit {
            id,
            source: SessionId {
                epoch: EpochId::new("review-session").unwrap(),
                panel: PanelId::new(source).unwrap(),
                generation: 1,
            },
            provider: AgentProvider::Codex.into(),
            conversation: "fixture".into(),
            turn: None,
            tool: None,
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
                ambiguous: false,
                additions: None,
                deletions: None,
                commit: None,
                uncommitted: false,
            }],
        }
    }

    fn changes(revision: u64, records: Vec<RecordedEdit>) -> EditChanges {
        EditChanges {
            cursor: EditHistoryCursor {
                epoch: EpochId::new("review-session").unwrap(),
                revision,
            },
            records,
            removed: Vec::new(),
            more: false,
        }
    }

    fn session() -> ReviewSession {
        ReviewSession {
            epoch: Some(EpochId::new("review-session").unwrap()),
            ..Default::default()
        }
    }

    #[test]
    fn the_history_shows_once_all_of_it_was_read_and_then_follows_each_change() {
        let mut session = session();
        let mut part = changes(1, vec![record(1, "one", None)]);
        part.more = true;
        session.install(part);
        assert!(!session.screen.loaded && session.screen.records.is_empty());
        session.install(changes(2, vec![record(2, "two", None)]));
        let ids = |session: &ReviewSession| -> Vec<u64> {
            session.screen.shown().map(|record| record.id).collect()
        };
        assert!(session.screen.loaded);
        assert_eq!(ids(&session), [2, 1]);
        session.screen.source = Some(PanelId::new("one").unwrap());
        assert_eq!(ids(&session), [1]);
        session.screen.source = None;
        let before = session.screen.records.clone();
        session.install(changes(2, vec![]));
        assert!(Arc::ptr_eq(&session.screen.records, &before));
        let mut change = changes(4, vec![record(3, "one", None)]);
        change.removed = vec![2];
        session.install(change);
        assert_eq!(ids(&session), [3, 1]);
    }

    #[test]
    fn a_closed_terminal_keeps_the_title_recorded_with_its_edits() {
        let mut session = session();
        session.install(changes(
            2,
            vec![
                record(2, "named", Some("Fix checkout races")),
                record(1, "untitled", None),
            ],
        ));
        // A later page without that terminal still remembers its title.
        session.install(changes(3, vec![record(3, "untitled", None)]));
        let known = |panel: &str, title: Option<&str>| {
            (PanelId::new(panel).unwrap(), title.map(str::to_owned))
        };
        assert_eq!(
            session.recorded,
            [
                known("untitled", None),
                known("named", Some("Fix checkout races")),
            ]
        );
        let panel = PanelId::new("12345678-9abc").unwrap();
        assert_eq!(untitled(&panel), "Terminal 12345678");
    }

    #[test]
    fn a_new_commit_keeps_the_open_diff_and_its_page() {
        let mut session = session();
        let mut edit = record(1, "source", None);
        session.install(changes(1, vec![edit.clone()]));
        let request = EditDiffRequest {
            record: 1,
            path: edit.files[0].changed.path.clone(),
            page: 0,
        };
        let row = session.screen.file_row(&request);
        Arc::make_mut(&mut session.screen.folds).toggle(row);
        let diff = Arc::new(EditDiff {
            file: edit.files[0].clone(),
            page: 2,
            pages: 3,
            sections: Vec::new(),
            fragment: None,
        });
        let key = RowKey::Edit(1, request.path.clone());
        session.set_diff(key, 2, DiffState::Shown(diff.clone()));
        edit.files[0].commit = Some(commit("0123456789abcdef0123456789abcdef01234567"));
        session.install(changes(2, vec![edit.clone()]));
        assert_eq!(session.screen.records[0].as_ref(), &edit);
        assert!(Arc::ptr_eq(
            session.screen.shown_diff(&request).unwrap(),
            &diff
        ));
    }
}

#[cfg(test)]
mod phase2_client_named_views;
