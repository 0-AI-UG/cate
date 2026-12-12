use super::{Inner, TrustError, TrustHandle};
use crate::repository::agent_attribution::{self, Baseline, Observation};
use cate_foundation::{JsonStore, StoreError};
use cate_model::{
    AgentHookEvent, AgentProvider, EpochId, RecordedAgent, WorktreeId, WorktreeStatus,
};
use cate_protocol::{
    DocumentSnapshot, RpcError, RpcErrorCode as Code,
    agent_rpc::{
        EditCheckout, EditCoverage, EditDiff, EditDiffRequest, EditHistoryCursor, EditHistoryPage,
        EditHistoryPoll, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE, RecordedEdit,
        ReviewPromptRequest, SourceLines,
    },
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, DiffSide},
    terminal_rpc::SessionId,
    trust_rpc::{TrustHealth, TrustSnapshot},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Component, Path},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

mod capture;
mod review_prompt;
pub(super) use capture::reports_edit;

const MAX_HISTORY_BYTES: usize = 1024 * 1024;
const MAX_HISTORY_RECORDS: usize = 128;
const MAX_FILES_PER_EDIT: usize = 16;
const MAX_FRAGMENT_BYTES: usize = 16 * 1024;
const MAX_PATH_BYTES: usize = 512;
const MAX_TITLE_BYTES: usize = 512;
const COMMIT_RECHECK_INTERVAL: Duration = Duration::from_secs(1);

enum CommitMatches<T> {
    Absent,
    Pending,
    Updated(T),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    format: u32,
    last_id: u64,
    // Older histories used the last record ID as their revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<u64>,
    records: VecDeque<Edit>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            format: 1,
            last_id: 0,
            revision: None,
            records: VecDeque::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: u64,
    source: SessionId,
    provider: RecordedAgent,
    conversation: String,
    turn: Option<String>,
    tool: String,
    files: Vec<EditDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull_request: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attribution: Option<Attribution>,
    /// The source panel's title when the edit was captured, kept after that
    /// panel closes (legacy edit store `sourceTitle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_title: Option<String>,
    /// The worktree the source panel worked in; absent in the primary checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<WorktreeId>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Attribution {
    Candidate(Baseline),
    Matched(String),
}

fn error(code: Code, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn storage(_: StoreError) -> RpcError {
    error(Code::Internal, "recorded agent edits are unavailable")
}

fn denied() -> RpcError {
    error(
        Code::Unauthorized,
        "trusted workspace required to view agent edits",
    )
}

fn can_read(trust: &TrustSnapshot) -> bool {
    trust.trusted && trust.decided && trust.health == TrustHealth::Ready
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control)
}

fn valid_title(title: &str) -> bool {
    !title.is_empty() && title.len() <= MAX_TITLE_BYTES && !title.chars().any(char::is_control)
}

fn valid_path(path: &FilePath) -> bool {
    matches!(path, FilePath::Utf8(path) if !path.is_empty() && path.len() <= MAX_PATH_BYTES
        && !path.chars().any(char::is_control)
        && Path::new(path).components().all(|part| matches!(part, Component::Normal(_))))
}

fn store(directory: &Path) -> Result<JsonStore<History>, StoreError> {
    JsonStore::new(
        &directory.join("agent-edits.json"),
        MAX_HISTORY_BYTES,
        History::valid,
    )
}

impl History {
    fn valid(&self) -> bool {
        let mut previous = 0;
        self.format == 1
            && self
                .revision
                .is_none_or(|revision| revision >= self.last_id)
            && self.records.len() <= MAX_HISTORY_RECORDS
            && self.records.iter().all(|record| {
                let ordered = record.id > previous;
                previous = record.id;
                ordered && record.valid()
            })
            && previous == self.last_id
    }

    fn requested<'a>(&'a self, request: &'a EditHistoryRequest) -> impl Iterator<Item = &'a Edit> {
        self.records.iter().rev().filter(|record| {
            request.before.is_none_or(|before| record.id < before)
                && record.within(request.checkout.as_ref(), request.source.as_ref())
        })
    }

