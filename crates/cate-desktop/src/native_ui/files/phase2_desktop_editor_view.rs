use super::{FilesAction, FilesScreen, FilesSession, LocalReconnectSession, Workspace, advance};
use crate::native_ui::editor::{EditorAction, EditorDraftInput, EditorSnapshot};
use crate::native_ui::{
    files_panels::FilesPanels,
    layout_session::editable_epoch,
    worker::{CloseOutcome, Closing},
};
use cate_client::LayoutHistoryDirection;
use cate_model::{
    Batch, CanvasId, Discard, DockId, Document, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, WindowId,
};
use cate_protocol::file_rpc::FilePath;
use std::{fs, process::Command, sync::Arc, time::Duration};
use tokio::time::timeout;

#[path = "phase4_desktop_save_path_dialog.rs"]
mod phase4_desktop_save_path_dialog;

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
async fn disconnected_editor_keeps_its_local_draft_when_a_peer_edits_the_buffer() {
    let workspace = Workspace::start(&[("note.txt", b"base\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let (mut peer, mut peer_files) = workspace.open_as("peer-files-draft", false).await;
    let (mut generation, mut peer_generation) = (0, 0);
    for (client, files, generation) in [
        (&mut client, &mut files, &mut generation),
        (&mut peer, &mut peer_files, &mut peer_generation),
    ] {
        files.browse_action(client, FilesAction::OpenFile(path("note.txt")), generation);
    }
    let original = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("base\n") && view.draft_basis.is_some() && !view.busy
    })
    .await;
    let peer_original = editor_snapshot(&mut peer_files, &mut peer, peer_generation, |view| {
        view.text.as_deref() == Some("base\n") && view.draft_basis.is_some() && !view.busy
    })
    .await;

    client.stop();
    files.reconcile(&mut client);
    let FilesScreen::Editor(offline_id, offline) = files.screen() else {
        panic!("disconnect retired the editor");
    };
    assert_eq!(offline_id, generation);
    assert!(
        !offline.read_only,
        "an admitted buffer can take a local draft"
    );
    assert!(offline.save_source.is_none());
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 1,
            basis: original.draft_basis.clone().unwrap(),
            text: Some("offline draft\n".into()),
            base: Arc::default(),
            save: None,
        },
    );
    files.reconcile(&mut client);
    assert!(
        matches!(files.screen(), FilesScreen::Editor(current, ref view)
        if current == generation && view.dirty && view.unsent
            && view.text.as_deref() == Some("offline draft\n"))
    );
    // A close waits for it: the runtime may still take it.
    assert!(files.editor_sending());
    assert_eq!(files.editor_undelivered(), None);

    peer_files.draft(
        peer_generation,
        &EditorDraftInput {
            revision: 1,
            basis: peer_original.draft_basis.clone().unwrap(),
            text: Some("peer draft\n".into()),
            base: Arc::default(),
            save: None,
        },
    );
    editor_snapshot(&mut peer_files, &mut peer, peer_generation, |view| {
        view.text.as_deref() == Some("peer draft\n") && view.dirty && !view.unsent && !view.busy
    })
    .await;

    client.retry().unwrap();
    let conflicted = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.conflict && view.resolution.is_some() && !view.busy
    })
    .await;
    assert_eq!(conflicted.text.as_deref(), Some("offline draft\n"));
    // It never will now, so a close asks about it instead.
    assert!(!files.editor_sending());
    assert_eq!(files.editor_undelivered(), Some(1));
    assert!(conflicted.save_source.is_none());
    assert!(
        matches!(peer_files.screen(), FilesScreen::Editor(_, ref view)
        if view.text.as_deref() == Some("peer draft\n"))
    );
    assert_eq!(
        fs::read(workspace.paths.workspace().join("note.txt")).unwrap(),
        b"base\n"
    );
    peer.stop();
    workspace.stop(client).await;
}

