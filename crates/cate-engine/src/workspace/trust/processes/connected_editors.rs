//! Editors whose context flows to a terminal share their files with its agent:
//! what is typed in one is saved shortly after, one without a file gets a
//! draft, and a queued prompt waits until all of them are written.

use super::{TrustHandle, context::trusted};
use crate::{
    DocumentHandle, TextBufferError, TextBuffers, panels::buffer_path,
    repository::worktrees::editor::write_draft,
};
use cate_model::{Document, FilePath, PanelId, relations::shared_editors};
use cate_protocol::file_rpc::text::{Head, PrepareSave};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

/// How long an edit rests before it is saved.
const AUTOSAVE: Duration = Duration::from_millis(300);
/// How soon a busy text worker is asked again.
const RETRY: Duration = Duration::from_millis(50);
/// What an editor only shows and never edits.
const PREVIEWS: [&str; 13] = [
    "pdf", "docx", "jpg", "jpeg", "png", "gif", "svg", "webp", "bmp", "ico", "tif", "tiff", "jpe",
];

/// What the editors of a workspace share.
#[derive(Default)]
struct Shared {
    /// The files each terminal's agent shares.
    files: BTreeMap<PanelId, BTreeSet<PathBuf>>,
    /// Editors that have no file to share yet.
    untitled: BTreeSet<PanelId>,
}

impl Shared {
    fn of(workspace: &Path, document: &Document) -> Self {
        let mut shared = Self::default();
        for (terminal, panel) in &document.panels {
            if !panel.kind.takes_prompts() {
                continue;
            }
            for (editor, file) in shared_editors(document, terminal) {
                match file {
                    None => _ = shared.untitled.insert(editor),
                    Some(file) if is_preview(&file) => {}
                    Some(_) => {
                        let panel = &document.panels[&editor];
                        let files = shared.files.entry(terminal.clone()).or_default();
                        files.extend(buffer_path(workspace, document, panel));
                    }
                }
            }
        }
        shared
    }
}

fn is_preview(file: &FilePath) -> bool {
    let path = crate::workspace::native_path(file.clone()).unwrap_or_default();
    let extension = path.extension().and_then(|extension| extension.to_str());
    extension.is_some_and(|extension| {
        PREVIEWS
            .iter()
            .any(|preview| preview.eq_ignore_ascii_case(extension))
    })
}

/// Whether this text can be written over the file it came from: a conflict
/// stays for the person to decide.
fn savable(head: &Head) -> bool {
    head.dirty
        && !head.read_only
        && !head.persistence_blocked
        && head.external.is_none()
        && head.pending_save.is_none()
}

async fn save(texts: &TextBuffers, head: &Head) -> Result<(), TextBufferError> {
    let operation = head.save_counter + 1;
    let request = PrepareSave {
        buffer: head.buffer,
        operation,
        expected: head.version.clone(),
        baseline: head.baseline,
        recreate: false,
        create_parents: false,
        destination: None,
        overwrite: None,
    };
    texts.prepare_observed_save(request).await?;
    texts.save(head.buffer, operation).await.map(drop)
}

