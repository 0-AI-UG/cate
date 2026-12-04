use super::{FilesAction, FilesScreen, FilesSession, LocalReconnectSession, Workspace, advance};
use crate::native_ui::editor::{EditorAction, EditorDraftInput, EditorSnapshot};
use cate_protocol::file_rpc::FilePath;
use std::{fs, sync::Arc, time::Duration};
use tokio::time::timeout;

fn path(name: &str) -> FilePath {
    FilePath::UnixBytes(name.as_bytes().to_vec())
}

async fn editor_snapshot(
    files: &mut FilesSession,
    client: &mut LocalReconnectSession,
    generation: u64,
    ready: impl Fn(&EditorSnapshot) -> bool,
) -> Arc<EditorSnapshot> {
    timeout(Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Editor(id, snapshot) = files.screen()
                && id == generation
                && ready(&snapshot)
            {
                return snapshot;
            }
            client.step().await.unwrap();
            files.reconcile(client);
        }
    })
    .await
    .expect("Files must publish the requested editor snapshot")
}

#[tokio::test]
#[ignore = "gap: files-editor-accepts-preview-intent-for-a-plain-source-file"]
async fn preview_mode_actions_stay_with_the_current_markdown_file_and_reject_plain_source() {
    let workspace = Workspace::start(&[
        ("README.md", b"# private\n"),
        ("source.ts", b"export {};\n"),
    ])
    .await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("README.md")),
        &mut generation,
    );
    let markdown = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("# private\n") && !view.busy
    })
    .await;
    assert!(markdown.preview_visible);
    let markdown_generation = generation;
    files.editor_action(
        &mut client,
        generation,
        EditorAction::SetPreview(false),
        &mut generation,
    );
    assert!(matches!(files.screen(), FilesScreen::Editor(_, view) if !view.preview_visible));
    assert!(files.leave_editor(&mut client));
    advance(&mut files, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;

    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("source.ts")),
        &mut generation,
    );
    let source = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("export {};\n") && !view.busy
    })
    .await;
    assert!(!source.preview_visible);
    files.editor_action(
        &mut client,
        markdown_generation,
        EditorAction::SetPreview(true),
        &mut generation,
    );
    assert!(
        matches!(files.screen(), FilesScreen::Editor(id, view) if id == generation && !view.preview_visible)
    );
    files.editor_action(
        &mut client,
        generation,
        EditorAction::SetPreview(true),
        &mut generation,
    );
    let FilesScreen::Editor(id, attempted) = files.screen() else {
        panic!("source file should remain open");
    };
    assert_eq!(id, generation);
    assert_eq!(attempted.text, source.text);
    workspace.stop(client).await;
    assert!(
        !attempted.preview_visible,
        "the Files owner accepted a Markdown preview intent for a non-Markdown file"
    );
}

#[tokio::test]
async fn retired_markdown_file_actions_are_inert_while_only_the_files_tree_is_open() {
    let text = "[Other note](other.md)\n";
    let workspace =
        Workspace::start(&[("note.md", text.as_bytes()), ("other.md", b"second\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("note.md")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some(text)
            && view.preview_visible
            && view.preview_scope.is_some()
            && view.copy_source.is_some()
            && !view.busy
    })
    .await;
    let editor = generation;
    files.editor_action(
        &mut client,
        editor,
        EditorAction::SetPreview(false),
        &mut generation,
    );
    assert!(matches!(files.screen(), FilesScreen::Editor(_, view) if !view.preview_visible));
    assert!(files.leave_editor(&mut client));
    let browse = advance(&mut files, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;

    for action in [
        EditorAction::SetPreview(true),
        EditorAction::OpenMarkdownLink {
            scope: opened.preview_scope.clone().unwrap(),
            text: opened.text.clone().unwrap(),
            href: "other.md".into(),
        },
        EditorAction::SaveAs {
            source: opened.copy_source.clone().unwrap(),
            destination: path("unwanted-copy.md"),
            create_parents: false,
        },
    ] {
        files.editor_action(&mut client, editor, action, &mut generation);
        assert!(matches!(files.screen(), FilesScreen::Browse(view) if view == browse));
        assert_eq!(generation, editor);
    }
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("other.md")),
        &mut generation,
    );
    let other = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("second\n") && !view.busy
    })
    .await;
    assert_eq!(generation, editor + 1);
    assert_eq!(other.title, "other.md");
    assert!(
        !workspace
            .paths
            .workspace()
            .join("unwanted-copy.md")
            .exists()
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn backing_out_keeps_an_unconfirmed_edit_then_leaves_without_discarding_it() {
    let workspace = Workspace::start(&[("a.ts", b"base\n"), ("b.ts", b"second\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("a.ts")),
        &mut generation,
    );
    let base = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("base\n") && !view.busy
    })
    .await;
    assert!(!base.dirty);
    assert!(
        files.leave_editor(&mut client),
        "a clean editor leaves immediately"
    );
    advance(&mut files, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("b.ts")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("second\n") && !view.busy
    })
    .await;
    let text = "unsaved local draft\n";
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 1,
            basis: opened.draft_basis.clone().unwrap(),
            text: Some(text.into()),
        },
    );
    assert!(
        !files.leave_editor(&mut client),
        "an outstanding edit blocks navigation"
    );
    let FilesScreen::Editor(kept, _) = files.screen() else {
        panic!("a blocked exit must keep the original editor");
    };
    assert_eq!(kept, generation);
    let acknowledged = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some(text) && view.edited_through == 1 && !view.busy
    })
    .await;
    assert!(acknowledged.dirty);
    assert!(
        files.leave_editor(&mut client),
        "the shared draft has settled"
    );
    advance(&mut files, &mut client, |view| {
        view.page.is_some() && !view.listing_pending
    })
    .await;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("b.ts")),
        &mut generation,
    );
    let reopened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some(text) && !view.busy
    })
    .await;
    assert!(reopened.dirty);
    assert_eq!(
        fs::read(workspace.paths.workspace().join("b.ts")).unwrap(),
        b"second\n"
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn cancelling_save_as_revokes_native_overwrite_and_keeps_both_files() {
    let workspace =
        Workspace::start(&[("source.ts", b"from\n"), ("target.ts", b"untouched\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("source.ts")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("from\n") && view.save_source.is_some() && !view.busy
    })
    .await;
    let source = opened.save_source.clone().unwrap();
    files.editor_action(
        &mut client,
        generation,
        EditorAction::ReviewOverwrite {
            destination: path("target.ts"),
            source,
        },
        &mut generation,
    );
    let reviewed = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.overwrite.is_some()
    })
    .await;
    let previous = reviewed.overwrite.clone().unwrap();
    files.editor_action(
        &mut client,
        generation,
        EditorAction::CancelOverwrite,
        &mut generation,
    );
    files.editor_action(
        &mut client,
        generation,
        EditorAction::ConfirmOverwrite(previous),
        &mut generation,
    );
    let cancelled = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.overwrite.is_none() && !view.checking_destination && !view.busy
    })
    .await;
    assert!(cancelled.saved_as.is_none());
    assert_eq!(cancelled.text.as_deref(), Some("from\n"));
    assert!(
        files.leave_editor(&mut client),
        "no Save As request remains queued"
    );
    let root = workspace.paths.workspace();
    assert_eq!(fs::read(root.join("source.ts")).unwrap(), b"from\n");
    assert_eq!(fs::read(root.join("target.ts")).unwrap(), b"untouched\n");
    workspace.stop(client).await;
}