    /// Lines changed per source over every record of the request's scope, in first-recorded order.
    fn lines(&self, request: &EditHistoryRequest) -> Vec<SourceLines> {
        let mut lines: Vec<SourceLines> = Vec::new();
        let records = self
            .records
            .iter()
            .filter(|record| record.within(request.checkout.as_ref(), request.source.as_ref()));
        for record in records {
            let (additions, deletions) = record.changed_lines();
            if (additions, deletions) == (0, 0) {
                continue;
            }
            match lines.iter_mut().find(|lines| lines.source == record.source) {
                Some(total) => {
                    total.additions = total.additions.saturating_add(additions);
                    total.deletions = total.deletions.saturating_add(deletions);
                }
                None => lines.push(SourceLines {
                    source: record.source.clone(),
                    additions,
                    deletions,
                }),
            }
        }
        lines
    }

    fn page(&self, request: EditHistoryRequest, epoch: EpochId) -> EditHistoryPage {
        let lines = self.lines(&request);
        let mut matches = self.requested(&request);
        let records: Vec<_> = matches
            .by_ref()
            .take(usize::from(request.limit))
            .map(Edit::summary)
            .collect();
        let next = records
            .last()
            .filter(|_| matches.next().is_some())
            .map(|record| record.id);
        EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch,
                revision: self.revision(),
            },
            records,
            next,
            truncated: self.records.front().is_some_and(|record| record.id > 1),
            lines,
        }
    }

    fn read_diff(self, request: EditDiffRequest) -> Result<EditDiff, RpcError> {
        self.records
            .into_iter()
            .find(|record| record.id == request.record)
            .and_then(|record| {
                record
                    .files
                    .into_iter()
                    .find(|file| file.file.changed.path == request.path)
            })
            .ok_or_else(|| error(Code::Gone, "recorded file edit is unavailable"))
    }

    fn revision(&self) -> u64 {
        self.revision.unwrap_or(self.last_id)
    }

    fn match_candidates(
        &mut self,
        inner: &Inner,
        request: &EditHistoryRequest,
    ) -> CommitMatches<()> {
        // Once history has truncated, its missing records could include a
        // competing capture for any outstanding candidate.
        if self.records.front().is_none_or(|record| record.id != 1)
            || !self
                .records
                .iter()
                .any(|record| matches!(record.attribution, Some(Attribution::Candidate(_))))
        {
            return CommitMatches::Absent;
        }
        let Some(revision) = self.revision().checked_add(1) else {
            return CommitMatches::Absent;
        };
        let workspace = inner._endpoint.paths().workspace();
        // Bound linked repository reads to the checkouts represented on this
        // page. A source filter cannot hide competing path evidence.
        let requested_checkouts: BTreeSet<_> = self
            .requested(request)
            .take(usize::from(request.limit))
            .filter_map(|record| match &record.attribution {
                Some(Attribution::Candidate(baseline)) => Some(baseline.relative()),
                _ => None,
            })
            .collect();
        let mut paths = BTreeMap::new();
        for file in self.records.iter().flat_map(|record| &record.files) {
            let change = &file.file.changed;
            *paths.entry(&change.path).or_insert(0) += 1;
            if let Some(previous) = &change.previous_path {
                *paths.entry(previous).or_insert(0) += 1;
            }
        }
        let candidates = self
            .records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                let Some(Attribution::Candidate(candidate)) = &record.attribution else {
                    return None;
                };
                if !candidate.relative().as_os_str().is_empty()
                    && !requested_checkouts.contains(candidate.relative())
                {
                    return None;
                }
                if record
                    .files
                    .iter()
                    .any(|file| paths[&file.file.changed.path] != 1)
                {
                    return None;
                }
                Some((index, candidate, additions(&record.files)?))
            });
        let mut checkouts = BTreeMap::<_, Vec<_>>::new();
        for (index, candidate, files) in candidates {
            checkouts
                .entry(candidate.relative())
                .or_default()
                .push((index, candidate, files));
        }
        if checkouts.is_empty() {
            return CommitMatches::Absent;
        }
        let mut verified = Vec::new();
        for (relative, candidates) in checkouts {
            let root = workspace.join(relative);
            let Some(observation) = Observation::open(workspace, inner.root_identity, &root) else {
                continue;
            };
            let matches: Vec<_> = candidates
                .into_iter()
                .filter_map(|(index, baseline, files)| {
                    observation
                        .match_additions(baseline, files)
                        .map(|commit| (index, commit.to_owned()))
                })
                .collect();
            if !matches.is_empty() && observation.unchanged() {
                verified.extend(matches);
            }
        }
        if verified.is_empty() {
            return CommitMatches::Pending;
        }
        for (index, commit) in verified {
            self.records[index].attribution = Some(Attribution::Matched(commit));
        }
        self.revision = Some(revision);
        CommitMatches::Updated(())
    }
}