impl TrustHandle {
    /// Keeps the shared files written for as long as the runtime runs. Nothing
    /// is shared while the workspace has connections turned off or the project
    /// is not trusted.
    pub(crate) async fn drive_connected_editors(
        &self,
        document: DocumentHandle,
        texts: TextBuffers,
    ) {
        let mut agents = self.agent_changes();
        let mut heads = texts.heads();
        let mut settings = self.inner.settings.clone();
        // Since when each text is as it is, and those that could not be saved.
        let mut edited = BTreeMap::new();
        let mut refused = BTreeMap::new();
        'subscribed: while let Ok(mut changes) = document.subscribe().await {
            loop {
                agents.borrow_and_update();
                let current = heads.borrow_and_update().clone();
                let Ok(snapshot) = document.snapshot().await else {
                    return;
                };
                let shared = Shared::of(self.workspace_root(), &snapshot.document);
                let files = shared.files.clone();
                let shares_nothing = files.is_empty() && shared.untitled.is_empty();
                // The prompts that wait for the files of their terminal.
                let waiting = self.driver_work(move |inner, state| {
                    let shares = !shares_nothing
                        && inner.settings.panel_relations_enabled()
                        && trusted(inner, state);
                    let mut waiting = Vec::new();
                    for (id, entry) in &mut state.processes.entries {
                        let Some(agent) = &mut entry.agent else {
                            continue;
                        };
                        let files = files.get(&agent.session.panel).filter(|_| shares);
                        if let Some(prompt) = agent.prompts.share_files(files.is_some()) {
                            waiting.push((*id, agent.session.panel.clone(), prompt));
                        }
                    }
                    shares.then_some(waiting)
                });
                let waiting = match shares_nothing && !self.has_agents() {
                    true => None,
                    false => waiting.await.ok().flatten(),
                };
                let mut wake = None;
                if let Some(waiting) = waiting {
                    for editor in &shared.untitled {
                        self.give_file(&document, &snapshot.document, &texts, editor)
                            .await;
                    }
                    let mut wanted = shared.files.values().flatten().collect::<BTreeSet<_>>();
                    wanted.retain(|path| !path.as_os_str().is_empty());
                    let buffers = match wanted.is_empty() {
                        true => Ok(Vec::new()),
                        false => texts.buffers().await,
                    };
                    let mut busy = buffers.is_err();
                    for (id, path) in buffers.unwrap_or_default() {
                        let Some(head) = current.get(&id).filter(|head| savable(head)) else {
                            continue;
                        };
                        if !wanted.contains(&path) || refused.get(&id) == Some(&head.version) {
                            continue;
                        }
                        let now = Instant::now();
                        let since: &mut (_, Instant) = edited
                            .entry(id)
                            .or_insert_with(|| (head.version.clone(), now));
                        if since.0 != head.version {
                            *since = (head.version.clone(), now);
                        }
                        let asked = waiting
                            .iter()
                            .any(|(_, terminal, _)| shared.files[terminal].contains(&path));
                        let due = since.1 + AUTOSAVE;
                        if !asked && now < due {
                            wake = Some(wake.map_or(due, |wake: Instant| wake.min(due)));
                            continue;
                        }
                        match save(&texts, head).await {
                            Ok(()) => {}
                            Err(TextBufferError::Busy) => busy = true,
                            Err(_) => _ = refused.insert(id, head.version.clone()),
                        }
                    }
                    edited.retain(|id, _| current.contains_key(id));
                    refused.retain(|id, _| current.contains_key(id));
                    if busy {
                        wake = Some(Instant::now() + RETRY);
                    } else if !waiting.is_empty() {
                        // A file that could not be written does not hold its
                        // prompt back.
                        let written = self.driver_work(move |_, state| {
                            for (id, _, prompt) in waiting {
                                let entry = state.processes.entries.get_mut(&id);
                                if let Some(agent) = entry.and_then(|entry| entry.agent.as_mut()) {
                                    agent.prompts.files_written(prompt);
                                }
                            }
                        });
                        if written.await.is_err() {
                            wake = Some(Instant::now() + RETRY);
                        }
                    }
                }
                let sleep = async {
                    match wake {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    event = changes.events.recv() => match event {
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => continue 'subscribed,
                        Err(RecvError::Closed) => return,
                    },
                    changed = agents.changed() => if changed.is_err() { return },
                    changed = heads.changed() => if changed.is_err() { return },
                    changed = settings.changed() => if changed.is_err() { return },
                    () = sleep => {}
                }
            }
        }
    }

    /// Gives an editor without a file an empty draft, so that the agent can
    /// read and write what the person does.
    async fn give_file(
        &self,
        document: &DocumentHandle,
        current: &Document,
        texts: &TextBuffers,
        editor: &PanelId,
    ) {
        let before = current.panels[editor].clone();
        let workspace = self.workspace_root();
        let Ok(path) = write_draft(workspace, current, &before, texts, String::new()).await else {
            return;
        };
        let mut after = before.clone();
        after.fields.insert("filePath".into(), path);
        let _ = document
            .move_editor(editor.clone(), before, after, false)
            .await;
    }
}
