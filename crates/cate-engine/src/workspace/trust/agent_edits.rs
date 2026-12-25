use super::{Inner, TrustError, TrustHandle};
use crate::repository::{
    patch::{Blocks, Patch},
    patch_history::{self, Evidence, Key, Tracked},
};
use cate_foundation::StoreError;
use cate_model::{AgentHookEvent, EpochId, PanelId, RecordedAgent, WorktreeId, WorktreeStatus};
use cate_protocol::{
    DocumentSnapshot, RpcError, RpcErrorCode as Code,
    agent_rpc::{
        EditChanges, EditChangesRequest, EditCheckout, EditCommit, EditCoverage, EditDiff,
        EditDiffRequest, EditFile, EditHistoryCursor, EditHistoryPage, EditHistoryPoll,
        EditHistoryRequest, MAX_EDIT_COMMIT_MESSAGE_BYTES, MAX_EDIT_HISTORY_PAGE,
        MAX_EDIT_LINE_SOURCES, RecordedEdit, ReviewPromptRequest, SourceLines,
    },
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile, DiffSide},
    terminal_rpc::SessionId,
    trust_rpc::{TrustHealth, TrustSnapshot},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    ops::Bound,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{Instant, timeout_at};

mod capture;
mod legacy;
mod review_prompt;
mod store;
pub(super) use capture::reports_edit;
pub(super) use store::EditStore;

const MAX_PATH_BYTES: usize = 4096;
const MAX_TITLE_BYTES: usize = 512;
/// An edit of more files is kept as several records, so that each fits into
/// one page.
const MAX_FILES_PER_RECORD: usize = 100;
const MAX_PAGE_BYTES: usize = 512 * 1024;
/// How often a waiting reader looks at Git, at least.
const GIT_RECHECK_INTERVAL: Duration = Duration::from_secs(1);
/// Looking at Git may take this part of the time at most.
const GIT_RECHECK_SHARE: u32 = 50;

#[derive(Clone, Serialize, Deserialize)]
struct Edit {
    id: u64,
    source: SessionId,
    provider: RecordedAgent,
    conversation: String,
    turn: Option<String>,
    tool: String,
    /// Milliseconds since the epoch. Records of older versions have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<i64>,
    files: Vec<StoredFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull_request: Option<u32>,
    /// The source panel's title when the edit was captured, kept after that
    /// panel closes (legacy edit store `sourceTitle`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_title: Option<String>,
    /// The worktree the source panel worked in; absent in the primary checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<WorktreeId>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredFile {
    changed: ChangedFile,
    coverage: EditCoverage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    additions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deletions: Option<u32>,
    /// The reported change as unified hunks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkout: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<EditCommit>,
    /// Read from Git while the runtime lives, never stored.
    #[serde(skip)]
    uncommitted: bool,
    #[serde(skip)]
    blocks: OnceLock<Arc<Blocks>>,
}

impl StoredFile {
    /// `reported` are the added and removed lines a tool names without
    /// showing them.
    fn new(
        changed: ChangedFile,
        coverage: EditCoverage,
        patch: Option<Patch>,
        reported: Option<(u32, u32)>,
    ) -> Self {
        let counts = patch.as_ref().map(Patch::counts).or(reported);
        Self {
            changed,
            coverage: if patch.is_some() {
                coverage
            } else {
                EditCoverage::Unavailable
            },
            additions: counts.map(|counts| counts.0),
            deletions: counts.map(|counts| counts.1),
            patch: patch.map(|patch| patch.text()),
            checkout: None,
            base: None,
            commit: None,
            uncommitted: false,
            blocks: OnceLock::new(),
        }
    }

    /// The added and removed lines as the tool counted them, when it did.
    fn with_lines(mut self, reported: Option<(u32, u32)>) -> Self {
        if let Some((additions, deletions)) = reported {
            self.additions = Some(additions);
            self.deletions = Some(deletions);
        }
        self
    }

    fn patch(&self) -> Option<Patch> {
        Patch::parse(self.patch.as_deref()?)
    }

    fn blocks(&self) -> Arc<Blocks> {
        self.blocks
            .get_or_init(|| Arc::new(self.patch().unwrap_or_default().blocks()))
            .clone()
    }

    fn summary(&self) -> EditFile {
        EditFile {
            changed: self.changed.clone(),
            coverage: self.coverage,
            additions: self.additions,
            deletions: self.deletions,
            commit: self.commit.clone(),
            uncommitted: self.uncommitted,
        }
    }