impl Edit {
    fn within(&self, checkout: Option<&EditCheckout>, source: Option<&SessionId>) -> bool {
        checkout.is_none_or(|checkout| *checkout == EditCheckout::of(self.worktree.as_ref()))
            && source.is_none_or(|source| self.source == *source)
    }

    /// Lines added and removed over the captured fragments' hunks.
    fn changed_lines(&self) -> (u64, u64) {
        self.files
            .iter()
            .filter_map(|file| file.fragment.as_ref()?.hunks.as_ref())
            .flatten()
            .fold((0, 0), |(added, removed), hunk| {
                (
                    added + u64::from(hunk.new_end.saturating_sub(hunk.new_start)),
                    removed + u64::from(hunk.old_end.saturating_sub(hunk.old_start)),
                )
            })
    }

    fn summary(&self) -> RecordedEdit {
        RecordedEdit {
            id: self.id,
            source: self.source.clone(),
            provider: self.provider.clone(),
            conversation: self.conversation.clone(),
            turn: self.turn.clone(),
            pull_request: self.pull_request,
            source_title: self.source_title.clone(),
            matching_commit: match &self.attribution {
                Some(Attribution::Matched(commit)) => Some(commit.clone()),
                _ => None,
            },
            files: self.files.iter().map(|edit| edit.file.clone()).collect(),
        }
    }

    fn valid(&self) -> bool {
        self.source.valid()
            && valid_id(&self.conversation)
            && self.turn.as_deref().is_none_or(valid_id)
            && valid_id(&self.tool)
            && self.pull_request != Some(0)
            && self.source_title.as_deref().is_none_or(valid_title)
            && !self.files.is_empty()
            && self.files.len() <= MAX_FILES_PER_EDIT
            && self.attribution.as_ref().is_none_or(|attribution| {
                self.provider.supported() == Some(AgentProvider::Codex)
                    && additions(&self.files).is_some()
                    && match attribution {
                        Attribution::Candidate(baseline) => baseline.valid(),
                        Attribution::Matched(commit) => agent_attribution::valid_commit(commit),
                    }
            })
            && self.files.iter().enumerate().all(|(index, edit)| {
                let change = &edit.file.changed;
                valid_path(&change.path)
                    && change.previous_path.as_ref().is_none_or(valid_path)
                    && self.files[..index]
                        .iter()
                        .all(|file| file.file.changed.path != change.path)
                    && match (edit.file.coverage, &edit.fragment) {
                        (EditCoverage::Unavailable, None) => true,
                        (EditCoverage::Fragment, Some(fragment)) => {
                            let old = match &fragment.old {
                                DiffSide::Text { text } => Some(text.as_str()),
                                DiffSide::Missing
                                    if change.kind == ChangeKind::Added
                                        && change.previous_path.is_none() =>
                                {
                                    Some("")
                                }
                                _ => None,
                            };
                            matches!(
                                (old, &fragment.new),
                                (Some(old), DiffSide::Text { text: new })
                                    if old.len().saturating_add(new.len()) <= MAX_FRAGMENT_BYTES
                            ) && fragment
                                .hunks
                                .as_ref()
                                .is_some_and(|hunks| !hunks.is_empty())
                        }
                        _ => false,
                    }
            })
    }
}

fn addition(edit: &EditDiff) -> Option<(&Path, &str)> {
    let change = &edit.file.changed;
    if change.kind != ChangeKind::Added || change.previous_path.is_some() {
        return None;
    }
    match (&change.path, &edit.fragment.as_ref()?.new) {
        (FilePath::Utf8(path), DiffSide::Text { text }) => Some((Path::new(path), text)),
        _ => None,
    }
}