async fn document(
    client: &mut LocalReconnectSession,
    ready: impl Fn(&Document) -> bool,
) -> Document {
    timeout(Duration::from_secs(8), async {
        loop {
            let confirmed = client
                .session()
                .core()
                .projection()
                .map(|projection| &projection.confirmed().document);
            if let Some(document) = confirmed.filter(|document| ready(document)) {
                return document.clone();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("the runtime must confirm the requested document")
}

fn create(id: &str, kind: PanelKind, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind,
            title: id.into(),
            canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new("board").unwrap()),
            worktree: None,
            fields: if kind == PanelKind::Editor {
                let path = serde_json::to_value(path("note.txt")).unwrap();
                [("filePath".into(), path)].into()
            } else {
                Default::default()
            },
        },
        target,
    }
}

fn main_window(stack: &str) -> PlacementTarget {
    PlacementTarget::Window {
        window: WindowId::main(),
        stack: DockId::new(stack).unwrap(),
    }
}

#[tokio::test]
async fn a_close_while_disconnected_keeps_the_panel_and_asks_again_after_the_reconnect() {
    let workspace = Workspace::start(&[("note.txt", b"base\n")]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let panel = PanelId::new("note").unwrap();
    client
        .submit(Batch {
            operations: vec![create("note", PanelKind::Editor, main_window("tabs"))],
            discard: Default::default(),
        })
        .unwrap();
    document(&mut client, |document| document.panels.contains_key(&panel)).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("note.txt")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("base\n") && view.draft_basis.is_some() && !view.busy
    })
    .await;
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 1,
            basis: opened.draft_basis.clone().unwrap(),
            text: Some("first\n".into()),
            base: Arc::default(),
            save: None,
        },
    );
    let drafted = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("first\n") && view.dirty && !view.busy
    })
    .await;

    // This Editor's session is `files`; the close itself delivers no drafts.
    let mut panels = FilesPanels::new(false);
    let mut closing = Closing::default();
    let epoch = editable_epoch(&client).unwrap().clone();
    let remove = |stamp: &str| Batch {
        operations: vec![Operation::RemovePanel { id: panel.clone() }],
        discard: [(panel.clone(), Discard::Work(stamp.into()))].into(),
    };
    let shown = |client: &LocalReconnectSession| {
        let projection = client.session().core().projection().unwrap();
        (
            projection.visible().panels.contains_key(&panel),
            projection.pending().count(),
        )
    };
    let asked = vec![panel.clone()];
    let first = Closing::prepare(Some(&mut client), &mut panels, &epoch, asked.clone())
        .await
        .unwrap();
    let [first] = first.as_slice() else {
        panic!("the unsaved file must be reported once");
    };

    // Answered just before the connection ended, and again after it.
    let (reply, interrupted) = tokio::sync::oneshot::channel();
    closing
        .submit(
            Some(&mut client),
            &mut panels,
            &epoch,
            remove(&first.stamp),
            reply,
        )
        .await;
    client.stop();
    closing.reconcile(Some(&mut client));
    assert_eq!(interrupted.await.unwrap(), CloseOutcome::Unconfirmed);
    assert!(shown(&client).0);
    let refused = Closing::prepare(Some(&mut client), &mut panels, &epoch, asked.clone()).await;
    assert_eq!(
        refused.unwrap_err(),
        "The workspace cannot change its layout right now. Everything stays open."
    );
    let (reply, offline) = tokio::sync::oneshot::channel();
    closing
        .submit(
            Some(&mut client),
            &mut panels,
            &epoch,
            remove(&first.stamp),
            reply,
        )
        .await;
    assert_eq!(offline.await.unwrap(), CloseOutcome::Unconfirmed);
    assert!(shown(&client).0);
    files.reconcile(&mut client);
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 2,
            basis: drafted.draft_basis.clone().unwrap(),
            text: Some("second\n".into()),
            base: Arc::default(),
            save: None,
        },
    );

    client.retry().unwrap();
    editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("second\n")
            && view.dirty
            && !view.busy
            && view.save_source.is_some()
    })
    .await;
    while editable_epoch(&client).is_none() {
        client.step().await.unwrap();
    }
    // The interrupted removal is gone, not sent again.
    assert_eq!(shown(&client), (true, 0));
    let epoch = editable_epoch(&client).unwrap().clone();
    let mut answer = first.stamp.clone();
    for expected in [CloseOutcome::Refused, CloseOutcome::Closed] {
        let (reply, mut outcome) = tokio::sync::oneshot::channel();
        closing
            .submit(
                Some(&mut client),
                &mut panels,
                &epoch,
                remove(&answer),
                reply,
            )
            .await;
        let outcome = timeout(Duration::from_secs(8), async {
            loop {
                closing.reconcile(Some(&mut client));
                if let Ok(outcome) = outcome.try_recv() {
                    return outcome;
                }
                client.step().await.unwrap();
            }
        })
        .await
        .expect("the runtime must answer the close");
        assert_eq!(outcome, expected);
        assert_eq!(shown(&client).0, expected == CloseOutcome::Refused);
        if expected == CloseOutcome::Refused {
            let again = Closing::prepare(Some(&mut client), &mut panels, &epoch, asked.clone())
                .await
                .unwrap();
            assert_ne!(again[0].stamp, answer);
            answer.clone_from(&again[0].stamp);
        }
    }
    assert_eq!(
        fs::read(workspace.paths.workspace().join("note.txt")).unwrap(),
        b"base\n"
    );
    workspace.stop(client).await;
}

