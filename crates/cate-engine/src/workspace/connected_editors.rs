//! Connected editors (legacy `createConnectedEditors`): an Editor in the
//! relation graph of a terminal shares its file with the agent there. The
//! runtime saves its edits shortly after they were typed, for every client
//! at once, and a queued prompt waits for that. An Editor without a file gets
//! a draft in its checkout, so the agent has something to read and write.

use super::DocumentHandle;
use crate::{TextBufferError, TextBuffers, panels::buffer_path};
use cate_model::{
    Document, PanelId, PanelKind, TextBufferId,
    relations::{relation_graph, relation_graph_panels},
};
use cate_protocol::{
    file_rpc::text::{DiskVersion, Head, PrepareSave},
    trust_rpc::TrustSnapshot,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{
        Notify,
        broadcast::error::{RecvError, TryRecvError},
        watch,
    },
    time::Instant,
};

const AUTOSAVE: Duration = Duration::from_millis(300);
/// The text worker was busy with something else.
const RETRY: Duration = Duration::from_millis(100);

/// What the terminals' queued prompts need to know, and the way they ask for
/// a save at once.
#[derive(Clone, Default)]
pub(crate) struct ConnectedEditors(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    urgent: Notify,
}

#[derive(Default)]
struct State {
    /// The files each terminal shares with its agent.
    files: BTreeMap<PanelId, BTreeSet<PathBuf>>,
    /// Shared files with edits that are about to be saved.
    unsaved: BTreeSet<PathBuf>,
}

/// One edit of a shared file that is not on disk yet.
type Edit = (cate_model::TextVersion, DiskVersion);

impl ConnectedEditors {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the agent in `terminal` reads what its connected Editors
    /// show. Otherwise they are saved now. An edit that cannot be saved, such
    /// as one that conflicts with the disk, holds nothing back.
    pub(crate) fn synced(&self, terminal: &PanelId) -> bool {
        let state = self.state();
        let synced = state
            .files
            .get(terminal)
            .is_none_or(|files| files.is_disjoint(&state.unsaved));
        drop(state);
        if !synced {
            self.0.urgent.notify_one();
        }
        synced
    }

    /// Saves shared files for as long as the runtime runs.
    pub(crate) async fn drive(
        &self,
        workspace: &Path,
        document: DocumentHandle,
        settings: super::SettingsView,
        trust: watch::Receiver<TrustSnapshot>,
        texts: TextBuffers,
    ) {
        self.follow(workspace, document, settings, trust, texts)
            .await;
        // The document or its settings ended; the runtime stops by itself.
        std::future::pending().await
    }

