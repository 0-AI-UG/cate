//! Moving an Editor to another checkout.
use super::super::{caption_snapshot, panel_change};
use super::{
    Workspace, call, refused,
    worktrees::{checkout, document, open, run_with},
};
use cate_engine::TextBufferError;
use cate_model::{
    Batch, FilePath, Operation, PanelId, PanelKind, TextActorId, TextEdit, WorktreeId,
};
use cate_protocol::{
    DocumentRpcResult, RpcErrorCode,
    repository_rpc::{MoveEditor, MoveEditorOutcome, MoveEditorRequest},
};
use std::{fs, path::Path, sync::Arc, time::Duration};

/// An Editor of `file` in the primary checkout.
async fn editor(workspace: &mut Workspace, counter: u64, id: &str, file: &str) -> PanelId {
    let panel = open(workspace, counter, id, PanelKind::Editor, None).await;
    let snapshot = caption_snapshot(&mut workspace.peer).await;
    let mut record = snapshot.document.panels[&panel].clone();
    let path = serde_json::to_value(FilePath::Utf8(file.into())).unwrap();
    record.fields.insert("filePath".into(), path);
    let batch = Batch {
        operations: vec![Operation::ReplacePanel {
            id: panel.clone(),
            panel: record,
        }],
        discard: Default::default(),
    };
    let (epoch, sequence) = (snapshot.epoch, snapshot.sequence);
    let made = panel_change(&mut workspace.peer, &epoch, counter + 1, sequence, batch).await;
    assert!(matches!(made, DocumentRpcResult::Value(_)), "{made:?}");
    panel
}

/// The text worker answers Busy while it looks at the disk; the app asks again.
async fn ask<T, F: Future<Output = Result<T, TextBufferError>>>(attempt: impl Fn() -> F) -> T {
    for _ in 0..100 {
        match attempt().await {
            Err(TextBufferError::Busy) => tokio::time::sleep(Duration::from_millis(50)).await,
            done => return done.unwrap(),
        }
    }
    panic!("the text worker stayed busy");
}

/// Types `text` at the start of `file` without saving it.
async fn type_into(workspace: &Workspace, file: &str, text: &str) {
    let actor = TextActorId::new([9; 16]).unwrap();
    let mut replica = ask(|| workspace.texts.open(file.into(), actor)).await;
    let expected = replica.snapshot().unwrap().version;
    replica
        .edit(&TextEdit {
            expected,
            start: 0,
            delete_bytes: 0,
            insert: text.into(),
        })
        .unwrap();
    let replica = Arc::new(replica);
    ask(|| workspace.texts.merge(replica.clone())).await;
}

async fn unsaved(workspace: &Workspace, file: &str) -> bool {
    let open = ask(|| workspace.texts.buffers()).await;
    let Some((id, _)) = open
        .into_iter()
        .find(|(_, path)| path.as_path() == Path::new(file))
    else {
        return false;
    };
    ask(|| workspace.texts.snapshot(id)).await.dirty
}

fn to(panel: &PanelId, worktree: Option<&WorktreeId>, discard: bool) -> MoveEditorRequest {
    MoveEditorRequest {
        panel: panel.clone(),
        worktree: worktree.cloned(),
        discard,
    }
}

async fn shown(workspace: &mut Workspace, panel: &PanelId) -> (Option<WorktreeId>, String) {
    let record = document(workspace).await.panels[panel].clone();
    let Some(FilePath::Utf8(path)) = record.editor_file_path() else {
        panic!("no file: {record:?}");
    };
    (record.worktree, path)
}

