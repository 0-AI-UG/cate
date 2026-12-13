use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue};
use cate_desktop::LocalDocumentSession;
use cate_engine::EngineConfig;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{ClientId, TextEdit};
use cate_protocol::{
    ClientDeclaration, RpcErrorCode,
    file_rpc::{FilePath, text},
};
use std::{path::PathBuf, time::Duration};

fn decode_text(encoded: &str) -> String {
    let (pairs, remainder) = encoded.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    let bytes = pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    String::from_utf8(bytes).unwrap()
}

async fn command(client: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
    loop {
        client
            .submit_editor(cate_desktop::FilesView::new(1), command.clone())
            .unwrap();
        let result = loop {
            if let Some(result) = client.take_editor_result(cate_desktop::FilesView::new(1)) {
                break result;
            }
            client.step().await.unwrap();
        };
        match result.outcome {
            Ok(value) => return value,
            Err(EditorFailure::Remote(error))
                if error.code == RpcErrorCode::Conflict && error.message == "text owner busy" =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("native desktop peer editor command failed: {error:?}"),
        }
    }
}

#[test]
#[ignore = "private peer for the signed desktop editor conflict probe"]
fn edit_native_desktop_shared_draft() {
    super::run(async {
        let workspace =
            PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
        let root = workspace.parent().unwrap();
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("cate-w-")
        );
        let paths =
            WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
        let expected =
            decode_text(&std::env::var("CATE_TEST_DESKTOP_EDITOR_EXPECTED_HEX").unwrap());
        let replacement = std::env::var("CATE_TEST_DESKTOP_EDITOR_REPLACEMENT_HEX")
            .ok()
            .map(|encoded| decode_text(&encoded));
        let path = FilePath::Utf8("fixture-folder/fixture-shared-draft.txt".into());
        let mut peer = LocalDocumentSession::new(ClientId::new("native-editor-peer").unwrap());
        peer.connect(
            &paths.socket(),
            ClientDeclaration {
                public_key: vec![2],
                name: "Native shared-draft fixture peer".into(),
                features: vec![],
            },
        )
        .await
        .unwrap();
        while peer.core().state() != DocumentConnectionState::Live {
            peer.step().await.unwrap();
        }
        let Some(head) = command(&mut peer, EditorCommand::Open(text::Open { path }))
            .await
            .into_head()
        else {
            panic!("peer did not attach to the shared draft")
        };
        let buffer = text::Buffer {
            buffer: head.buffer,
        };
        let until = tokio::time::Instant::now() + Duration::from_secs(4);
        let before = loop {
            let EditorValue::Capture(capture) =
                command(&mut peer, EditorCommand::Capture(buffer.clone())).await
            else {
                panic!("peer did not capture the shared draft")
            };
            if replacement.is_some()
                || capture.text == expected
                || tokio::time::Instant::now() >= until
            {
                break capture;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert_eq!(before.text, expected);
        assert!(before.external.is_none());
        if let Some(replacement) = replacement {
            let Some(edited) = command(
                &mut peer,
                EditorCommand::Edit(text::Edit {
                    buffer: before.head.buffer,
                    edit: TextEdit {
                        expected: before.head.version.clone(),
                        start: 0,
                        delete_bytes: before.head.bytes,
                        insert: replacement.clone(),
                    },
                }),
            )
            .await
            .into_head() else {
                panic!("peer did not edit the shared draft")
            };
            let EditorValue::Capture(after) =
                command(&mut peer, EditorCommand::Capture(buffer)).await
            else {
                panic!("peer did not observe its committed edit")
            };
            assert_ne!(before.head.version, edited.version);
            assert_eq!(after.head, edited);
            assert_eq!(after.text, replacement);
            assert!(after.head.dirty && after.external.is_none());
        }
    });
}

async fn client(config: &EngineConfig, name: &str, key: u8) -> LocalDocumentSession {
    let mut client = LocalDocumentSession::new(ClientId::new(name).unwrap());
    client
        .connect(
            &config.runtime.socket(),
            ClientDeclaration {
                public_key: vec![key],
                name: name.into(),
                features: vec![],
            },
        )
        .await
        .unwrap();
    while client.core().state() != DocumentConnectionState::Live {
        client.step().await.unwrap();
    }
    client
}

#[test]
fn two_native_editor_clients_share_save_clean_reload_and_conflict_resolution() {
    use cate_client::EditorWatchUpdate;
    use std::fs;

    async fn changed(
        client: &mut LocalDocumentSession,
        mut expected: impl FnMut(&text::Head) -> bool,
    ) -> text::Head {
        loop {
            match client.take_editor_update(cate_desktop::FilesView::new(1)) {
                Some(EditorWatchUpdate::Head(head)) if expected(&head) => return *head,
                Some(EditorWatchUpdate::Ended { buffer, reason }) => {
                    panic!("watch for {buffer:?} ended: {reason:?}")
                }
                Some(_) => (),
                None => {
                    client.step().await.unwrap();
                }
            }
        }
    }

    async fn confirm(
        client: &mut LocalDocumentSession,
        head: &text::Head,
        content: &str,
        external: Option<&str>,
    ) {
        let EditorValue::Capture(snapshot) = command(
            client,
            EditorCommand::Capture(text::Buffer {
                buffer: head.buffer,
            }),
        )
        .await
        else {
            panic!("expected a native Editor capture");
        };
        assert_eq!(&snapshot.head, head);
        assert_eq!(snapshot.text, content);
        assert_eq!(snapshot.external.as_deref(), external);
    }

    async fn edit(
        client: &mut LocalDocumentSession,
        head: &text::Head,
        content: &str,
    ) -> text::Head {
        let Some(updated) = command(
            client,
            EditorCommand::Edit(text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version.clone(),
                    start: 0,
                    delete_bytes: head.bytes,
                    insert: content.into(),
                },
            }),
        )
        .await
        .into_head() else {
            panic!("expected a native Editor change");
        };
        assert!(updated.dirty);
        updated
    }

    super::run(async {
        let (_fixture, root, data) = super::fixture();
        let disk = root.join("shared.md");
        fs::write(&disk, "# Initial\n").unwrap();
        let config = EngineConfig::new(&root, &data).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let owner = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let (mut first, mut second) = tokio::join!(
            client(&config, "editor-first", 73),
            client(&config, "editor-second", 74)
        );
        let path = FilePath::Utf8("shared.md".into());
        let Some(opened) = command(
            &mut first,
            EditorCommand::Open(text::Open { path: path.clone() }),
        )
        .await
        .into_head() else {
            panic!("first Editor did not open the file");
        };
        let Some(joined) = command(&mut second, EditorCommand::Open(text::Open { path }))
            .await
            .into_head()
        else {
            panic!("second Editor did not open the file");
        };
        assert_eq!(opened, joined);
        assert!(!opened.dirty);
        confirm(&mut second, &opened, "# Initial\n", None).await;
        first
            .watch_editor(
                cate_desktop::FilesView::new(1),
                opened.buffer,
                Some(opened.clone()),
            )
            .unwrap();
        second
            .watch_editor(cate_desktop::FilesView::new(1), opened.buffer, Some(joined))
            .unwrap();

        let dirty = edit(&mut first, &opened, "# From the first client\n").await;
        assert_eq!(changed(&mut second, |head| head.dirty).await, dirty);
        confirm(&mut second, &dirty, "# From the first client\n", None).await;
        assert_eq!(fs::read_to_string(&disk).unwrap(), "# Initial\n");

        let operation = dirty.save_counter + 1;
        let EditorValue::Prepared(prepared) = command(
            &mut second,
            EditorCommand::PrepareSave(text::PrepareSave {
                recreate: false,
                create_parents: false,
                destination: None,
                overwrite: None,
                buffer: dirty.buffer,
                operation,
                expected: dirty.version.clone(),
                baseline: dirty.baseline,
            }),
        )
        .await
        else {
            panic!("the second Editor did not prepare a native save");
        };
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        let EditorValue::Saved(saved) = command(
            &mut second,
            EditorCommand::Save(text::Save {
                buffer: dirty.buffer,
                operation,
            }),
        )
        .await
        else {
            panic!("the second Editor did not receive a save receipt");
        };
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        let (a_saved, b_saved) = tokio::join!(
            changed(&mut first, |head| head == &saved.head),
            changed(&mut second, |head| head == &saved.head)
        );
        assert_eq!(a_saved, b_saved);
        assert!(!a_saved.dirty);
        assert_eq!(
            fs::read_to_string(&disk).unwrap(),
            "# From the first client\n"
        );

        fs::write(&disk, "# External clean reload\n").unwrap();
        let (a_reloaded, b_reloaded) = tokio::join!(
            changed(&mut first, |head| head.baseline != a_saved.baseline
                && !head.dirty),
            changed(&mut second, |head| head.baseline != a_saved.baseline
                && !head.dirty),
        );
        assert_eq!(a_reloaded, b_reloaded);
        assert_eq!(a_reloaded.buffer, opened.buffer);
        confirm(&mut first, &a_reloaded, "# External clean reload\n", None).await;
        confirm(&mut second, &b_reloaded, "# External clean reload\n", None).await;

        let dirty = edit(&mut first, &a_reloaded, "# This local draft stays\n").await;
        fs::write(&disk, "# Competing write\n").unwrap();
        let (a_conflict, b_conflict) = tokio::join!(
            changed(&mut first, |head| head.external.is_some()),
            changed(&mut second, |head| head.external.is_some())
        );
        assert_eq!(a_conflict, b_conflict);
        assert_eq!(a_conflict.version, dirty.version);
        confirm(
            &mut first,
            &a_conflict,
            "# This local draft stays\n",
            Some("# Competing write\n"),
        )
        .await;
        confirm(
            &mut second,
            &b_conflict,
            "# This local draft stays\n",
            Some("# Competing write\n"),
        )
        .await;
        let Some(reloaded) = command(
            &mut second,
            EditorCommand::Resolve(text::Resolve {
                buffer: dirty.buffer,
                expected: b_conflict.version,
                external: b_conflict.external.unwrap(),
                resolution: text::Resolution::Reload,
            }),
        )
        .await
        .into_head() else {
            panic!("the second Editor did not resolve the conflict by reloading");
        };
        let (a_final, b_final) = tokio::join!(
            changed(&mut first, |head| head == &reloaded),
            changed(&mut second, |head| head == &reloaded)
        );
        assert_eq!(a_final, b_final);
        assert!(!a_final.dirty && a_final.external.is_none());
        confirm(&mut first, &a_final, "# Competing write\n", None).await;
        confirm(&mut second, &b_final, "# Competing write\n", None).await;
        drop((first, second));
        stop.send(()).unwrap();
        owner.await.unwrap().unwrap();
    });
}

