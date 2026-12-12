use super::*;
use cate_client::DocumentConnectionIssue;
use cate_model::TextInverse;
use cate_protocol::DocumentCommandError;

async fn catalog(session: &mut LocalDocumentSession) -> text::CatalogPage {
    let epoch = confirmed(session).epoch.clone();
    let result = command(
        session,
        EditorCommand::List(text::List { epoch, after: None }),
    )
    .await
    .unwrap();
    let EditorValue::Catalog(page) = result else {
        panic!("native Editor catalog must return the attached buffer rows");
    };
    page
}

fn close_buffer(head: &text::Head) -> EditorCommand {
    EditorCommand::Close(text::Close {
        buffer: head.buffer,
        expected: head.version.clone(),
    })
}

#[tokio::test]
async fn closing_a_dirty_buffer_refuses_until_its_observed_edit_is_explicitly_undone() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(false).await;
    let original = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &original, "mine").await;
    let refusal = command(&mut pair.a, close_buffer(&dirty)).await;
    assert!(matches!(
        refusal,
        Err(EditorFailure::Remote(error))
            if error.code == RpcErrorCode::Conflict && error.message == "text buffer has unsaved changes"
    ));
    assert!(confirmed(&pair.a).document.panels.contains_key(&ids[0]));
    let change = dirty.version.heads[0];
    let EditorValue::Head(clean) = command(
        &mut pair.a,
        EditorCommand::Invert(text::Invert {
            buffer: dirty.buffer,
            inverse: TextInverse {
                expected: dirty.version,
                change,
            },
        }),
    )
    .await
    .unwrap() else {
        panic!("discarding the observed edit should return the clean head");
    };
    assert!(!clean.dirty);
    assert_eq!(capture(&mut pair.b, &clean).await.text, "base\n");
    assert!(matches!(
        command(&mut pair.a, close_buffer(&clean)).await,
        Ok(EditorValue::Closed)
    ));
    submit_editor_layout(
        &mut pair.a,
        vec![Operation::RemovePanel { id: ids[0].clone() }],
    );
    pair.settle(2).await;
    assert!(!confirmed(&pair.b).document.panels.contains_key(&ids[0]));
    assert!(catalog(&mut pair.b).await.entries.is_empty());
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");
    pair.close().await;
}

#[tokio::test]
async fn client_discard_on_removal_retires_the_last_dirty_editor_buffer() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(false).await;
    let original = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &original, "mine").await;
    assert!(matches!(
        command(&mut pair.a, close_buffer(&dirty)).await,
        Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict
    ));
    pair.a
        .submit(Batch {
            operations: vec![Operation::RemovePanel { id: ids[0].clone() }],
            discard: [(ids[0].clone(), cate_model::Discard::Anything)].into(),
        })
        .unwrap();
    pair.settle(2).await;
    assert!(!confirmed(&pair.b).document.panels.contains_key(&ids[0]));
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");
    let remaining = catalog(&mut pair.b).await.entries;
    pair.close().await;
    assert!(
        remaining.is_empty(),
        "removing the last Editor with explicit discard should retire its native buffer: {remaining:?}"
    );
}

#[tokio::test]
async fn one_editor_record_can_close_while_its_peer_keeps_the_same_dirty_buffer() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(true).await;
    let original = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &original, "mine").await;
    submit_editor_layout(
        &mut pair.a,
        vec![Operation::RemovePanel { id: ids[0].clone() }],
    );
    pair.settle(2).await;
    let remaining = &confirmed(&pair.b).document.panels;
    assert!(!remaining.contains_key(&ids[0]));
    assert_eq!(
        remaining[&ids[1]].editor_file_path(),
        Some(FilePath::Utf8("notes.md".into()))
    );
    let peer = capture(&mut pair.b, &dirty).await;
    assert_eq!(peer.head, dirty);
    assert_eq!(peer.text, "base\nmine");
    assert_eq!(catalog(&mut pair.b).await.entries.len(), 1);
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");
    pair.close().await;
}

#[tokio::test]
async fn changing_the_file_of_a_dirty_editor_requires_explicit_discard() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(false).await;
    let original = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &original, "mine").await;
    let replacement = Panel {
        title: "other.md".into(),
        ..record("other.md")
    };
    let retarget = Operation::ReplacePanel {
        id: ids[0].clone(),
        panel: replacement,
    };
    let rejected = pair
        .a
        .submit(Batch {
            operations: vec![retarget.clone()],
            discard: Default::default(),
        })
        .unwrap();
    timeout(WAIT, async {
        while confirmed(&pair.a).sequence == 1 && pair.a.core().issue().is_none() {
            pair.a.step().await.unwrap();
        }
    })
    .await
    .expect("runtime must settle the retarget attempt");
    assert!(matches!(
        pair.a.core().issue(),
        Some(DocumentConnectionIssue::Domain(DocumentCommandError::InvalidBatch(message)))
            if message == "closing an editor with unsaved changes requires explicit discard"
    ));
    assert_eq!(
        confirmed(&pair.a).document.panels[&ids[0]].editor_file_path(),
        Some(FilePath::Utf8("notes.md".into()))
    );
    let original_capture = capture(&mut pair.b, &dirty).await;
    assert_eq!(original_capture.head, dirty);
    assert_eq!(original_capture.text, "base\nmine");

    pair.a.withdraw(rejected).unwrap();
    pair.a
        .submit(Batch {
            operations: vec![retarget],
            discard: [(ids[0].clone(), cate_model::Discard::Anything)].into(),
        })
        .unwrap();
    tokio::join!(
        async {
            timeout(WAIT, async {
                while confirmed(&pair.a).durable_through < 2 {
                    pair.a.step().await.unwrap();
                }
            })
            .await
            .expect("authorized editor retarget must become durable");
        },
        wait_document(&mut pair.b, 2)
    );
    let panel = &confirmed(&pair.b).document.panels[&ids[0]];
    assert_eq!(panel.title, "other.md");
    assert_eq!(
        panel.editor_file_path(),
        Some(FilePath::Utf8("other.md".into()))
    );
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");
    let newly_opened = open(&mut pair.b, "other.md").await;
    assert!(!newly_opened.dirty);
    assert_eq!(capture(&mut pair.b, &newly_opened).await.text, "other\n");
    let entries = catalog(&mut pair.b).await.entries;
    assert_eq!(
        entries.len(),
        1,
        "discard should retire the original buffer"
    );
    pair.close().await;
}

#[tokio::test]
#[ignore = "gap: editor-session-untitled-shared-draft"]
async fn untitled_editor_receives_a_confined_draft_before_materialization() {
    let mut pair = Pair::start(false).await;
    let id = PanelId::new("untitled-editor").unwrap();
    let mut panel = record("unused.md");
    panel.title = "Untitled".into();
    panel.fields.clear();
    submit_editor_layout(
        &mut pair.a,
        vec![Operation::CreatePanel {
            id: id.clone(),
            panel,
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("untitled-stack").unwrap(),
            },
        }],
    );
    pair.settle(1).await;
    let panel = &confirmed(&pair.b).document.panels[&id];
    assert_eq!(panel.title, "Untitled");
    let path = panel.editor_file_path();
    let admitted_buffers = catalog(&mut pair.b).await.entries;
    assert!(!pair.root.join(".cate/tmp").exists());
    pair.close().await;
    assert!(
        matches!(&path, Some(FilePath::Utf8(path)) if path.starts_with(".cate/tmp/") && path.ends_with(".md"))
            && admitted_buffers.len() == 1,
        "an untitled panel should own one confined, not-yet-written Markdown draft: {path:?}, buffers {admitted_buffers:?}"
    );
}
