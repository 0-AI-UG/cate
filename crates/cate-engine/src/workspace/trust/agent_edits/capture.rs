//! Records what agents change: their hooks open and close spans, and what a
//! snapshot of the checkout finds goes to the spans it fell into.

use super::{
    Edit, MAX_FILES_PER_RECORD, StoredFile, native,
    spans::{Owner, Span, Spans, Taking, Time},
    valid_id, valid_path, valid_title,
};
use crate::{
    DocumentHandle, TerminalSessions,
    repository::{self, patch::Patch, patch_history, snapshot},
    workspace::trust::{Inner, TrustHandle},
};
use cate_foundation::sha256_hex;
use cate_model::{AgentActivity, AgentHookEvent, AgentHookKind, AgentProvider, WorktreeStatus};
use cate_protocol::{
    DocumentSnapshot, RpcError, RpcErrorCode as Code, agent_rpc::EditCoverage, file_rpc::FilePath,
    repository_rpc::ChangedFile, terminal_rpc::SessionId,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, watch},
    task::JoinSet,
};

/// The private copies that snapshots compare with, one folder per checkout.
const DIRECTORY: &str = "agent-snapshots";
/// A stored record holds at most 8 MiB.
const MAX_RECORD_PATCHES: usize = 7 * 1024 * 1024;
/// A reader waits this long for what agents changed just before it asked. A
/// very large checkout can take longer; its edits then come as a change.
const READER_PATIENCE: Duration = Duration::from_secs(10);

/// CLIs give up on a hook after five seconds or more.
const HOOK_PATIENCE: Duration = Duration::from_secs(3);

pub(in crate::workspace::trust) struct Captures {
    spans: Mutex<Spans>,
    asked: Notify,
    met: watch::Sender<()>,
    /// Snapshots are taken only while [`TrustHandle::drive_edit_captures`]
    /// runs.
    driven: AtomicBool,
}

impl Default for Captures {
    fn default() -> Self {
        Self {
            spans: Mutex::default(),
            asked: Notify::new(),
            met: watch::channel(()).0,
            driven: AtomicBool::new(false),
        }
    }
}

/// The agent whose hook reports something.
pub(in crate::workspace::trust) struct Reporter<'a> {
    pub source: &'a SessionId,
    /// The checkout it was started in.
    pub root: &'a Path,
    pub provider: AgentProvider,
    pub activity: &'a AgentActivity,
}

/// Whether `payload` can open a span, which then keeps the panel's title.
pub(in crate::workspace::trust) fn opens_span(payload: &Value) -> bool {
    AgentProvider::ALL.into_iter().any(|provider| {
        if provider.announces_tool_calls() {
            cate_model::agent_tool_call(provider, payload).is_some_and(|call| call.started)
        } else {
            cate_model::normalize_agent_hook(provider, payload)
                .is_some_and(|event| event.kind == AgentHookKind::TurnStart)
        }
    })
}

impl Captures {
    fn spans(&self) -> MutexGuard<'_, Spans> {
        self.spans.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// What was in the checkout before the agent, so that its first edit is
    /// told from it.
    pub(in crate::workspace::trust) fn agent_started(&self, root: &Path) {
        self.spans().ask(root);
        self.asked.notify_one();
    }