#[test]
fn an_editor_shows_the_same_file_of_the_other_checkout() {
    run_with(async |workspace| {
        let feature = checkout(workspace, "feature").await;
        let panel = editor(workspace, 1, "notes", "notes.txt").await;
        type_into(workspace, "notes.txt", "mine ").await;

        let outcome =
            call::<MoveEditor>(&mut workspace.peer, &to(&panel, Some(&feature.id), false)).await;
        assert_eq!(outcome, MoveEditorOutcome::Unsaved);
        assert_eq!(shown(workspace, &panel).await, (None, "notes.txt".into()));
        assert!(unsaved(workspace, "notes.txt").await);

        // Another Editor of the file keeps the edits, so nothing is asked.
        let second = editor(workspace, 3, "second", "notes.txt").await;
        let outcome =
            call::<MoveEditor>(&mut workspace.peer, &to(&second, Some(&feature.id), false)).await;
        assert_eq!(outcome, MoveEditorOutcome::Moved);
        assert!(unsaved(workspace, "notes.txt").await);

        let outcome =
            call::<MoveEditor>(&mut workspace.peer, &to(&panel, Some(&feature.id), true)).await;
        assert_eq!(outcome, MoveEditorOutcome::Moved);
        let there = (Some(feature.id.clone()), "notes.txt".to_owned());
        assert_eq!(shown(workspace, &panel).await, there);
        assert!(!unsaved(workspace, "notes.txt").await);
        let file = fs::read_to_string(workspace.root.join("notes.txt")).unwrap();
        assert_eq!(file, "first\n");
        assert!(!feature.path.join(".cate/tmp").exists());
    });
}

#[test]
fn a_file_the_other_checkout_lacks_becomes_a_draft_with_its_text() {
    run_with(async |workspace| {
        let feature = checkout(workspace, "feature").await;
        fs::write(workspace.root.join("new.txt"), "text\r\n").unwrap();
        let panel = editor(workspace, 1, "new", "new.txt").await;
        type_into(workspace, "new.txt", "mine ").await;
        call::<MoveEditor>(&mut workspace.peer, &to(&panel, Some(&feature.id), true)).await;
        let (worktree, draft) = shown(workspace, &panel).await;
        assert_eq!(worktree.as_ref(), Some(&feature.id));
        assert!(
            draft.starts_with(".cate/tmp/") && draft.ends_with(".md"),
            "{draft}"
        );
        let text = fs::read_to_string(feature.path.join(&draft)).unwrap();
        assert_eq!(text, "mine text\r\n");
        assert!(!unsaved(workspace, "new.txt").await);

        // A draft travels with its unsaved text and needs no question.
        let file = format!(".cate/worktrees/feature/{draft}");
        type_into(workspace, &file, "more ").await;
        let outcome = call::<MoveEditor>(&mut workspace.peer, &to(&panel, None, false)).await;
        assert_eq!(outcome, MoveEditorOutcome::Moved);
        let (worktree, next) = shown(workspace, &panel).await;
        assert!(worktree.is_none() && next != draft);
        let text = fs::read_to_string(workspace.root.join(next)).unwrap();
        assert_eq!(text, "more mine text\r\n");
    });
}

#[test]
fn only_text_is_carried_and_only_to_a_ready_checkout() {
    run_with(async |workspace| {
        let feature = checkout(workspace, "feature").await;
        fs::write(workspace.root.join("data.bin"), [0xff, 0, 0xfe]).unwrap();
        let panel = editor(workspace, 1, "data", "data.bin").await;
        let unknown = WorktreeId::new("unknown").unwrap();
        let error =
            refused::<MoveEditor>(&mut workspace.peer, &to(&panel, Some(&unknown), true)).await;
        assert_eq!(error.code, RpcErrorCode::Gone);
        assert_eq!(shown(workspace, &panel).await, (None, "data.bin".into()));
        call::<MoveEditor>(&mut workspace.peer, &to(&panel, Some(&feature.id), false)).await;
        let there = (Some(feature.id.clone()), "data.bin".to_owned());
        assert_eq!(shown(workspace, &panel).await, there);
        assert!(!feature.path.join(".cate/tmp").exists());

        // An Editor without a file only changes its tree.
        let empty = open(workspace, 3, "tree", PanelKind::Editor, None).await;
        call::<MoveEditor>(&mut workspace.peer, &to(&empty, Some(&feature.id), false)).await;
        assert_eq!(
            document(workspace).await.panels[&empty].worktree,
            Some(feature.id)
        );
    });
}