    fn valid(&self) -> bool {
        valid_path(&self.changed.path)
            && self.changed.previous_path.as_ref().is_none_or(valid_path)
            && (self.coverage == EditCoverage::Unavailable) == self.patch.is_none()
            && self.base.as_deref().is_none_or(patch_history::valid_commit)
            && self.commit.as_ref().is_none_or(|commit| {
                patch_history::valid_commit(&commit.id)
                    && commit
                        .message
                        .as_ref()
                        .is_none_or(|message| message.len() <= MAX_EDIT_COMMIT_MESSAGE_BYTES)
            })
    }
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

/// Recorded paths are UTF-8 names below the workspace.
fn native(path: &FilePath) -> &Path {
    match path {
        FilePath::Utf8(path) => Path::new(path),
        _ => unreachable!("agent capture emits only UTF-8 paths"),
    }
}

impl EditStore {
    /// The records of one scope, newest first.
    fn within<'a>(
        &'a self,
        checkout: Option<&'a EditCheckout>,
        source: Option<&'a PanelId>,
    ) -> impl Iterator<Item = &'a Edit> {
        self.records
            .values()
            .rev()
            .map(Arc::as_ref)
            .filter(move |record| record.within(checkout, source))
    }

    /// Lines changed per terminal over every record of the request's scope.
    /// The terminal that changed something last comes first.
    fn lines(&self, request: &EditHistoryRequest) -> Vec<SourceLines> {
        let mut lines: Vec<SourceLines> = Vec::new();
        let mut places = HashMap::new();
        for record in self.within(request.checkout.as_ref(), request.source.as_ref()) {
            let (additions, deletions) = record.changed_lines();
            if (additions, deletions) == (0, 0) {
                continue;
            }
            let place = *places.entry(&record.source.panel).or_insert(lines.len());
            if place == lines.len() {
                lines.push(SourceLines {
                    source: record.source.panel.clone(),
                    additions: 0,
                    deletions: 0,
                });
            }
            lines[place].additions += additions;
            lines[place].deletions += deletions;
        }
        lines.truncate(MAX_EDIT_LINE_SOURCES);
        lines
    }

    fn page(&self, request: &EditHistoryRequest, epoch: EpochId) -> EditHistoryPage {
        let mut matches = self
            .within(request.checkout.as_ref(), request.source.as_ref())
            .filter(|record| request.before.is_none_or(|before| record.id < before))
            .peekable();
        let (mut records, mut bytes) = (Vec::new(), 0);
        while records.len() < usize::from(request.limit)
            && let Some(record) = matches.peek()
        {
            let summary = record.summary();
            bytes += serde_json::to_vec(&summary).map_or(0, |bytes| bytes.len());
            if bytes > MAX_PAGE_BYTES && !records.is_empty() {
                break;
            }
            records.push(summary);
            matches.next();
        }
        EditHistoryPage {
            cursor: EditHistoryCursor {
                epoch,
                revision: self.revision,
            },
            next: records
                .last()
                .filter(|_| matches.peek().is_some())
                .map(|record| record.id),
            records,
            incomplete: self.incomplete,
            lines: self.lines(request),
        }
    }

    /// The next changes after the request's cursor, as many as fit a reply.
    fn changes_after(
        &self,
        request: &EditChangesRequest,
        epoch: &EpochId,
    ) -> Result<EditChanges, RpcError> {
        let after = match &request.after {
            Some(after) if after.epoch != *epoch || after.revision > self.revision => {
                return Err(error(Code::Conflict, "recorded agent edits changed"));
            }
            Some(after) => after.revision,
            None => 0,
        };
        let mut answer = EditChanges {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision: self.revision,
            },
            records: Vec::new(),
            removed: Vec::new(),
            more: false,
        };
        let mut bytes = 0;
        let changes = (Bound::Excluded(after), Bound::Unbounded);
        for (revision, id) in self.changes.range(changes) {
            let Some(record) = self.records.get(id) else {
                if request.after.is_some() {
                    answer.removed.push(*id);
                }
                continue;
            };
            if !record.within(request.checkout.as_ref(), None) {
                continue;
            }
            let summary = record.summary();
            bytes += serde_json::to_vec(&summary).map_or(0, |bytes| bytes.len());
            if bytes > MAX_PAGE_BYTES && !answer.records.is_empty() {
                answer.cursor.revision = revision - 1;
                answer.more = true;
                break;
            }
            answer.records.push(summary);
        }
        Ok(answer)
    }

    fn read_diff(&self, request: &EditDiffRequest) -> Result<EditDiff, RpcError> {
        let gone = || error(Code::Gone, "recorded file edit is unavailable");
        let file = self
            .records
            .get(&request.record)
            .and_then(|record| {
                let mut files = record.files.iter();
                files.find(|file| file.changed.path == request.path)
            })
            .ok_or_else(gone)?;
        let mut answer = EditDiff {
            file: file.summary(),
            page: request.page,
            pages: 0,
            fragment: None,
            sections: Vec::new(),
        };
        let Some(patch) = file.patch() else {
            return Ok(answer);
        };
        let (mut diff, sections, pages) = patch
            .page(request.page as usize, file.coverage == EditCoverage::Patch)
            .ok_or_else(gone)?;
        let empty = DiffSide::Text {
            text: String::new(),
        };
        if file.changed.kind == ChangeKind::Added && diff.old == empty {
            diff.old = DiffSide::Missing;
        }
        if file.changed.kind == ChangeKind::Deleted && diff.new == empty {
            diff.new = DiffSide::Missing;
        }
        answer.pages = u32::try_from(pages).unwrap_or(u32::MAX);
        answer.fragment = Some(diff);
        answer.sections = sections;
        Ok(answer)
    }

    /// Every recorded file as Git is asked about it.
    fn tracked(&self) -> Vec<Tracked> {
        self.records
            .values()
            .flat_map(|record| {
                record
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| Tracked {
                        key: (record.id, index),
                        path: native(&file.changed.path).to_owned(),
                        old_path: file
                            .changed
                            .previous_path
                            .as_ref()
                            .map(|path| native(path).to_owned()),
                        checkout: file.checkout.clone(),
                        // A known commit is not looked for again.
                        blocks: match file.commit {
                            Some(_) => Arc::default(),
                            None => file.blocks(),
                        },
                        created_at: record.created_at,
                        base: file.base.clone(),
                        commit: file.commit.clone(),
                    })
            })
            .collect()
    }

    /// The records as `evidence` shows them, where it differs. A record
    /// without a file left was taken back completely.
    fn judged(&self, tracked: &[Tracked], evidence: &HashMap<Key, Evidence>) -> Vec<Edit> {
        let mut judged = Vec::new();
        for files in tracked.chunk_by(|one, other| one.key.0 == other.key.0) {
            let Some(record) = self.records.get(&files[0].key.0) else {
                continue;
            };
            let found = |file: &StoredFile| {
                let path = native(&file.changed.path);
                let asked = files.iter().find(|asked| asked.path == path)?;
                evidence.get(&asked.key)
            };
            let differs = record.files.iter().any(|file| match found(file) {
                Some(found) => {
                    found.reverted
                        || found.uncommitted != file.uncommitted
                        || found.commit != file.commit
                }
                None => file.uncommitted,
            });
            if !differs {
                continue;
            }
            let mut record = Edit::clone(record);
            record.files.retain_mut(|file| {
                let evidence = found(file);
                file.uncommitted = evidence.is_some_and(|evidence| evidence.uncommitted);
                if let Some(evidence) = evidence {
                    file.commit.clone_from(&evidence.commit);
                }
                evidence.is_none_or(|evidence| !evidence.reverted)
            });
            judged.push(record);
        }
        judged
    }

    fn apply(&mut self, directory: &Path, judged: Vec<Edit>) -> Result<bool, StoreError> {
        let changed = !judged.is_empty();
        for record in judged {
            let stored = &self.records[&record.id];
            if record.files.is_empty() {
                self.remove(directory, record.id)?;
            } else if record.files.len() != stored.files.len()
                || record
                    .files
                    .iter()
                    .zip(&stored.files)
                    .any(|(new, old)| new.commit != old.commit)
            {
                self.save(directory, record)?;
            } else {
                // Only what is never stored changed.
                self.show(record);
            }
        }
        Ok(changed)
    }
}