    /// Wait until it is known what was in the checkout before `root`'s first
    /// agent. A tool that starts earlier waits with its hook, or its edits
    /// would look as if they had been there.
    pub(in crate::workspace::trust) async fn watched(&self, root: &Path) {
        let mut met = self.met.subscribe();
        let _ = tokio::time::timeout(HOOK_PATIENCE, async {
            while self.driven.load(Ordering::Acquire) && self.spans().is_new(root) {
                if met.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
    }

    /// Take an admitted hook of an agent whose conversation is the active one.
    pub(in crate::workspace::trust) fn observe(
        &self,
        agent: &Reporter<'_>,
        event: Option<&AgentHookEvent<'_>>,
        payload: &Value,
        document: Option<&DocumentSnapshot>,
    ) {
        let session = (event.and_then(|event| event.session_id)).or(agent.activity.session_id());
        let Some(conversation) = session.filter(|id| valid_id(id)) else {
            return;
        };
        let call = cate_model::agent_tool_call(agent.provider, payload);
        let turn = (event.and_then(|event| event.turn_id))
            .or_else(|| payload["turn_id"].as_str())
            .filter(|turn| valid_id(turn))
            // Hooks without a turn ID name the turn by its number.
            .map_or_else(
                || format!("turn-{}", agent.activity.turn_ordinal()),
                str::to_owned,
            );
        let open = |spans: &mut Spans, call: Option<(String, String)>, started: Option<i64>| {
            let (call, tool) = call.unzip();
            let panel =
                document.and_then(|snapshot| snapshot.document.panels.get(&agent.source.panel));
            let span = Span {
                root: agent.root.to_owned(),
                source: agent.source.clone(),
                provider: agent.provider,
                conversation: conversation.to_owned(),
                turn: Some(turn.clone()),
                call,
                tool,
                title: panel
                    .map(|panel| panel.title.clone())
                    .filter(|title| valid_title(title)),
                worktree: panel.and_then(|panel| panel.worktree.clone()),
            };
            spans.open(span, started.map(|ms| ms.saturating_mul(1_000_000)));
        };
        let own = |span: &Span| span.source == *agent.source && span.conversation == conversation;
        let mut spans = self.spans();
        let mut asked = false;
        let kind = event.map(|event| event.kind);
        if kind == Some(AgentHookKind::TurnStart) && !agent.provider.announces_tool_calls() {
            open(&mut spans, None, None);
        }
        if let Some(call) = call {
            let name = call.call_id.filter(|id| valid_id(id));
            let name = name.map_or_else(|| call.tool.clone(), str::to_owned);
            if call.started {
                open(&mut spans, Some((name, call.tool)), call.started_ms);
            } else {
                spans.close(|span| own(span) && span.call.as_ref() == Some(&name));
                // Also what a turn did so far is recorded call by call.
                spans.ask(agent.root);
                asked = true;
            }
        }
        if matches!(
            kind,
            Some(AgentHookKind::TurnEnd | AgentHookKind::SessionEnd)
        ) {
            asked |= spans.close(own);
        }
        drop(spans);
        if asked {
            self.asked.notify_one();
        }
    }

    /// End what agents had open that write nothing more, because `ended` says
    /// so: not every CLI's hooks tell.
    pub(in crate::workspace::trust) fn end(&self, ended: impl Fn(&SessionId) -> bool) {
        let mut spans = self.spans();
        if spans.any_open() && spans.close(|span| ended(&span.source)) {
            drop(spans);
            self.asked.notify_one();
        }
    }

    /// Wait for the snapshots that were asked for until now, but not for those
    /// of agents that go on.
    pub(super) async fn settled(&self) {
        let wanted = self.spans().unmet();
        let mut met = self.met.subscribe();
        let _ = tokio::time::timeout(READER_PATIENCE, async {
            while self.driven.load(Ordering::Acquire) && !self.spans().all_met(&wanted) {
                if met.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
    }
}

/// Ends a snapshot for those who wait, however it went.
struct Met(TrustHandle, Taking);

impl Drop for Met {
    fn drop(&mut self) {
        let captures = &self.0.inner.edit_captures;
        captures.spans().met(&self.1);
        captures.met.send_replace(());
        captures.asked.notify_one();
    }
}

struct Driven<'a>(&'a Captures);

impl Drop for Driven<'_> {
    fn drop(&mut self) {
        self.0.driven.store(false, Ordering::Release);
        self.0.met.send_replace(());
    }
}

impl TrustHandle {
    /// Takes the snapshots that agents' hooks ask for, one at a time per
    /// checkout, and records what they find.
    pub(crate) async fn drive_edit_captures(
        &self,
        sessions: Option<TerminalSessions>,
        document: DocumentHandle,
    ) {
        let folder = self.storage().join(DIRECTORY);
        let _ = tokio::task::spawn_blocking(move || snapshot::remove_abandoned(&folder)).await;
        let captures = &self.inner.edit_captures;
        captures.driven.store(true, Ordering::Release);
        let _driven = Driven(captures);
        let mut running = JoinSet::new();
        loop {
            for taking in captures.spans().take() {
                let met = Met(self.clone(), taking);
                let (sessions, document) = (sessions.clone(), document.clone());
                running.spawn(async move {
                    let Met(trust, taking) = &met;
                    let taken = trust
                        .capture_edits(&taking.root, sessions.as_ref(), &document)
                        .await;
                    match taken {
                        Ok(()) => {}
                        // The workspace is not trusted any more or closes.
                        Err(cause) if matches!(cause.code, Code::Unauthorized | Code::Gone) => {}
                        // The next snapshot has what this one missed.
                        Err(cause) => eprintln!(
                            "cate: could not record agent edits in {}: {}",
                            taking.root.display(),
                            cause.message
                        ),
                    }
                });
            }
            tokio::select! {
                () = captures.asked.notified() => {}
                Some(_) = running.join_next() => {}
            }
        }
    }

    async fn capture_edits(
        &self,
        root: &Path,
        sessions: Option<&TerminalSessions>,
        document: &DocumentHandle,
    ) -> Result<(), RpcError> {
        // The user's own Git knows their ignore rules. Without one there is
        // still the system's.
        let git = repository::user_git(self, sessions).await.ok().flatten();
        let snapshot = document.snapshot().await.ok();
        let (inner, root) = (self.inner.clone(), root.to_owned());
        let limits = self.git_limits();
        let records = self
            .read_repository_records(move |_, storage| {
                let system;
                let git = match &git {
                    Some(git) => git.as_ref(),
                    None => {
                        system = snapshot::system_git(storage, limits);
                        &system
                    }
                };
                found_edits(&inner, git, &root, storage, snapshot.as_deref())
            })
            .await?;
        if records.is_empty() {
            return Ok(());
        }
        self.with_edits(move |inner, store| {
            for mut record in records {
                record.id = store
                    .last_id
                    .checked_add(1)
                    .ok_or_else(|| super::error(Code::ResourceExhausted, "too many edits"))?;
                if record.tool.is_empty() {
                    record.tool = format!("edit-{}", record.id);
                }
                store
                    .save(inner._endpoint.paths().directory(), record)
                    .map_err(super::storage)?;
            }
            inner.agent_edit_changes.send_replace(());
            Ok(())
        })
        .await
    }
}

/// Snapshot the checkout at `root` and make records, still without an ID, of
/// what agents changed there.
fn found_edits(
    inner: &Inner,
    git: &repository::UserGit,
    root: &Path,
    storage: &Path,
    document: Option<&DocumentSnapshot>,
) -> Result<Vec<Edit>, RpcError> {
    let workspace = inner._endpoint.paths().workspace();
    let Ok(prefix) = root.strip_prefix(workspace) else {
        return Ok(Vec::new());
    };
    let folder = storage
        .join(DIRECTORY)
        .join(sha256_hex(root.as_os_str().as_bytes()));
    let started = inner.edit_captures.spans().now();
    let changes = snapshot::snapshot(git, root, &folder)?;
    let stamps: Vec<_> = changes
        .iter()
        .map(|change| changed_at(&root.join(&change.path)))
        .collect();
    let owners = inner.edit_captures.spans().owners(root, started, &stamps);
    let mut found = BTreeMap::<Time, (Owner, Vec<StoredFile>)>::new();
    for (change, owners) in changes.into_iter().zip(owners) {
        if owners.is_empty() {
            continue;
        }
        let Some(path) = prefix.join(&change.path).to_str().map(str::to_owned) else {
            continue;
        };
        let changed = ChangedFile {
            path: FilePath::Utf8(path),
            previous_path: None,
            kind: change.kind,
        };
        if !valid_path(&changed.path) {
            continue;
        }
        let patch = change.patch.as_deref().and_then(Patch::parse);
        let patch = patch.filter(Patch::changes_lines);
        let file = StoredFile::new(changed, EditCoverage::Patch, patch);
        for owner in owners {
            let file = StoredFile {
                ambiguous: owner.ambiguous,
                ..file.clone()
            };
            let (first, files) = found
                .entry(owner.started)
                .or_insert_with(|| (owner.clone(), Vec::new()));
            first.changed_at = first.changed_at.min(owner.changed_at);
            files.push(file);
        }
    }
    let mut records = Vec::new();
    for (owner, mut files) in found.into_values() {
        see_in_git(inner, workspace, &mut files);
        let pull_request =
            document.and_then(|snapshot| pull_request(inner, snapshot, root, &files));
        records.extend(chunks(files).into_iter().map(|files| Edit {
            id: 0,
            source: owner.span.source.clone(),
            provider: owner.span.provider.into(),
            conversation: owner.span.conversation.clone(),
            turn: owner.span.turn.clone(),
            tool: owner.span.call.clone().unwrap_or_default(),
            tool_name: owner.span.tool.clone(),
            created_at: Some(owner.changed_at / 1_000_000),
            files,
            pull_request,
            source_title: owner.span.title.clone(),
            worktree: owner.span.worktree.clone(),
        }));
    }
    Ok(records)
}

fn changed_at(path: &Path) -> Option<Time> {
    let metadata = fs::symlink_metadata(path).ok()?;
    metadata
        .ctime()
        .checked_mul(1_000_000_000)?
        .checked_add(metadata.ctime_nsec())
}

/// Notes the commit whose working copy has the change now.
fn see_in_git(inner: &Inner, workspace: &Path, files: &mut [StoredFile]) {
    let blocks: Vec<_> = files.iter().map(StoredFile::blocks).collect();
    let asked: Vec<_> = files
        .iter()
        .zip(&blocks)
        .map(|(file, blocks)| (native(&file.changed.path), None, blocks.as_ref()))
        .collect();
    let seen = patch_history::capture(workspace, inner.root_identity, &asked);
    for (file, seen) in files.iter_mut().zip(seen) {
        file.uncommitted = seen.base.is_some();
        (file.checkout, file.base) = (seen.checkout, seen.base);
    }
}

/// Files in groups that each fit into one record.
fn chunks(files: Vec<StoredFile>) -> Vec<Vec<StoredFile>> {
    let mut chunks: Vec<Vec<StoredFile>> = Vec::new();
    let mut bytes = 0;
    for mut file in files {
        let mut size = file.patch.as_ref().map_or(0, |patch| {
            serde_json::to_vec(patch).map_or(usize::MAX, |json| json.len())
        });
        if size > MAX_RECORD_PATCHES {
            // Its lines are counted, but there is no room for them.
            (file.patch, file.coverage, size) = (None, EditCoverage::Unavailable, 0);
        }
        match chunks.last_mut() {
            Some(chunk)
                if chunk.len() < MAX_FILES_PER_RECORD && bytes + size <= MAX_RECORD_PATCHES =>
            {
                chunk.push(file);
                bytes += size;
            }
            _ => {
                chunks.push(vec![file]);
                bytes = size;
            }
        }
    }
    chunks
}

fn pull_request(
    inner: &Inner,
    snapshot: &DocumentSnapshot,
    root: &Path,
    files: &[StoredFile],
) -> Option<u32> {
    if &snapshot.epoch != inner._endpoint.epoch() || snapshot.persistence_problem.is_some() {
        return None;
    }
    let mut matches = snapshot
        .document
        .worktrees
        .values()
        .filter(|tree| Path::new(&tree.path) == root);
    let tree = matches.next()?;
    if tree.status != WorktreeStatus::Ready || matches.next().is_some() {
        return None;
    }
    let pull_request = tree.pr_number?;
    patch_history::verify_linked_checkout(
        inner._endpoint.paths().workspace(),
        inner.root_identity,
        root,
        files.iter().map(|file| native(&file.changed.path)),
    )?;
    Some(pull_request)
}