#[tokio::test]
async fn undo_brings_back_a_closed_canvas_with_every_kind_of_panel_on_it() {
    let workspace = Workspace::start(&[("note.txt", b"base\n")]).await;
    let (mut client, _files) = workspace.open(true).await;
    let mut operations = vec![create("canvas", PanelKind::Canvas, main_window("tabs"))];
    let kinds = [
        ("note", PanelKind::Editor),
        ("web", PanelKind::Browser),
        ("changes", PanelKind::Review),
        ("shell", PanelKind::Terminal),
        ("blank", PanelKind::Surface),
    ];
    for (index, (id, kind)) in kinds.into_iter().enumerate() {
        operations.push(create(
            id,
            kind,
            PlacementTarget::CanvasNode {
                canvas: CanvasId::new("board").unwrap(),
                node: NodeId::new(format!("{id}-node")).unwrap(),
                stack: DockId::new(format!("{id}-tabs")).unwrap(),
                rect: Rect {
                    x: 700.0 * index as f64,
                    y: 0.0,
                    width: 600.0,
                    height: 500.0,
                },
            },
        ));
    }
    client
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
    let before = document(&mut client, |document| document.panels.len() == 6).await;
    client
        .submit_held(Batch {
            operations: vec![Operation::RemovePanel {
                id: PanelId::new("canvas").unwrap(),
            }],
            discard: Default::default(),
        })
        .unwrap();
    let closed = document(&mut client, |document| document.panels.is_empty()).await;
    assert!(closed.canvases.is_empty());
    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    let restored = document(&mut client, |document| !document.panels.is_empty()).await;
    assert_eq!(restored, before);
    client
        .submit_layout_history(LayoutHistoryDirection::Redo)
        .unwrap();
    assert_eq!(
        document(&mut client, |document| document.panels.is_empty()).await,
        closed
    );
    workspace.stop(client).await;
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
async fn save_as_follows_the_saved_file_without_a_second_editor_action() {
    let workspace = Workspace::start(&[("g.txt", b"old"), ("sub/keep", b"")]).await;
    let root = workspace.paths.workspace();
    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("g.txt")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("old") && view.draft_basis.is_some() && !view.busy
    })
    .await;
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 1,
            basis: opened.draft_basis.clone().unwrap(),
            text: Some("new text".into()),
            base: Arc::default(),
            save: None,
        },
    );
    let dirty = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("new text")
            && view.dirty
            && !view.busy
            && view.edited_through == 1
            && view.copy_source.is_some()
    })
    .await;
    let destination = path("sub/h.txt");
    let original_editor = generation;
    files.editor_action(
        &mut client,
        original_editor,
        EditorAction::SaveAs {
            source: dirty.copy_source.clone().unwrap(),
            destination: destination.clone(),
            create_parents: false,
        },
        &mut generation,
    );
    let settled = timeout(Duration::from_secs(8), async {
        loop {
            if let FilesScreen::Editor(_, view) = files.screen()
                && (view
                    .saved_as
                    .as_ref()
                    .is_some_and(|receipt| receipt.destination == destination)
                    || (view.title == "h.txt" && !view.busy)
                    || view.error.is_some())
            {
                break view;
            }
            client.step().await.unwrap();
            files.reconcile(&mut client);
        }
    })
    .await
    .expect("Save As did not settle on the private workspace");
    assert_eq!(settled.error, None);
    assert_eq!(fs::read(root.join("g.txt")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("sub/h.txt")).unwrap(), b"new text");
    workspace.stop(client).await;
    assert_eq!(
        settled.title, "h.txt",
        "Save As should follow its saved file"
    );
    assert!(!settled.dirty);
    assert_eq!(settled.text.as_deref(), Some("new text"));
}

