//! Moving an Editor to another checkout, as legacy `switchWorktree`.

use crate::{
    DocumentHandle, TextBufferError, TextBuffers, panels::buffer_path, repository::error,
    repository::worktrees::start::ignore_cate_folder,
};
use cate_foundation::ConfinedFileWriter;
use cate_model::{DRAFT_FOLDER, Panel, PanelKind, WorktreeStatus, is_editor_draft};
use cate_protocol::{
    DocumentCommandError, RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{MoveEditorOutcome, MoveEditorRequest},
};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Show the Editor's file in the target checkout. A file that is missing there
/// becomes a draft that carries the text.
pub(crate) async fn switch(
    workspace: &Path,
    document: &DocumentHandle,
    texts: &TextBuffers,
    request: MoveEditorRequest,
) -> Result<MoveEditorOutcome, RpcError> {
    let gone = |message: &str| error(RpcErrorCode::Gone, message);
    let snapshot = document
        .snapshot()
        .await
        .map_err(|_| gone("The workspace document is unavailable"))?;
    let before = snapshot
        .document
        .panels
        .get(&request.panel)
        .filter(|panel| panel.kind == PanelKind::Editor)
        .ok_or_else(|| gone("This Editor is closed"))?
        .clone();
    if before.worktree == request.worktree {
        return Ok(MoveEditorOutcome::Moved);
    }
    let place = |panel: &Panel| buffer_path(workspace, &snapshot.document, panel);
    let mut after = before.clone();
    after.worktree = request.worktree;
    let mut discard = request.discard;
    if let Some(file) = before.editor_file_path() {
        let target = place(&after)
            .ok_or_else(|| gone("This worktree is outside the workspace or no longer exists"))?;
        let draft = is_editor_draft(&file);
        if let Some(source) = place(&before) {
            let shown_elsewhere =
                snapshot.document.panels.iter().any(|(id, panel)| {
                    *id != request.panel && place(panel).as_ref() == Some(&source)
                });
            if !draft && !discard && !shown_elsewhere && texts.unsaved().contains_key(&source) {
                return Ok(MoveEditorOutcome::Unsaved);
            }
            // A draft always travels with its text, so nothing of it is lost.
            discard |= draft;
            if (draft || !workspace.join(&target).is_file())
                && let Some(text) = text(texts, &source).await?
            {
                let path = write_draft(workspace, &snapshot.document, &after, texts, text).await?;
                after.fields.insert("filePath".into(), path);
            }
        }
    }
    match document
        .move_editor(request.panel, before, after, discard)
        .await
    {
        Ok(()) => Ok(MoveEditorOutcome::Moved),
        // The document guard saw an edit that arrived since.
        Err(DocumentCommandError::InvalidBatch(_)) if !discard => Ok(MoveEditorOutcome::Unsaved),
        Err(_) => Err(error(
            RpcErrorCode::Conflict,
            "The panel or its worktree changed. Try again.",
        )),
    }
}

/// The text of `source` with its unsaved edits, or none when the file is
/// missing or is not editable text, such as an image.
async fn text(texts: &TextBuffers, source: &Path) -> Result<Option<String>, RpcError> {
    if source
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    {
        return Ok(None);
    }
    match retry(|| texts.open_snapshot(source.to_owned())).await {
        Ok(file) => Ok((!file.read_only).then_some(file.text.text)),
        Err(TextBufferError::Busy) => Err(busy()),
        Err(_) => Ok(None),
    }
}

/// Writes a new draft in the checkout of `panel`; its `filePath`.
pub(crate) async fn write_draft(
    workspace: &Path,
    document: &cate_model::Document,
    panel: &Panel,
    texts: &TextBuffers,
    text: String,
) -> Result<serde_json::Value, RpcError> {
    let failed = || error(RpcErrorCode::Internal, "The draft could not be created");
    if !ready(document, panel) {
        return Err(error(RpcErrorCode::Conflict, "The worktree is not ready."));
    }
    let name = format!("{DRAFT_FOLDER}/{}.md", draft_id().map_err(|_| failed())?);
    let value = serde_json::to_value(FilePath::Utf8(name)).map_err(|_| failed())?;
    let mut draft = panel.clone();
    draft.fields.insert("filePath".into(), value.clone());
    let path: PathBuf = buffer_path(workspace, document, &draft).ok_or_else(failed)?;
    match create_file(workspace, texts, path, text).await {
        Ok(()) => Ok(value),
        Err(TextBufferError::Busy) => Err(busy()),
        Err(_) => Err(failed()),
    }
}

/// Whether the checkout of `panel` is the workspace or a ready worktree.
pub(crate) fn ready(document: &cate_model::Document, panel: &Panel) -> bool {
    panel.worktree.as_ref().is_none_or(|id| {
        let worktree = document.worktrees.get(id);
        worktree.is_some_and(|worktree| worktree.status == WorktreeStatus::Ready)
    })
}

/// Writes the new draft file `path` of the workspace, which the checkout it
/// lies in does not take into Git. A checkout that is gone is not made again:
/// only the folders inside it are.
pub(crate) async fn create_file(
    workspace: &Path,
    texts: &TextBuffers,
    path: PathBuf,
    text: String,
) -> Result<(), TextBufferError> {
    let missing = || TextBufferError::Io(io::ErrorKind::NotFound);
    // `.cate/tmp/<name>` below the checkout.
    let checkout = path.ancestors().nth(3).ok_or_else(missing)?;
    let folders = path
        .parent()
        .and_then(|dir| dir.strip_prefix(checkout).ok());
    let checkout = workspace.join(checkout);
    let writer = ConfinedFileWriter::open(&checkout).map_err(|_| missing())?;
    writer
        .ensure_directories(folders.ok_or_else(missing)?)
        .map_err(|cause| TextBufferError::Io(cause.kind()))?;
    retry(|| texts.create_draft(path.clone(), text.clone())).await?;
    // A checkout that cannot be written to keeps what it has.
    let _ = ignore_cate_folder(&checkout, &writer);
    Ok(())
}

fn busy() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "The editor is busy. Try again.",
    )
}

/// The text worker answers Busy while it does other work, such as a save.
async fn retry<T, F: Future<Output = Result<T, TextBufferError>>>(
    mut attempt: impl FnMut() -> F,
) -> Result<T, TextBufferError> {
    for _ in 0..50 {
        match attempt().await {
            Err(TextBufferError::Busy) => tokio::time::sleep(Duration::from_millis(100)).await,
            done => return done,
        }
    }
    Err(TextBufferError::Busy)
}

/// A random (version 4) UUID.
fn draft_id() -> std::io::Result<String> {
    let mut bytes = [0; 16];
    cate_foundation::fill_random(&mut bytes)?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok([
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ]
    .join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_draft_is_recognised_and_other_files_are_not() {
        let id = draft_id().unwrap();
        let file = |path: String| is_editor_draft(&FilePath::Utf8(path));
        assert!(file(format!(".cate/tmp/{id}.md")));
        assert!(!file(format!("docs/{id}.md")));
        assert!(!file(".cate/tmp/dropped.md".into()));
    }
}
