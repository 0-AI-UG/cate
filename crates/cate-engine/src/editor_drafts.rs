//! Every Editor without a file has a draft of its own checkout, ready to type
//! in (Electron `EditorSession.start`). One that is not typed in goes with its
//! panel and leaves nothing behind; one with text stays.

use crate::{
    DocumentHandle, TextBuffers,
    panels::buffer_path,
    repository::worktrees::editor::{create_file, ready, write_draft},
};
use cate_model::{Document, PanelId, PanelKind, is_editor_draft};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tokio::sync::broadcast::error::RecvError;

/// Gives drafts and takes back the untouched ones, for as long as the runtime
/// runs.
pub(crate) async fn drive(workspace: PathBuf, document: DocumentHandle, texts: TextBuffers) {
    // The drafts the Editors have shown.
    let mut drafts = BTreeSet::new();
    'subscribed: while let Ok(mut changes) = document.subscribe().await {
        loop {
            let Ok(snapshot) = document.snapshot().await else {
                return;
            };
            keep(
                &workspace,
                &document,
                &snapshot.document,
                &texts,
                &mut drafts,
            )
            .await;
            match changes.events.recv().await {
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => continue 'subscribed,
                Err(RecvError::Closed) => return,
            }
        }
    }
}

async fn keep(
    workspace: &Path,
    handle: &DocumentHandle,
    document: &Document,
    texts: &TextBuffers,
    drafts: &mut BTreeSet<PathBuf>,
) {
    let mut shown = BTreeSet::new();
    let editors = document.panels.iter();
    for (id, panel) in editors.filter(|(_, panel)| panel.kind == PanelKind::Editor) {
        let Some(file) = panel.editor_file_path() else {
            give(workspace, handle, document, texts, id).await;
            continue;
        };
        let Some(path) = buffer_path(workspace, document, panel) else {
            continue;
        };
        if is_editor_draft(&file) {
            // A panel that is back after its close, or after a restart, may
            // have lost its file. Never in a checkout that is gone, and not
            // while the panel stays: discarding a worktree removes the
            // checkout before its panels.
            if !drafts.contains(&path)
                && ready(document, panel)
                && !workspace.join(&path).exists()
                && !texts.unsaved().contains_key(&path)
            {
                let _ = create_file(workspace, texts, path.clone(), String::new()).await;
            }
            drafts.insert(path.clone());
        }
        shown.insert(path);
    }
    let gone: Vec<_> = drafts.difference(&shown).cloned().collect();
    for path in gone {
        // Text that nobody has thrown away keeps its draft.
        if texts.unsaved().contains_key(&path) {
            continue;
        }
        let empty = std::fs::symlink_metadata(workspace.join(&path))
            .is_ok_and(|file| file.is_file() && file.len() == 0);
        if !empty || texts.remove_entry(path.clone(), None).await.is_ok() {
            drafts.remove(&path);
        }
    }
}

async fn give(
    workspace: &Path,
    handle: &DocumentHandle,
    document: &Document,
    texts: &TextBuffers,
    editor: &PanelId,
) {
    let before = document.panels[editor].clone();
    // A worktree that is not ready yet is asked again with its change.
    let Ok(path) = write_draft(workspace, document, &before, texts, String::new()).await else {
        return;
    };
    let mut after = before.clone();
    after.fields.insert("filePath".into(), path);
    let file = buffer_path(workspace, document, &after);
    let moved = handle
        .move_editor(editor.clone(), before, after, false)
        .await;
    // The panel changed meanwhile.
    if moved.is_err()
        && let Some(file) = file
    {
        let _ = texts.remove_entry(file, None).await;
    }
}