#[tokio::test]
async fn recovered_editor_draft_can_be_copied_into_a_linked_git_checkout() {
    let workspace =
        Workspace::start(&[("tracked.txt", b"base\n"), ("draft.md", b"old draft\n")]).await;
    let root = workspace.paths.workspace();
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(root)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    git(&["init", "-b", "main"]);
    git(&["add", "--", "tracked.txt"]);
    git(&[
        "-c",
        "user.name=Cate Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-m",
        "Worktree draft fixture",
    ]);
    git(&["worktree", "add", "--detach", "linked", "HEAD"]);
    let checkout_head = git(&["-C", "linked", "rev-parse", "HEAD"]);

    let (mut client, mut files) = workspace.open(true).await;
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("draft.md")),
        &mut generation,
    );
    let opened = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some("old draft\n") && view.draft_basis.is_some() && !view.busy
    })
    .await;
    let draft = "# Recovered unsaved notes\n";
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 1,
            basis: opened.draft_basis.clone().unwrap(),
            text: Some(draft.into()),
            base: Arc::default(),
            save: None,
        },
    );
    files.reconcile(&mut client);
    editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some(draft) && view.dirty && !view.busy
    })
    .await;
    assert_eq!(fs::read(root.join("draft.md")).unwrap(), b"old draft\n");
    let replaced = b"external bytes\xff\n";
    fs::write(root.join("draft.md"), replaced).unwrap();
    assert!(files.leave_editor(&mut client));
    // Reopening the file reattaches to the runtime's retained draft.
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path("draft.md")),
        &mut generation,
    );
    files.reconcile(&mut client);
    let recovered = editor_snapshot(&mut files, &mut client, generation, |view| {
        !view.busy && (view.text.is_some() || view.error.is_some())
    })
    .await;
    assert_eq!(
        recovered.text.as_deref(),
        Some(draft),
        "{:?}",
        recovered.error
    );
    assert!(recovered.dirty);
    let source = recovered
        .copy_source
        .clone()
        .expect("the recovered draft offers Save As");
    let destination = path("linked/draft.md");
    files.editor_action(
        &mut client,
        generation,
        EditorAction::SaveAs {
            source,
            destination: destination.clone(),
            create_parents: false,
        },
        &mut generation,
    );
    files.reconcile(&mut client);
    let saved = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.saved_as.is_some() || view.error.is_some()
    })
    .await;
    assert_eq!(saved.error, None);
    assert_eq!(saved.saved_as.as_ref().unwrap().destination, destination);
    assert_eq!(saved.text.as_deref(), Some(draft));
    // The Editor shows the copy now. Without a document panel nothing has
    // discarded the recovered draft, which another Editor still finds.
    assert!(!saved.dirty);
    assert_eq!(saved.path.as_ref(), Some(&destination));
    let (mut peer, mut peer_files) = workspace.open_as("peer-recovered", false).await;
    let mut peer_generation = 0;
    peer_files.browse_action(
        &mut peer,
        FilesAction::OpenFile(path("draft.md")),
        &mut peer_generation,
    );
    let kept = editor_snapshot(&mut peer_files, &mut peer, peer_generation, |view| {
        view.text.is_some() && !view.busy
    })
    .await;
    assert_eq!((kept.text.as_deref(), kept.dirty), (Some(draft), true));
    peer.stop();
    assert_eq!(
        fs::read(root.join("linked/draft.md")).unwrap(),
        draft.as_bytes()
    );
    assert_eq!(fs::read(root.join("draft.md")).unwrap(), replaced);
    assert_eq!(git(&["-C", "linked", "rev-parse", "HEAD"]), checkout_head);
    workspace.stop(client).await;
}

#[tokio::test]
async fn recreating_a_deleted_editor_file_saves_the_exact_dirty_buffer() {
    let filename = "restore.ts";
    let base_text = "const base = true;\n";
    let workspace = Workspace::start(&[(filename, base_text.as_bytes())]).await;
    let (mut client, mut files) = workspace.open(true).await;
    let disk_path = workspace.paths.workspace().join(filename);
    let mut generation = 0;
    files.browse_action(
        &mut client,
        FilesAction::OpenFile(path(filename)),
        &mut generation,
    );
    let original = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some(base_text) && !view.busy
    })
    .await;
    let draft = "const local = 'Grüße';\n";
    files.draft(
        generation,
        &EditorDraftInput {
            revision: 1,
            basis: original.draft_basis.clone().unwrap(),
            text: Some(draft.into()),
            base: Arc::default(),
            save: None,
        },
    );
    editor_snapshot(&mut files, &mut client, generation, |view| {
        view.text.as_deref() == Some(draft) && view.dirty && view.edited_through == 1 && !view.busy
    })
    .await;
    assert_eq!(fs::read(&disk_path).unwrap(), base_text.as_bytes());

    fs::remove_file(&disk_path).unwrap();
    let missing = editor_snapshot(&mut files, &mut client, generation, |view| {
        view.restore_source.is_some() && !view.busy
    })
    .await;
    assert_eq!(missing.text.as_deref(), Some(draft));
    assert!(missing.dirty);
    assert!(!disk_path.exists());

    files.editor_action(
        &mut client,
        generation,
        EditorAction::Save(missing.observe_restore(1, draft.into()).unwrap()),
        &mut generation,
    );
    let restored = editor_snapshot(&mut files, &mut client, generation, |view| {
        !view.dirty && !view.busy && view.restore_source.is_none()
    })
    .await;
    assert_eq!(restored.text.as_deref(), Some(draft));
    assert_eq!(fs::read(disk_path).unwrap(), draft.as_bytes());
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
            base: Arc::default(),
            save: None,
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