#[test]
fn a_second_native_client_opens_a_different_file_in_the_same_editor_record() {
    use cate_model::{
        Batch, DockId, Operation, Panel, PanelId, PanelKind, Placement, PlacementTarget, WindowId,
    };
    use std::fs;

    async fn panel_at(
        session: &mut LocalDocumentSession,
        id: &PanelId,
        file: &FilePath,
    ) -> Placement {
        loop {
            let document = &session.core().projection().unwrap().confirmed().document;
            if document
                .panels
                .get(id)
                .and_then(Panel::editor_file_path)
                .as_ref()
                == Some(file)
            {
                return document.placements().unwrap().remove(id).unwrap();
            }
            session.step().await.unwrap();
        }
    }

    super::run(async {
        let (_fixture, root, data) = super::fixture();
        fs::write(root.join("first.md"), "# First\n").unwrap();
        fs::write(root.join("second.md"), "# Second\n").unwrap();
        let config = EngineConfig::new(&root, &data).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let owner = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let (mut first, mut second) = tokio::join!(
            client(&config, "retarget-first", 75),
            client(&config, "retarget-second", 76)
        );
        let id = PanelId::new("same-editor").unwrap();
        let original = FilePath::Utf8("first.md".into());
        let replacement = FilePath::Utf8("second.md".into());
        let record = |path: &FilePath| Panel {
            kind: PanelKind::Editor,
            title: "Shared Editor".into(),
            canvas: None,
            worktree: None,
            fields: [("filePath".into(), serde_json::to_value(path).unwrap())].into(),
        };
        first
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: id.clone(),
                    panel: record(&original),
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("editor-tabs").unwrap(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let (a_original, b_original) = tokio::join!(
            panel_at(&mut first, &id, &original),
            panel_at(&mut second, &id, &original)
        );
        assert_eq!(a_original, b_original);
        let Some(old) = command(
            &mut first,
            EditorCommand::Open(text::Open {
                path: original.clone(),
            }),
        )
        .await
        .into_head() else {
            panic!("first file did not open");
        };
        assert!(!old.dirty);

        let Some(new) = command(
            &mut second,
            EditorCommand::Open(text::Open {
                path: replacement.clone(),
            }),
        )
        .await
        .into_head() else {
            panic!("second file did not open");
        };
        assert_ne!(old.buffer, new.buffer);
        second
            .submit(Batch {
                operations: vec![Operation::ReplacePanel {
                    id: id.clone(),
                    panel: record(&replacement),
                }],
                discard: Default::default(),
            })
            .unwrap();
        let (a_replaced, b_replaced) = tokio::join!(
            panel_at(&mut first, &id, &replacement),
            panel_at(&mut second, &id, &replacement)
        );
        assert_eq!(a_replaced, a_original);
        assert_eq!(b_replaced, b_original);
        let Some(followed) = command(
            &mut first,
            EditorCommand::Open(text::Open {
                path: replacement.clone(),
            }),
        )
        .await
        .into_head() else {
            panic!("first client did not follow replacement file identity");
        };
        assert_eq!(followed, new);
        let EditorValue::Capture(snapshot) = command(
            &mut first,
            EditorCommand::Capture(text::Buffer { buffer: new.buffer }),
        )
        .await
        else {
            panic!("first client did not capture the new file");
        };
        assert_eq!(snapshot.text, "# Second\n");
        assert!(!snapshot.head.dirty);

        let local = "# A retained second-file draft\n";
        let Some(second_draft) = command(
            &mut second,
            EditorCommand::Edit(text::Edit {
                buffer: new.buffer,
                edit: TextEdit {
                    expected: new.version,
                    start: 0,
                    delete_bytes: new.bytes,
                    insert: local.into(),
                },
            }),
        )
        .await
        .into_head() else {
            panic!("the second client's draft was not accepted");
        };
        assert!(second_draft.dirty);
        // Retargeting the last Editor of an unsaved file needs explicit
        // discard (legacy editorCloseGuard): refused, the draft stays bound.
        first
            .submit(Batch {
                operations: vec![Operation::ReplacePanel {
                    id: id.clone(),
                    panel: record(&original),
                }],
                discard: Default::default(),
            })
            .unwrap();
        while first.core().issue().is_none() {
            first.step().await.unwrap();
        }
        assert_eq!(panel_at(&mut second, &id, &replacement).await, b_original);
        let EditorValue::Capture(retained) = command(
            &mut second,
            EditorCommand::Capture(text::Buffer { buffer: new.buffer }),
        )
        .await
        else {
            panic!("the refused retarget retired the second client's draft");
        };
        assert_eq!(retained.head, second_draft);
        assert_eq!(retained.text, local);
        assert_eq!(
            fs::read_to_string(root.join("second.md")).unwrap(),
            "# Second\n"
        );

        let Some(first_draft) = command(
            &mut first,
            EditorCommand::Edit(text::Edit {
                buffer: old.buffer,
                edit: TextEdit {
                    expected: old.version,
                    start: 0,
                    delete_bytes: old.bytes,
                    insert: "# Retained after closing the panel\n".into(),
                },
            }),
        )
        .await
        .into_head() else {
            panic!("could not create the draft of a file no panel shows");
        };
        assert!(first_draft.dirty);
        // Closing with discard retires the shown file's draft only.
        second
            .submit(Batch {
                operations: vec![Operation::RemovePanel { id: id.clone() }],
                discard: [(id.clone(), cate_model::Discard::Anything)].into(),
            })
            .unwrap();
        let removed = async |session: &mut LocalDocumentSession| {
            while session
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document
                .panels
                .contains_key(&id)
            {
                session.step().await.unwrap();
            }
        };
        tokio::join!(removed(&mut first), removed(&mut second));
        let Some(reopened) = command(
            &mut second,
            EditorCommand::Open(text::Open { path: original }),
        )
        .await
        .into_head() else {
            panic!("closing the panel retired the retained file draft");
        };
        assert_eq!(reopened, first_draft);
        let EditorValue::Capture(retained) = command(
            &mut second,
            EditorCommand::Capture(text::Buffer {
                buffer: reopened.buffer,
            }),
        )
        .await
        else {
            panic!("the reopened draft could not be captured");
        };
        assert_eq!(retained.text, "# Retained after closing the panel\n");
        assert_eq!(
            fs::read_to_string(root.join("first.md")).unwrap(),
            "# First\n"
        );
        let Some(discarded) = command(
            &mut second,
            EditorCommand::Open(text::Open { path: replacement }),
        )
        .await
        .into_head() else {
            panic!("the discarded file did not reopen from disk");
        };
        assert!(!discarded.dirty);
        drop((first, second));
        stop.send(()).unwrap();
        owner.await.unwrap().unwrap();
    });
}
