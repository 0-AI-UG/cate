//! The review panels the app shows (Electron's `panels/review` and
//! `mobile/core/review`): what the agents recorded, a file's diff by pages,
//! and another agent asked to review it.

use super::{
    ask::{CLOSED, Workspace},
    computers::Update,
    links::NewPanel,
    panel_ops,
};
use cate_client::{ReviewDiffRows, ReviewHistory, review_hunks, reviews};
use cate_model::{AgentProvider, PanelId, PanelKind, WorktreeId};
use cate_protocol::{
    agent_rpc::{
        self, EditChangesRequest, EditCheckout, EditCommit, EditDiff, EditDiffRequest,
        ReviewPromptRequest,
    },
    file_rpc::FilePath,
    terminal_rpc,
    terminal_screen::Size,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::sync::mpsc;

/// How often a shown review looks for new edits.
const POLL: Duration = Duration::from_secs(3);

pub(super) enum Msg {
    Link(Workspace),
    /// Looks at Git again and reads everything anew.
    Refresh,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) history: ReviewHistory,
    pub(super) loaded: bool,
    pub(super) error: Option<String>,
    pub(super) agent_busy: bool,
}

pub(super) type Shared = Arc<Mutex<State>>;

pub(super) fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One review on screen. Dropping it ends its reading.
pub(super) struct Review {
    pub(super) state: Shared,
    pub(super) send: mpsc::UnboundedSender<Msg>,
}

pub(super) fn follow(
    checkout: Option<WorktreeId>,
    link: Option<Workspace>,
    updates: mpsc::UnboundedSender<Update>,
) -> Review {
    let state = Shared::default();
    let (send, receive) = mpsc::unbounded_channel();
    tokio::spawn(read(checkout, link, state.clone(), receive, updates));
    Review { state, send }
}

async fn read(
    checkout: Option<WorktreeId>,
    mut link: Option<Workspace>,
    state: Shared,
    mut commands: mpsc::UnboundedReceiver<Msg>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let mut refresh = false;
    loop {
        if let Some(workspace) = &link {
            let request = EditChangesRequest {
                checkout: Some(EditCheckout::of(checkout.as_ref())),
                after: lock(&state).history.cursor().cloned(),
                refresh: std::mem::take(&mut refresh),
            };
            match workspace.call::<agent_rpc::ReadEditChanges>(&request).await {
                Ok(changes) => {
                    let more = changes.more;
                    let mut state = lock(&state);
                    let changed = state.history.apply(changes);
                    let news = changed || !state.loaded || state.error.is_some();
                    state.error = None;
                    if more {
                        continue;
                    }
                    state.loaded = true;
                    drop(state);
                    if news {
                        let _ = updates.send(Update::Edited);
                    }
                }
                Err(message) if message == CLOSED => link = None,
                Err(message) => {
                    let mut state = lock(&state);
                    if state.error.as_ref() != Some(&message) {
                        state.error = Some(message);
                        drop(state);
                        let _ = updates.send(Update::Edited);
                    }
                }
            }
        }
        tokio::select! {
            command = commands.recv() => match command {
                Some(Msg::Link(now)) => {
                    link = Some(now);
                    // Another runtime numbers its records anew.
                    lock(&state).history.clear();
                }
                Some(Msg::Refresh) => {
                    refresh = true;
                    let mut state = lock(&state);
                    state.history.clear();
                    state.loaded = false;
                    drop(state);
                    let _ = updates.send(Update::Edited);
                }
                None => return,
            },
            () = tokio::time::sleep(POLL), if link.is_some() => {}
        }
    }
}

fn utf8(path: &FilePath) -> Option<&str> {
    match path {
        FilePath::Utf8(path) => Some(path),
        _ => None,
    }
}

fn commit(commit: &EditCommit) -> Value {
    json!({ "hash": commit.id, "message": commit.message.clone().unwrap_or_default() })
}

/// The files the review lists, newest first.
pub(super) fn files(
    state: &State,
    source: Option<&PanelId>,
    among: Option<&BTreeSet<PanelId>>,
) -> Value {
    let records = state.history.records();
    let shown = records.filter(|record| reviews(record, source, among));
    let files = shown.flat_map(|record| {
        record.files.iter().filter_map(move |file| {
            Some(json!({
                "recordId": record.id.to_string(),
                "path": utf8(&file.changed.path)?,
                "oldPath": file.changed.previous_path.as_ref().and_then(utf8),
                "additions": file.additions.unwrap_or(0),
                "deletions": file.deletions.unwrap_or(0),
                "commit": file.commit.as_ref().map(commit),
                "uncommitted": file.uncommitted,
            }))
        })
    });
    Value::Array(files.collect())
}

