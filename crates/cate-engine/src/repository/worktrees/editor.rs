//! Moving an Editor to another checkout, as legacy `switchWorktree`.

use crate::{
    DocumentHandle, TextBufferError, TextBuffers, panels::buffer_path, repository::error,
    workspace::native_path,
};
use cate_model::{Panel, PanelId, PanelKind};
use cate_protocol::{
    DocumentCommandError, RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{MoveEditorOutcome, MoveEditorRequest},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const DRAFTS: &str = ".cate/tmp";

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
        let draft = native_path(file).is_ok_and(|file| is_draft(&file));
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

/// Gives an Editor without a file an empty draft in its checkout, keeping its
/// title (legacy connected editors).
pub(crate) async fn name_draft(
    workspace: &Path,
    document: &DocumentHandle,
    texts: &TextBuffers,
    panel: &PanelId,
) -> Result<(), RpcError> {
    let gone = || error(RpcErrorCode::Gone, "This Editor is closed");
    let snapshot = document.snapshot().await.map_err(|_| gone())?;
    let before = snapshot.document.panels.get(panel).ok_or_else(gone)?.clone();
    if before.kind != PanelKind::Editor || before.editor_file_path().is_some() {
        return Ok(());
    }
    let path = write_draft(
        workspace,
        &snapshot.document,
        &before,
        texts,
        String::new(),
    )
    .await?;
    let mut after = before.clone();
    after.fields.insert("filePath".into(), path);
    document
        .move_editor(panel.clone(), before, after, false)
        .await
        .map_err(|_| error(RpcErrorCode::Conflict, "The panel changed. Try again."))
}

/// Writes `text` as a new draft in the checkout `panel` works in and returns
/// its path there.
pub(crate) async fn draft_beside(
    workspace: &Path,
    document: &DocumentHandle,
    panel: &PanelId,
    texts: &TextBuffers,
    text: String,
) -> Result<FilePath, RpcError> {
    let gone = || error(RpcErrorCode::Gone, "This panel is closed");
    let snapshot = document.snapshot().await.map_err(|_| gone())?;
    let mut editor = snapshot.document.panels.get(panel).ok_or_else(gone)?.clone();
    editor.kind = PanelKind::Editor;
    editor.fields.clear();
    let path = write_draft(workspace, &snapshot.document, &editor, texts, text).await?;
    serde_json::from_value(path).map_err(|_| gone())
}

/// `.cate/tmp/<id>.md`, the name every Editor draft has.
fn is_draft(file: &Path) -> bool {
    file.parent() == Some(Path::new(DRAFTS))
        && file.extension().is_some_and(|extension| extension == "md")
        && file
            .file_stem()
            .and_then(|id| id.to_str())
            .is_some_and(|id| {
                id.len() == 36
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            })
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

async fn write_draft(
    workspace: &Path,
    document: &cate_model::Document,
    panel: &Panel,
    texts: &TextBuffers,
    text: String,
) -> Result<serde_json::Value, RpcError> {
    let failed = || error(RpcErrorCode::Internal, "The draft could not be created");
    let name = format!("{DRAFTS}/{}.md", draft_id().map_err(|_| failed())?);
    let value = serde_json::to_value(FilePath::Utf8(name)).map_err(|_| failed())?;
    let mut draft = panel.clone();
    draft.fields.insert("filePath".into(), value.clone());
    let path: PathBuf = buffer_path(workspace, document, &draft).ok_or_else(failed)?;
    match retry(|| texts.create_draft(path.clone(), text.clone())).await {
        Ok(()) => Ok(value),
        Err(TextBufferError::Busy) => Err(busy()),
        Err(_) => Err(failed()),
    }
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
        assert!(is_draft(Path::new(&format!(".cate/tmp/{id}.md"))));
        assert!(!is_draft(Path::new(&format!("docs/{id}.md"))));
        assert!(!is_draft(Path::new(".cate/tmp/dropped.md")));
    }
}