fn additions(edits: &[EditDiff]) -> Option<impl Iterator<Item = (&Path, &str)>> {
    edits
        .iter()
        .all(|edit| addition(edit).is_some())
        .then(|| edits.iter().filter_map(addition))
}

fn captured_pull_request(
    inner: &Inner,
    snapshot: &DocumentSnapshot,
    report: &capture::Report<'_>,
) -> Option<u32> {
    if &snapshot.epoch != inner._endpoint.epoch() || snapshot.persistence_problem.is_some() {
        return None;
    }
    let mut matches = snapshot
        .document
        .worktrees
        .values()
        .filter(|tree| Path::new(&tree.path) == report.cwd);
    let tree = matches.next()?;
    if tree.status != WorktreeStatus::Ready || matches.next().is_some() {
        return None;
    }
    let pull_request = tree.pr_number?;
    let files = report.files.iter().flat_map(|file| {
        let change = &file.file.changed;
        std::iter::once(&change.path).chain(change.previous_path.as_ref())
    });
    // Capture only admits path strings inside the workspace, including rename sources.
    let files = files.map(|path| match path {
        FilePath::Utf8(path) => Path::new(path),
        _ => unreachable!("agent capture emits only UTF-8 paths"),
    });
    agent_attribution::verify_linked_checkout(
        inner._endpoint.paths().workspace(),
        inner.root_identity,
        report.cwd,
        files,
    )?;
    Some(pull_request)
}

/// Store only admitted evidence, independent of terminal lifetime and Git state.
pub(super) fn record(
    inner: &Inner,
    source: &SessionId,
    event: AgentHookEvent<'_>,
    payload: &Value,
    document: Option<&DocumentSnapshot>,
) -> Result<(), TrustError> {
    let paths = inner._endpoint.paths();
    let Some(conversation) = event.session_id.filter(|id| valid_id(id)) else {
        return Ok(());
    };
    let Some(report) = capture::capture(event.provider, paths.workspace(), payload) else {
        return Ok(());
    };
    if !capture::confined(paths.workspace(), inner.root_identity, &report.files) {
        return Ok(());
    }
    let mut store = store(paths.directory()).map_err(|_| TrustError::Storage)?;
    let mut history = store
        .load_strict()
        .map_err(|_| TrustError::Storage)?
        .unwrap_or_default();
    let turn = event.turn_id.filter(|turn| valid_id(turn));
    // Only an exact retransmission is a duplicate; a later turn may reuse a
    // tool ID for a genuine new edit.
    if let Some(tool) = report.tool
        && history.records.iter().rev().any(|record| {
            record.source == *source
                && record.conversation == conversation
                && record.turn.as_deref() == turn
                && record.tool == tool
        })
    {
        return Ok(());
    }
    let id = history
        .last_id
        .checked_add(1)
        .ok_or(TrustError::Exhausted)?;
    // A provider edit without an operation ID is
    // never deduplicated: a repeated edit may be a genuine second change.
    let tool = report
        .tool
        .map_or_else(|| format!("edit-{id}"), str::to_owned);
    let revision = history
        .revision()
        .checked_add(1)
        .ok_or(TrustError::Exhausted)?;
    let attribution = if event.provider == AgentProvider::Codex
        && let Some(files) = additions(&report.files)
    {
        agent_attribution::containing_checkout(paths.workspace(), files)
            .and_then(|relative| {
                let root = paths.workspace().join(relative);
                let checkout = Observation::open(paths.workspace(), inner.root_identity, &root)?;
                checkout.capture_additions(additions(&report.files)?)
            })
            .map(Attribution::Candidate)
    } else {
        None
    };
    let pull_request =
        document.and_then(|snapshot| captured_pull_request(inner, snapshot, &report));
    let panel = document.and_then(|snapshot| snapshot.document.panels.get(&source.panel));
    let source_title = panel
        .map(|panel| panel.title.clone())
        .filter(|title| valid_title(title));
    let worktree = panel.and_then(|panel| panel.worktree.clone());
    history.records.push_back(Edit {
        id,
        source: source.clone(),
        provider: event.provider.into(),
        conversation: conversation.into(),
        turn: turn.map(str::to_owned),
        tool,
        files: report.files,
        pull_request,
        attribution,
        source_title,
        worktree,
    });
    history.last_id = id;
    history.revision = Some(revision);
    if history.records.len() > MAX_HISTORY_RECORDS {
        history.records.pop_front();
    }
    let mut retained = 0;
    // A pretty-printed record acquires four spaces on each line when
    // nested in the history list. Reserve space for the enclosing object.
    let mut bytes = 128;
    for record in history.records.iter().rev() {
        let encoded = serde_json::to_vec_pretty(record).map_err(|_| TrustError::Storage)?;
        bytes += encoded.len() + 4 * (encoded.iter().filter(|&&b| b == b'\n').count() + 1) + 2;
        if bytes > MAX_HISTORY_BYTES {
            break;
        }
        retained += 1;
    }
    if retained == 0 {
        return Err(TrustError::Storage);
    }
    history.records.drain(..history.records.len() - retained);
    store.save(&history).map_err(|_| TrustError::Storage)?;
    inner.agent_edit_changes.send_replace(());
    Ok(())
}