fn diff_json(diff: &EditDiff) -> Value {
    let rows = diff.fragment.as_ref().and_then(|fragment| {
        let rows = ReviewDiffRows::new(fragment).ok()?;
        Some(rows.page(0).rows)
    });
    let hunks = review_hunks(rows.unwrap_or_default(), &diff.sections);
    let line = |kind: &str, text: &str, old: Option<usize>, new: Option<usize>| {
        let text = text.trim_end_matches(['\n', '\r']);
        let number = |number: Option<usize>| number.filter(|number| *number > 0);
        json!({ "kind": kind, "text": text, "oldLine": number(old), "newLine": number(new) })
    };
    let hunks = hunks.into_iter().map(|(header, rows)| {
        let mut lines = Vec::new();
        let (mut removed, mut added) = (Vec::new(), Vec::new());
        for row in rows {
            match (row.old, row.new) {
                (Some(old), Some(new)) if old.text == new.text => {
                    lines.append(&mut removed);
                    lines.append(&mut added);
                    let (old_at, new_at) = (Some(old.number), Some(new.number));
                    lines.push(line("context", new.text, old_at, new_at));
                }
                (old, new) => {
                    removed.extend(old.map(|old| line("del", old.text, Some(old.number), None)));
                    added.extend(new.map(|new| line("add", new.text, None, Some(new.number))));
                }
            }
        }
        lines.append(&mut removed);
        lines.append(&mut added);
        json!({ "header": header.unwrap_or_default(), "lines": lines })
    });
    json!({
        "hunks": hunks.collect::<Vec<_>>(),
        "page": diff.page,
        "pageCount": diff.pages,
        "coverage": diff.file.coverage,
    })
}

pub(super) async fn diff(
    workspace: &Workspace,
    record: String,
    path: String,
    page: u32,
) -> Result<Value, String> {
    let request = EditDiffRequest {
        record: record.parse().map_err(|_| "The edit is gone.")?,
        path: FilePath::Utf8(path),
        page,
    };
    let diff = workspace.call::<agent_rpc::ReadEditDiff>(&request).await?;
    Ok(diff_json(&diff))
}

/// The agents the computer has, for "Review with".
pub(super) async fn agents(workspace: &Workspace) -> Result<Value, String> {
    let found = workspace.call::<terminal_rpc::AgentProviders>(&()).await?;
    let choices = found.into_iter().map(|provider| {
        let definition = provider.definition();
        json!({ "agentId": provider.as_str(), "name": definition.display_name, "ready": true })
    });
    Ok(Value::Array(choices.collect()))
}

/// Starts `provider` in a new terminal beside the review, with the edits it
/// shows.
pub(super) async fn review_with(
    open: panel_ops::Open,
    review: PanelId,
    provider: AgentProvider,
    scope: ReviewPromptRequest,
) -> Result<(), String> {
    let prompt = open
        .workspace
        .call::<agent_rpc::ReviewPrompt>(&scope)
        .await?;
    let new = NewPanel {
        kind: PanelKind::Terminal,
        fields: Default::default(),
        title: Some("Review changes".into()),
        worktree: open
            .document
            .panels
            .get(&review)
            .and_then(|panel| panel.worktree.clone()),
        from: Some(review),
        at: None,
    };
    let panel = open
        .create_linked(new, None)
        .await
        .ok_or("The terminal could not be opened.")?;
    let mut session = None;
    for _ in 0..50 {
        let sessions = open.workspace.call::<terminal_rpc::Sessions>(&()).await?;
        session = sessions
            .sessions
            .into_iter()
            .find(|session| session.id.panel.as_str() == panel)
            .map(|session| session.id);
        if session.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let launch = terminal_rpc::AgentLaunchRequest {
        provider,
        prompt: Some(prompt),
        setup: None,
        terminal: terminal_rpc::ShellLaunchRequest {
            session: session.ok_or("The terminal did not start.")?,
            operation: 1,
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 500,
            palette: terminal_rpc::LaunchPalette {
                ansi: [[128, 128, 128]; 16],
                foreground: [232, 232, 232],
                background: [23, 23, 23],
                cursor: [222, 222, 222],
            },
        },
    };
    let reply = open
        .workspace
        .call::<terminal_rpc::LaunchAgent>(&launch)
        .await?;
    match reply.outcome {
        terminal_rpc::LaunchOutcome::Started { .. } => Ok(()),
        _ => Err("The agent did not start.".into()),
    }
}