impl Edit {
    fn within(&self, checkout: Option<&EditCheckout>, source: Option<&PanelId>) -> bool {
        checkout.is_none_or(|checkout| *checkout == EditCheckout::of(self.worktree.as_ref()))
            && source.is_none_or(|source| self.source.panel == *source)
    }

    /// Lines added and removed, as far as the tools report them.
    fn changed_lines(&self) -> (u64, u64) {
        self.files.iter().fold((0, 0), |(added, removed), file| {
            (
                added + u64::from(file.additions.unwrap_or_default()),
                removed + u64::from(file.deletions.unwrap_or_default()),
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
            created_at: self.created_at,
            pull_request: self.pull_request,
            source_title: self.source_title.clone(),
            files: self.files.iter().map(StoredFile::summary).collect(),
        }
    }

    fn valid(&self) -> bool {
        self.id > 0
            && self.source.valid()
            && valid_id(&self.conversation)
            && self.turn.as_deref().is_none_or(valid_id)
            && valid_id(&self.tool)
            && self.pull_request != Some(0)
            && self.source_title.as_deref().is_none_or(valid_title)
            && !self.files.is_empty()
            && self.files.len() <= MAX_FILES_PER_RECORD
            && self.files.iter().enumerate().all(|(index, file)| {
                file.valid()
                    && self.files[..index]
                        .iter()
                        .all(|other| other.changed.path != file.changed.path)
            })
    }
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
        let change = &file.changed;
        std::iter::once(&change.path).chain(change.previous_path.as_ref())
    });
    let files = files.map(native);
    patch_history::verify_linked_checkout(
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
    let Some(mut report) = capture::capture(event.provider, paths.workspace(), payload) else {
        return Ok(());
    };
    if !capture::confined(paths.workspace(), inner.root_identity, &report.files) {
        return Ok(());
    }
    let mut store = inner.agent_edits.lock().map_err(|_| TrustError::Storage)?;
    store
        .load(paths.directory())
        .map_err(|_| TrustError::Storage)?;
    let turn = event.turn_id.filter(|turn| valid_id(turn));
    // Only an exact retransmission is a duplicate; a later turn may reuse a
    // tool ID for a genuine new edit.
    if let Some(tool) = report.tool
        && store.records.values().rev().any(|record| {
            record.source == *source
                && record.conversation == conversation
                && record.turn.as_deref() == turn
                && record.tool == tool
        })
    {
        return Ok(());
    }
    let blocks: Vec<_> = report.files.iter().map(StoredFile::blocks).collect();
    let asked: Vec<_> = report
        .files
        .iter()
        .zip(&blocks)
        .map(|(file, blocks)| {
            let previous = file.changed.previous_path.as_ref().map(native);
            (native(&file.changed.path), previous, blocks.as_ref())
        })
        .collect();
    let seen = patch_history::capture(paths.workspace(), inner.root_identity, &asked);
    for (file, seen) in report.files.iter_mut().zip(seen) {
        file.uncommitted = seen.base.is_some();
        (file.checkout, file.base) = (seen.checkout, seen.base);
    }
    let pull_request =
        document.and_then(|snapshot| captured_pull_request(inner, snapshot, &report));
    let panel = document.and_then(|snapshot| snapshot.document.panels.get(&source.panel));
    let source_title = panel
        .map(|panel| panel.title.clone())
        .filter(|title| valid_title(title));
    let worktree = panel.and_then(|panel| panel.worktree.clone());
    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_millis()).ok());
    for files in report.files.chunks(MAX_FILES_PER_RECORD) {
        let id = store.last_id.checked_add(1).ok_or(TrustError::Exhausted)?;
        let record = Edit {
            id,
            source: source.clone(),
            provider: event.provider.into(),
            conversation: conversation.into(),
            turn: turn.map(str::to_owned),
            // A provider edit without an operation ID is never deduplicated: a
            // repeated edit may be a genuine second change.
            tool: report
                .tool
                .map_or_else(|| format!("edit-{id}"), str::to_owned),
            created_at,
            files: files.to_vec(),
            pull_request,
            source_title: source_title.clone(),
            worktree: worktree.clone(),
        };
        store
            .save(paths.directory(), record)
            .map_err(|_| TrustError::Storage)?;
    }
    drop(store);
    inner.agent_edit_changes.send_replace(());
    Ok(())
}