impl TrustHandle {
    async fn with_edit_store<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, JsonStore<History>) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<T, RpcError> {
        self.process_work(move |inner, state| {
            let trust = inner.verify(state).map_err(|_| denied())?;
            if !can_read(&trust) {
                return Err(denied());
            }
            inner.verify_process_root(state).map_err(|_| denied())?;
            let store = store(inner._endpoint.paths().directory()).map_err(storage)?;
            work(inner, store)
        })
        .await
        .map_err(|cause| {
            let code = if cause == TrustError::Capacity {
                Code::ResourceExhausted
            } else {
                Code::Gone
            };
            error(code, "workspace trust worker unavailable")
        })?
    }

    async fn read_edits<T: Send + 'static>(
        &self,
        read: impl FnOnce(History) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<T, RpcError> {
        self.with_edit_store(move |_, store| {
            read(store.read_only().map_err(storage)?.unwrap_or_default())
        })
        .await
    }

    async fn resolve_commit_matches(
        &self,
        request: EditHistoryRequest,
    ) -> Result<CommitMatches<EditHistoryPage>, RpcError> {
        self.with_edit_store(move |inner, mut store| {
            let mut history = store.load_strict().map_err(storage)?.unwrap_or_default();
            match history.match_candidates(inner, &request) {
                CommitMatches::Absent => Ok(CommitMatches::Absent),
                CommitMatches::Pending => Ok(CommitMatches::Pending),
                CommitMatches::Updated(()) => {
                    store.save(&history).map_err(storage)?;
                    inner.agent_edit_changes.send_replace(());
                    Ok(CommitMatches::Updated(
                        history.page(request, inner._endpoint.epoch().clone()),
                    ))
                }
            }
        })
        .await
    }

    pub(crate) async fn agent_edit_history(
        &self,
        request: EditHistoryRequest,
    ) -> Result<EditHistoryPage, RpcError> {
        if request.limit == 0
            || request.limit > MAX_EDIT_HISTORY_PAGE
            || request.before == Some(0)
            || request
                .source
                .as_ref()
                .is_some_and(|source| !source.valid())
        {
            return Err(error(
                Code::InvalidRequest,
                "invalid agent edit history page",
            ));
        }
        let epoch = self.inner._endpoint.epoch().clone();
        self.read_edits(move |history| Ok(history.page(request, epoch)))
            .await
    }

    pub(crate) async fn poll_agent_edit_history(
        &self,
        request: EditHistoryPoll,
    ) -> Result<EditHistoryPage, RpcError> {
        let mut edits = self.inner.agent_edit_changes.subscribe();
        let mut trust = self.inner.changed.subscribe();
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            edits.borrow_and_update();
            if !can_read(&trust.borrow_and_update()) {
                return Err(denied());
            }
            let page = self.agent_edit_history(request.page.clone()).await;
            if !can_read(&trust.borrow()) {
                return Err(denied());
            }
            if page
                .as_ref()
                .is_err_and(|error| error.code == Code::ResourceExhausted)
                && Instant::now() < deadline
            {
                // Leave the trust worker available for agent hook reports and revocation.
                let retry = deadline.min(Instant::now() + Duration::from_millis(50));
                let _ = timeout_at(retry, trust.changed()).await;
                continue;
            }
            let page = page?;
            if request.after.epoch != page.cursor.epoch
                || request.after.revision > page.cursor.revision
            {
                return Err(error(
                    Code::Conflict,
                    "recorded agent edits observation changed",
                ));
            }
            if request.after.revision < page.cursor.revision || Instant::now() >= deadline {
                return Ok(page);
            }
            let matched = self.resolve_commit_matches(request.page.clone()).await;
            if !can_read(&trust.borrow()) {
                return Err(denied());
            }
            let recheck = match matched {
                Ok(CommitMatches::Updated(updated)) => return Ok(updated),
                Ok(CommitMatches::Absent) => false,
                Ok(CommitMatches::Pending)
                | Err(RpcError {
                    code: Code::ResourceExhausted,
                    ..
                }) => true,
                Err(error) => return Err(error),
            };
            let wake_at = if recheck {
                deadline.min(Instant::now() + COMMIT_RECHECK_INTERVAL)
            } else {
                deadline
            };
            let changed = timeout_at(wake_at, async {
                tokio::select! {
                    result = trust.changed() => result,
                    result = edits.changed() => result,
                }
            })
            .await;
            if matches!(changed, Ok(Err(_))) {
                return Err(error(
                    Code::Gone,
                    "recorded agent edits observation stopped",
                ));
            }
        }
    }

    pub(crate) async fn agent_review_prompt(
        &self,
        request: ReviewPromptRequest,
    ) -> Result<String, RpcError> {
        if request
            .source
            .as_ref()
            .is_some_and(|source| !source.valid())
        {
            return Err(error(Code::InvalidRequest, "invalid agent review scope"));
        }
        self.read_edits(move |history| {
            history.review_prompt(request.checkout.as_ref(), request.source.as_ref())
        })
        .await
    }

    pub(crate) async fn agent_edit_diff(
        &self,
        request: EditDiffRequest,
    ) -> Result<EditDiff, RpcError> {
        if request.record == 0 || !valid_path(&request.path) {
            return Err(error(Code::InvalidRequest, "invalid recorded file edit"));
        }
        self.read_edits(move |history| history.read_diff(request))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{
        agent_rpc::EditFile,
        repository_rpc::{ChangedFile, DiffHunk, FileDiff},
    };

    pub(super) fn source(panel: &str) -> SessionId {
        SessionId {
            epoch: EpochId::new("fixture-epoch").unwrap(),
            panel: cate_model::PanelId::new(panel).unwrap(),
            generation: 1,
        }
    }

    pub(super) fn edit(id: u64, source: SessionId, hunks: &[(u32, u32, u32, u32)]) -> Edit {
        let file = |hunks: Option<Vec<DiffHunk>>| EditDiff {
            file: EditFile {
                changed: ChangedFile {
                    path: FilePath::Utf8(format!("file-{id}.rs")),
                    previous_path: None,
                    kind: ChangeKind::Modified,
                },
                coverage: if hunks.is_some() {
                    EditCoverage::Fragment
                } else {
                    EditCoverage::Unavailable
                },
            },
            fragment: hunks.map(|hunks| FileDiff {
                old: DiffSide::Text { text: "a\n".into() },
                new: DiffSide::Text { text: "b\n".into() },
                hunks: Some(hunks),
            }),
        };
        let hunks = hunks
            .iter()
            .map(|&(old_start, old_end, new_start, new_end)| DiffHunk {
                old_start,
                old_end,
                new_start,
                new_end,
            })
            .collect();
        Edit {
            id,
            source,
            provider: AgentProvider::ClaudeCode.into(),
            conversation: "conversation".into(),
            turn: None,
            tool: format!("tool-{id}"),
            files: vec![file(Some(hunks)), file(None)],
            pull_request: None,
            attribution: None,
            source_title: None,
            worktree: None,
        }
    }

    #[test]
    fn changed_lines_sum_each_source_over_retained_records() {
        let (first, second) = (source("agent-one"), source("agent-two"));
        let history = History {
            format: 1,
            last_id: 3,
            revision: None,
            records: VecDeque::from([
                edit(1, first.clone(), &[(0, 2, 0, 3), (10, 10, 11, 12)]),
                edit(2, second.clone(), &[(4, 5, 4, 4)]),
                edit(3, first.clone(), &[(1, 1, 1, 4)]),
            ]),
        };
        let all = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 1,
        };
        let page = history.page(all.clone(), EpochId::new("fixture-epoch").unwrap());
        // The page holds one record, the totals every record.
        assert_eq!(page.records.len(), 1);
        assert_eq!(
            page.lines,
            vec![
                SourceLines {
                    source: first.clone(),
                    additions: 7,
                    deletions: 2,
                },
                SourceLines {
                    source: second.clone(),
                    additions: 0,
                    deletions: 1,
                },
            ]
        );
        assert!(page.valid_lines(&all));
        let filtered = EditHistoryRequest {
            source: Some(second.clone()),
            ..all
        };
        assert_eq!(history.lines(&filtered).len(), 1);
        assert_eq!(history.lines(&filtered)[0].source, second);
    }

    #[test]
    fn the_recorded_edits_of_a_former_agent_stay_readable() {
        use std::os::unix::fs::PermissionsExt;

        let run = cate_test_support::TestRun::new().unwrap();
        let directory = run.root().canonicalize().unwrap();
        let mut history = History {
            last_id: 2,
            records: VecDeque::from([
                edit(1, source("agent-one"), &[(0, 1, 0, 1)]),
                edit(2, source("agent-two"), &[(0, 2, 0, 3)]),
            ]),
            ..History::default()
        };
        for record in &mut history.records {
            record.files.truncate(1);
        }
        // The file as a runtime that still supported Grok left it.
        let mut saved = serde_json::to_value(&history).unwrap();
        saved["records"][1]["provider"] = serde_json::json!("grok");
        let path = directory.join("agent-edits.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&saved).unwrap()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut store = store(&directory).unwrap();
        let restored = store.load_strict().unwrap().unwrap();
        let request = EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: 8,
        };
        let page = restored.page(request, EpochId::new("fixture-epoch").unwrap());
        let [former, supported] = page.records.as_slice() else {
            panic!("both recorded edits stay in Review");
        };
        assert_eq!(former.provider.as_str(), "grok");
        assert_eq!(former.provider.supported(), None);
        assert_eq!(former.files.len(), 1);
        assert_eq!(supported.provider, AgentProvider::ClaudeCode.into());
        // A later edit rewrites the file without losing the name.
        store.save(&restored).unwrap();
        let rewritten: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(rewritten, saved);
    }

    #[test]
    fn a_checkout_admits_only_the_edits_made_in_it() {
        let (first, second) = (source("agent-one"), source("agent-two"));
        let feature = WorktreeId::new("feature").unwrap();
        let mut linked = edit(2, second.clone(), &[(0, 1, 0, 1)]);
        linked.worktree = Some(feature.clone());
        // The first agent moved to the worktree for its second edit.
        let mut moved = edit(3, first.clone(), &[(0, 1, 0, 1)]);
        moved.worktree = Some(feature.clone());
        let history = History {
            last_id: 3,
            records: VecDeque::from([edit(1, first.clone(), &[(0, 1, 0, 1)]), linked, moved]),
            ..History::default()
        };
        let seen = |checkout: Option<EditCheckout>, source: Option<SessionId>| {
            let request = EditHistoryRequest {
                checkout,
                source,
                before: None,
                limit: 8,
            };
            let page = history.page(request, EpochId::new("fixture-epoch").unwrap());
            let ids: Vec<_> = page.records.iter().map(|record| record.id).collect();
            (ids, page.lines.len())
        };
        let linked = EditCheckout::of(Some(&feature));
        assert_eq!(seen(None, None), (vec![3, 2, 1], 2));
        assert_eq!(seen(Some(EditCheckout::of(None)), None), (vec![1], 1));
        assert_eq!(seen(Some(linked.clone()), None), (vec![3, 2], 2));
        assert_eq!(
            seen(Some(linked.clone()), Some(first.clone())),
            (vec![3], 1)
        );
        let prompt = history.review_prompt(Some(&linked), Some(&first)).unwrap();
        assert!(prompt.contains("Record 3 ") && !prompt.contains("Record 1 "));
    }
}