    async fn follow(
        &self,
        workspace: &Path,
        document: DocumentHandle,
        mut settings: super::SettingsView,
        mut trust: watch::Receiver<TrustSnapshot>,
        texts: TextBuffers,
    ) {
        let mut heads = texts.heads();
        let mut paths: BTreeMap<TextBufferId, PathBuf> = BTreeMap::new();
        let mut due: BTreeMap<TextBufferId, (Edit, Instant)> = BTreeMap::new();
        // Edits that could not be saved wait for the next change.
        let mut refused: BTreeMap<TextBufferId, Edit> = BTreeMap::new();
        let mut undrafted = BTreeSet::new();
        let Ok(mut subscription) = document.subscribe().await else {
            return;
        };
        let mut current = subscription.snapshot.clone();
        let mut changed = true;
        let mut shared = BTreeSet::new();
        loop {
            if std::mem::take(&mut changed) {
                let on = settings.panel_relations_enabled() && trust.borrow_and_update().trusted;
                let files = if on {
                    shared_files(workspace, &current.document)
                } else {
                    BTreeMap::new()
                };
                let now: BTreeSet<PathBuf> = files.values().flatten().cloned().collect();
                // A newly connected Editor is saved at once.
                for (id, (_, at)) in &mut due {
                    if paths.get(id).is_some_and(|path| !shared.contains(path)) {
                        *at = Instant::now();
                    }
                }
                shared = now;
                self.state().files = files;
                if on {
                    for panel in unnamed_editors(&current.document) {
                        if undrafted.insert(panel.clone()) {
                            let _ = crate::repository::worktrees::editor::name_draft(
                                workspace, &document, &texts, &panel,
                            )
                            .await;
                        }
                    }
                }
                undrafted.retain(|panel| current.document.panels.contains_key(panel));
            }
            let now = heads.borrow_and_update().clone();
            if now.keys().any(|id| !paths.contains_key(id)) {
                match texts.buffers().await {
                    Ok(found) => paths = found.into_iter().collect(),
                    Err(TextBufferError::Busy) => {
                        tokio::time::sleep(RETRY).await;
                        continue;
                    }
                    Err(_) => {}
                }
            }
            paths.retain(|id, _| now.contains_key(id));
            refused.retain(|id, _| now.contains_key(id));
            due.retain(|id, _| now.contains_key(id));
            for (id, head) in &now {
                let edit = (head.version.clone(), head.baseline);
                let waits = paths.get(id).is_some_and(|path| shared.contains(path))
                    && savable(head)
                    && refused.get(id) != Some(&edit);
                if !waits {
                    due.remove(id);
                } else if due.get(id).is_none_or(|(known, _)| *known != edit) {
                    due.insert(*id, (edit, Instant::now() + AUTOSAVE));
                }
            }
            self.state().unsaved = due.keys().filter_map(|id| paths.get(id).cloned()).collect();
            let next = due.values().map(|(_, at)| *at).min();
            tokio::select! {
                event = subscription.events.recv() => match event {
                    Ok(_) | Err(RecvError::Lagged(_)) => {
                        // One look at the newest document covers a burst.
                        while !matches!(
                            subscription.events.try_recv(),
                            Err(TryRecvError::Empty | TryRecvError::Closed)
                        ) {}
                        let Ok(snapshot) = document.snapshot().await else { return };
                        current = snapshot;
                        changed = true;
                    }
                    Err(RecvError::Closed) => return,
                },
                result = settings.changed() => {
                    if result.is_err() { return }
                    changed = true;
                }
                result = trust.changed() => {
                    if result.is_err() { return }
                    changed = true;
                }
                result = heads.changed() => if result.is_err() { return },
                () = self.0.urgent.notified() => {
                    for (_, at) in due.values_mut() {
                        *at = Instant::now();
                    }
                }
                () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {
                    let ready: Vec<_> = due
                        .iter()
                        .filter(|(_, (_, at))| *at <= Instant::now())
                        .map(|(id, (edit, _))| (*id, edit.clone()))
                        .collect();
                    for (id, edit) in ready {
                        match save(&texts, id, &edit, now[&id].save_counter).await {
                            Ok(()) => {}
                            Err(TextBufferError::Busy) => {
                                due.insert(id, (edit, Instant::now() + RETRY));
                                continue;
                            }
                            Err(_) => {
                                refused.insert(id, edit);
                            }
                        }
                        due.remove(&id);
                    }
                }
            }
        }
    }
}

fn savable(head: &Head) -> bool {
    head.dirty
        && head.external.is_none()
        && head.pending_save.is_none()
        && !head.read_only
        && !head.persistence_blocked
}

async fn save(
    texts: &TextBuffers,
    buffer: TextBufferId,
    (version, baseline): &Edit,
    counter: u64,
) -> Result<(), TextBufferError> {
    let operation = counter.checked_add(1).ok_or(TextBufferError::Capacity)?;
    texts
        .prepare_observed_save(PrepareSave {
            buffer,
            operation,
            expected: version.clone(),
            baseline: *baseline,
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
        })
        .await?;
    // Reserved now: a busy worker must not leave it to a client to finish.
    loop {
        match texts.save(buffer, operation).await {
            Err(TextBufferError::Busy) => tokio::time::sleep(RETRY).await,
            outcome => return outcome.map(drop),
        }
    }
}

/// The Editors each terminal's relation graph reaches.
fn connected(document: &Document) -> impl Iterator<Item = (&PanelId, PanelId)> {
    document
        .panels
        .iter()
        .filter(|(_, panel)| panel.kind.takes_prompts())
        .flat_map(|(terminal, _)| {
            relation_graph_panels(&relation_graph(document, terminal, false))
                .into_iter()
                .filter(|id| document.panels[id].kind == PanelKind::Editor)
                .map(move |id| (terminal, id))
        })
}

/// The files each terminal shares, as the text buffers name them.
fn shared_files(workspace: &Path, document: &Document) -> BTreeMap<PanelId, BTreeSet<PathBuf>> {
    let mut files: BTreeMap<PanelId, BTreeSet<PathBuf>> = BTreeMap::new();
    for (terminal, editor) in connected(document) {
        if let Some(path) = buffer_path(workspace, document, &document.panels[&editor]) {
            files.entry(terminal.clone()).or_default().insert(path);
        }
    }
    files
}

fn unnamed_editors(document: &Document) -> BTreeSet<PanelId> {
    connected(document)
        .map(|(_, editor)| editor)
        .filter(|editor| document.panels[editor].editor_file_path().is_none())
        .collect()
}