impl TrustHandle {
    async fn with_edits<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner, &mut EditStore) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<T, RpcError> {
        self.process_work_with_capacity(true, move |inner, state| {
            let trust = inner.verify(state).map_err(|_| denied())?;
            if !can_read(&trust) {
                return Err(denied());
            }
            inner.verify_process_root(state).map_err(|_| denied())?;
            let mut store = inner
                .agent_edits
                .lock()
                .map_err(|_| error(Code::Internal, "recorded agent edits are unavailable"))?;
            store
                .load(inner._endpoint.paths().directory())
                .map_err(storage)?;
            work(inner, &mut store)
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

    /// Bring the records up to date with Git: their commits, what is still
    /// uncommitted, and without what was taken back. Git is read beside the
    /// trust worker, which stays free for hook reports. Answers whether there
    /// are records at all.
    async fn reconcile_edits(&self) -> Result<bool, RpcError> {
        let tracked = self.with_edits(|_, store| Ok(store.tracked())).await?;
        if tracked.is_empty() {
            return Ok(false);
        }
        let inner = self.inner.clone();
        let (tracked, evidence) = tokio::task::spawn_blocking(move || {
            let evidence = inner.patch_history.reconcile(
                inner._endpoint.paths().workspace(),
                inner.root_identity,
                &tracked,
            );
            (tracked, evidence)
        })
        .await
        .map_err(|_| error(Code::Internal, "recorded agent edits are unavailable"))?;
        self.with_edits(move |inner, store| {
            let judged = store.judged(&tracked, &evidence);
            if store
                .apply(inner._endpoint.paths().directory(), judged)
                .map_err(storage)?
            {
                inner.agent_edit_changes.send_replace(());
            }
            Ok(true)
        })
        .await
    }

    pub(super) async fn read_edit_page(
        &self,
        request: EditHistoryRequest,
    ) -> Result<EditHistoryPage, RpcError> {
        if request.limit == 0 || request.limit > MAX_EDIT_HISTORY_PAGE || request.before == Some(0)
        {
            return Err(error(
                Code::InvalidRequest,
                "invalid agent edit history page",
            ));
        }
        self.with_edits(move |inner, store| {
            Ok(store.page(&request, inner._endpoint.epoch().clone()))
        })
        .await
    }

    pub(crate) async fn agent_edit_history(
        &self,
        request: EditHistoryRequest,
    ) -> Result<EditHistoryPage, RpcError> {
        self.reconcile_edits().await?;
        self.read_edit_page(request).await
    }

    pub(crate) async fn agent_edit_changes(
        &self,
        request: EditChangesRequest,
    ) -> Result<EditChanges, RpcError> {
        if request.refresh {
            self.reconcile_edits().await?;
        }
        self.with_edits(move |inner, store| store.changes_after(&request, inner._endpoint.epoch()))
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
            let started = Instant::now();
            let reconciled = self.reconcile_edits().await;
            let recheck = GIT_RECHECK_INTERVAL.max(started.elapsed() * GIT_RECHECK_SHARE);
            let page = match &reconciled {
                Ok(_) => self.read_edit_page(request.page.clone()).await,
                Err(error) => Err(error.clone()),
            };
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
            let wake_at = if reconciled.is_ok_and(|records| records) {
                deadline.min(Instant::now() + recheck)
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
        self.reconcile_edits().await?;
        self.with_edits(move |_, store| {
            store.review_prompt(
                request.checkout.as_ref(),
                request.source.as_ref(),
                request.among.as_ref(),
            )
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
        self.with_edits(move |_, store| store.read_diff(&request))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::AgentProvider;

    pub(super) fn source(panel: &str) -> SessionId {
        SessionId {
            epoch: EpochId::new("fixture-epoch").unwrap(),
            panel: PanelId::new(panel).unwrap(),
            generation: 1,
        }
    }

    fn epoch() -> EpochId {
        EpochId::new("fixture-epoch").unwrap()
    }

    /// One file with a change from `old` to `new`, and one without its text.
    pub(super) fn edit(id: u64, source: &SessionId, old: &str, new: &str) -> Edit {
        let changed = |name: &str| ChangedFile {
            path: FilePath::Utf8(format!("{name}-{id}.rs")),
            previous_path: None,
            kind: ChangeKind::Modified,
        };
        let patch = Some(Patch::fragment(old, new));
        Edit {
            id,
            source: source.clone(),
            provider: AgentProvider::ClaudeCode.into(),
            conversation: "conversation".into(),
            turn: None,
            tool: format!("tool-{id}"),
            created_at: Some(1_700_000_000_000),
            files: vec![
                StoredFile::new(changed("file"), EditCoverage::Fragment, patch, None),
                StoredFile::new(changed("other"), EditCoverage::Fragment, None, None),
            ],
            pull_request: None,
            source_title: None,
            worktree: None,
        }
    }

    pub(super) fn store(records: impl IntoIterator<Item = Edit>) -> EditStore {
        let mut store = EditStore::default();
        for record in records {
            store.last_id = store.last_id.max(record.id);
            store.show(record);
        }
        store
    }

    fn all() -> EditHistoryRequest {
        EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        }
    }

    /// A reader that keeps what it got ends with the same records.
    #[test]
    fn a_reader_follows_the_whole_history_through_its_changes() {
        let run = cate_test_support::TestRun::new().unwrap();
        let directory = private_directory(&run);
        let long = "a line of a rather long recorded change\n".repeat(20);
        let mut history = EditStore::default();
        history.load(&directory).unwrap();
        for id in 1..=3_000 {
            let mut record = edit(id, &source("one"), "old\n", "new\n");
            // The title makes a reply full before all records are in it.
            record.source_title = Some(long[..MAX_TITLE_BYTES].replace('\n', " "));
            history.last_id = id;
            history.show(record);
        }
        let mut known = std::collections::BTreeMap::new();
        let mut after = None;
        let mut follow = |history: &EditStore| {
            let mut replies = 0;
            loop {
                let request = EditChangesRequest {
                    checkout: None,
                    after: after.clone(),
                    refresh: false,
                };
                let changes = history.changes_after(&request, &epoch()).unwrap();
                replies += 1;
                assert!(serde_json::to_vec(&changes).unwrap().len() < 2 * MAX_PAGE_BYTES);
                for record in changes.records {
                    known.insert(record.id, record);
                }
                for id in &changes.removed {
                    known.remove(id);
                }
                after = Some(changes.cursor);
                if !changes.more {
                    break;
                }
            }
            let expected = history.records.values().map(|record| record.summary());
            assert!(known.values().cloned().eq(expected));
            replies
        };
        assert!(follow(&history) > 2);
        // Then only what changed: a new state, a record gone and a new one.
        let mut record = Edit::clone(&history.records[&7]);
        record.files[0].uncommitted = true;
        history.show(record);
        history.remove(&directory, 8).unwrap();
        history
            .save(&directory, edit(3_001, &source("two"), "", "x\n"))
            .unwrap();
        assert_eq!(follow(&history), 1);
        let current = EditHistoryCursor {
            epoch: epoch(),
            revision: history.revision,
        };
        let request = |after| EditChangesRequest {
            checkout: Some(EditCheckout::Primary),
            after: Some(after),
            refresh: false,
        };
        let quiet = history.changes_after(&request(current.clone()), &epoch());
        let quiet = quiet.unwrap();
        assert_eq!(
            (quiet.records, quiet.removed, quiet.more),
            (vec![], vec![], false)
        );
        let ahead = EditHistoryCursor {
            revision: current.revision + 1,
            ..current
        };
        assert!(history.changes_after(&request(ahead), &epoch()).is_err());
    }

    fn private_directory(run: &cate_test_support::TestRun) -> PathBuf {
        run.root().canonicalize().unwrap()
    }

    fn write_private(path: &Path, value: &serde_json::Value) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn changed_lines_sum_each_terminal_over_the_whole_history() {
        let (first, second) = (source("agent-one"), source("agent-two"));
        // The same terminal after a restart of the runtime.
        let mut later = first.clone();
        later.generation = 2;
        let history = store([
            edit(1, &first, "a\nb\n", "c\nd\ne\n"),
            edit(2, &second, "a\nb\n", "a\n"),
            edit(3, &later, "", "x\ny\n"),
        ]);
        let request = EditHistoryRequest { limit: 1, ..all() };
        let page = history.page(&request, epoch());
        // The page holds one record, the totals every record.
        assert_eq!((page.records.len(), page.next), (1, Some(3)));
        let lines = |source: &SessionId, additions, deletions| SourceLines {
            source: source.panel.clone(),
            additions,
            deletions,
        };
        assert_eq!(page.lines, [lines(&first, 5, 2), lines(&second, 0, 1)]);
        assert!(page.valid_lines(&request));
        let filtered = EditHistoryRequest {
            source: Some(second.panel.clone()),
            ..request
        };
        assert_eq!(history.lines(&filtered), [lines(&second, 0, 1)]);
        // A file whose text was not reported has no numbers.
        let [shown, unknown] = page.records[0].files.as_slice() else {
            panic!("both files");
        };
        assert_eq!((shown.additions, shown.deletions), (Some(2), Some(0)));
        assert_eq!((unknown.additions, unknown.deletions), (None, None));
    }

    #[test]
    fn a_long_history_and_a_large_edit_are_kept_over_a_restart() {
        let run = cate_test_support::TestRun::new().unwrap();
        let directory = private_directory(&run);
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        let agent = source("agent-one");
        let large = format!("{}\n", "x".repeat(99)).repeat(3000);
        for id in 1..=200 {
            let new = if id == 1 { large.as_str() } else { "b\n" };
            store.save(&directory, edit(id, &agent, "", new)).unwrap();
        }
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        let mut seen = Vec::new();
        let mut request = all();
        loop {
            let page = store.page(&request, epoch());
            assert!(!page.incomplete);
            seen.extend(page.records.iter().map(|record| record.id));
            request.before = page.next;
            if page.next.is_none() {
                break;
            }
        }
        assert_eq!(seen, (1..=200).rev().collect::<Vec<_>>());
        let read = |page| {
            store.read_diff(&EditDiffRequest {
                record: 1,
                path: FilePath::Utf8("file-1.rs".into()),
                page,
            })
        };
        let first = read(0).unwrap();
        assert_eq!(first.file.additions, Some(3000));
        let mut lines = 0;
        for page in 0..first.pages {
            let Some(DiffSide::Text { text }) = read(page).unwrap().fragment.map(|diff| diff.new)
            else {
                panic!("a readable page");
            };
            lines += text.lines().count();
        }
        assert_eq!(lines, 3000);
        assert_eq!(read(first.pages).unwrap_err().code, Code::Gone);
    }

    #[test]
    fn an_unreadable_record_is_reported_and_never_overwritten() {
        let run = cate_test_support::TestRun::new().unwrap();
        let directory = private_directory(&run);
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        for id in 1..=2 {
            let record = edit(id, &source("agent-one"), "a", "b");
            store.save(&directory, record).unwrap();
        }
        let broken = directory.join("agent-edits/2.json");
        std::fs::write(&broken, "not a record").unwrap();
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        let page = store.page(&all(), epoch());
        assert!(page.incomplete);
        assert_eq!(page.records.len(), 1);
        assert_eq!(store.last_id, 2);
        assert_eq!(std::fs::read(&broken).unwrap(), b"not a record");
    }

    /// The single file as earlier versions wrote it, one of its agents no
    /// longer supported.
    #[test]
    fn the_former_history_file_becomes_one_file_per_record() {
        let run = cate_test_support::TestRun::new().unwrap();
        let directory = private_directory(&run);
        let session = |panel: &str| serde_json::to_value(source(panel)).unwrap();
        let file = |name: &str| {
            serde_json::json!({
                "file": {
                    "changed": {"path": serde_json::to_value(FilePath::Utf8(name.into())).unwrap(),
                        "previousPath": null, "kind": "modified"},
                    "coverage": "fragment",
                },
                "fragment": {
                    "old": {"kind": "text", "text": "a\n"},
                    "new": {"kind": "text", "text": "b\nc\n"},
                    "hunks": [{"oldStart": 0, "oldEnd": 1, "newStart": 0, "newEnd": 2}],
                },
            })
        };
        let head = "a".repeat(40);
        let identity = serde_json::json!([[1, 2], {"secs_since_epoch": 1, "nanos_since_epoch": 0}]);
        let former = serde_json::json!({
            "format": 1, "last_id": 7, "revision": 9,
            "records": [
                {"id": 5, "source": session("one"), "provider": "grok", "conversation": "chat",
                    "turn": null, "tool": "tool-5", "files": [file("five.rs")]},
                {"id": 6, "source": session("two"), "provider": "codex", "conversation": "chat",
                    "turn": "turn", "tool": "tool-6", "files": [file("six.rs")],
                    "pull_request": 42, "source_title": "Fix races", "worktree": "feature",
                    "attribution": {"matched": "b".repeat(40)}},
                {"id": 7, "source": session("two"), "provider": "codex", "conversation": "chat",
                    "turn": null, "tool": "tool-7", "files": [file("tree/seven.rs")],
                    "attribution": {"candidate": {"checkout": identity, "administration": identity,
                        "branch": "refs/heads/main", "head": head,
                        "linked": {"relative": "tree", "common": identity, "workspace": identity}}}},
            ],
        });
        let path = directory.join(legacy::FILE);
        write_private(&path, &former);
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        assert!(!path.exists());
        // As after a start that was interrupted before the old file went.
        write_private(&path, &former);
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        let page = store.page(&all(), epoch());
        assert!(!page.incomplete && !path.exists());
        let [seven, six, five] = page.records.as_slice() else {
            panic!("every record stays: {page:?}");
        };
        assert_eq!(
            (five.provider.as_str(), five.provider.supported()),
            ("grok", None)
        );
        assert_eq!((seven.id, six.id, five.id), (7, 6, 5));
        for record in [seven, six, five] {
            // The time is not known, and so is not invented.
            assert_eq!(record.created_at, None);
            let [file] = record.files.as_slice() else {
                panic!("one file");
            };
            assert_eq!((file.additions, file.deletions), (Some(2), Some(1)));
        }
        assert_eq!(six.pull_request, Some(42));
        assert_eq!(six.source_title.as_deref(), Some("Fix races"));
        assert_eq!(six.files[0].commit.as_ref().unwrap().id, "b".repeat(40));
        assert_eq!(
            store.records[&6].worktree,
            Some(WorktreeId::new("feature").unwrap())
        );
        let candidate = &store.records[&7].files[0];
        assert_eq!(candidate.base.as_deref(), Some(head.as_str()));
        assert_eq!(candidate.checkout.as_deref(), Some(Path::new("tree")));
        // The next record goes on after the last one.
        assert_eq!(store.last_id, 7);

        // A file that cannot be read stays where it is.
        write_private(&path, &serde_json::json!({}));
        let mut store = EditStore::default();
        store.load(&directory).unwrap();
        assert!(store.incomplete && path.exists());
        assert_eq!(store.records.len(), 3);
    }

    #[test]
    fn a_checkout_admits_only_the_edits_made_in_it() {
        let (first, second) = (source("agent-one"), source("agent-two"));
        let feature = WorktreeId::new("feature").unwrap();
        let mut linked = edit(2, &second, "a", "b");
        linked.worktree = Some(feature.clone());
        // The first agent moved to the worktree for its second edit.
        let mut moved = edit(3, &first, "a", "b");
        moved.worktree = Some(feature.clone());
        let history = store([edit(1, &first, "a", "b"), linked, moved]);
        let seen = |checkout: Option<EditCheckout>, source: Option<&SessionId>| {
            let request = EditHistoryRequest {
                checkout,
                source: source.map(|source| source.panel.clone()),
                ..all()
            };
            let page = history.page(&request, epoch());
            let ids: Vec<_> = page.records.iter().map(|record| record.id).collect();
            (ids, page.lines.len())
        };
        let linked = EditCheckout::of(Some(&feature));
        assert_eq!(seen(None, None), (vec![3, 2, 1], 2));
        assert_eq!(seen(Some(EditCheckout::of(None)), None), (vec![1], 1));
        assert_eq!(seen(Some(linked.clone()), None), (vec![3, 2], 2));
        assert_eq!(seen(Some(linked.clone()), Some(&first)), (vec![3], 1));
        let prompt = history
            .review_prompt(Some(&linked), Some(&first.panel), None)
            .unwrap();
        assert!(prompt.contains("Record 3 ") && !prompt.contains("Record 1 "));
    }

    #[test]
    fn git_evidence_updates_each_file_and_drops_what_was_taken_back() {
        let run = cate_test_support::TestRun::new().unwrap();
        let directory = private_directory(&run);
        let mut history = EditStore::default();
        history.load(&directory).unwrap();
        for id in 1..=2 {
            let record = edit(id, &source("agent-one"), "a", "b");
            history.save(&directory, record).unwrap();
        }
        let tracked = history.tracked();
        let commit = EditCommit {
            id: "c".repeat(40),
            message: Some("Feature".into()),
            date: Some(1_700_000_100_000),
        };
        let reverted = Evidence {
            reverted: true,
            ..Evidence::default()
        };
        let evidence = HashMap::from([
            ((1, 0), reverted.clone()),
            (
                (1, 1),
                Evidence {
                    commit: Some(commit.clone()),
                    ..Evidence::default()
                },
            ),
            ((2, 0), reverted.clone()),
            ((2, 1), reverted),
        ]);
        let judged = history.judged(&tracked, &evidence);
        let before = history.revision;
        assert!(history.apply(&directory, judged).unwrap());
        // One change for each of the two records.
        assert_eq!(history.revision, before + 2);
        let mut history = EditStore::default();
        history.load(&directory).unwrap();
        let page = history.page(&all(), epoch());
        let [record] = page.records.as_slice() else {
            panic!("only the record with a file left: {page:?}");
        };
        let [file] = record.files.as_slice() else {
            panic!("only the file that was not taken back");
        };
        assert_eq!(file.commit, Some(commit));
        assert_eq!(file.changed.path, FilePath::Utf8("other-1.rs".into()));
    }
}
