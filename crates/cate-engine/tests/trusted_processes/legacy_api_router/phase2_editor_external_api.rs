use super::*;
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget};
use cate_protocol::{DocumentRpcResult, file_rpc};

async fn reveal_document_value<T: serde::de::DeserializeOwned>(
    result: DocumentRpcResult<T>,
    config: &EngineConfig,
    desktop: &mut ScreenPeer,
) -> T {
    match result {
        DocumentRpcResult::Value(value) => value,
        DocumentRpcResult::Bulk(handle) => {
            let bytes = screen_download(config, 93, handle.clone()).await.unwrap();
            let reply = desktop
                .call::<cate_protocol::document_rpc::ReleaseBulk>(&handle)
                .await;
            assert!(
                matches!(reply, Reply::Ok(ref value) if value == &serde_json::Value::Bool(true))
            );
            serde_json::from_slice(&bytes).unwrap()
        }
        DocumentRpcResult::Rejected(error) => panic!("document feed rejected: {error:?}"),
    }
}

#[test]
fn authenticated_editor_open_reuses_the_file_and_publishes_ephemeral_reveals() {
    use cate_protocol::{DocumentEvent, document_rpc as doc};

    run(async {
        let (fixture, config) = config();
        let path = config.runtime.workspace().join("notes.ts");
        fs::write(&path, "// first\n".repeat(8)).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut desktop = ScreenPeer::open(&config, Some(93), false).await;
        create_caller_panels(&mut desktop, &epoch, &["caller"]).await;
        let caller_session = session_catalog(&mut desktop)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel.as_str() == "caller")
            .unwrap()
            .id;
        let marker = fixture.root().join("editor-reveal-caller");
        caller_wire_launch(&mut desktop, caller_session, &marker).await;
        let mut caller = caller_peer(&config, captured_caller(&marker, &config).await, false).await;
        let open = |line, column| api::EditorOpenRequest {
            path: file_rpc::FilePath::Utf8(path.to_str().unwrap().into()),
            line,
            column,
        };
        let Reply::Ok(first) = caller
            .call::<api::OpenEditorFile>(&open(Some(7), None))
            .await
        else {
            panic!("the authenticated caller could not create an Editor");
        };
        let first = api::OpenEditorFile::decode_output(first).unwrap();
        assert!(first.created);

        let subscription = 51;
        let Reply::Ok(subscribed) = desktop
            .call::<doc::Subscribe>(&doc::DocumentSubscriptionRequest { subscription })
            .await
        else {
            panic!("a later desktop must receive the current Editor reveal");
        };
        let subscribed = reveal_document_value(
            doc::Subscribe::decode_output(subscribed).unwrap(),
            &config,
            &mut desktop,
        )
        .await;
        let initial = subscribed.snapshot.editor_reveals[&first.panel];
        assert_eq!((initial.line, initial.column, initial.seq), (7, None, 1));

        let Reply::Ok(second) = caller
            .call::<api::OpenEditorFile>(&open(Some(7), Some(3)))
            .await
        else {
            panic!("the authenticated caller could not reuse its Editor");
        };
        let second = api::OpenEditorFile::decode_output(second).unwrap();
        assert!(!second.created);
        assert_eq!(second.panel, first.panel);

        let mut cursor = 0;
        let reveal = loop {
            let Reply::Ok(value) = desktop
                .call::<doc::Poll>(&doc::DocumentPollRequest {
                    subscription,
                    after: cursor,
                })
                .await
            else {
                panic!("the live desktop lost its document feed");
            };
            let polled = doc::Poll::decode_output(value).unwrap();
            cursor = polled.cursor;
            match polled.item {
                doc::DocumentFeedItem::Event(DocumentEvent::EditorReveal {
                    epoch: seen,
                    reveal,
                }) => {
                    assert_eq!(seen, epoch);
                    break reveal;
                }
                doc::DocumentFeedItem::Event(_) => {}
                _ => panic!("the live feed did not deliver the Editor reveal"),
            }
        };
        assert_eq!(reveal.panel, first.panel);
        assert_eq!(reveal.path, file_rpc::FilePath::Utf8("notes.ts".into()));
        assert_eq!((reveal.line, reveal.column, reveal.seq), (7, Some(3), 2));

        let Reply::Ok(resumed) = desktop
            .call::<doc::Resume>(&doc::DocumentResumeRequest {
                subscription: subscription + 1,
                epoch,
                after: subscribed.snapshot.sequence,
            })
            .await
        else {
            panic!("an admitted client must recover the latest reveal");
        };
        let resumed = reveal_document_value(
            doc::Resume::decode_output(resumed).unwrap(),
            &config,
            &mut desktop,
        )
        .await;
        let doc::DocumentResumeState::Changes(changes) = resumed.state else {
            unreachable!()
        };
        assert!(changes.changes.is_empty());
        assert_eq!(changes.sequence, subscribed.snapshot.sequence);
        assert_eq!(changes.editor_reveals[&first.panel], reveal.position());

        drop((caller, desktop));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
#[ignore = "gap: editor-session-external-active-and-open"]
fn authenticated_terminal_caller_can_read_the_existing_editor_and_reveal_its_line() {
    run(async {
        let (fixture, config) = config();
        fs::write(
            config.runtime.workspace().join("notes.ts"),
            "// first\n".repeat(8),
        )
        .unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        grant(&trust).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut desktop = ScreenPeer::open(&config, Some(93), false).await;
        create_caller_panels(&mut desktop, &epoch, &["caller"]).await;
        let editor = PanelId::new("editor-fixture").unwrap();
        let path = file_rpc::FilePath::Utf8("notes.ts".into());
        let created = panel_change(
            &mut desktop,
            &epoch,
            2,
            1,
            Batch {
                operations: vec![Operation::CreatePanel {
                    id: editor.clone(),
                    panel: Panel {
                        kind: PanelKind::Editor,
                        title: "notes.ts".into(),
                        canvas: None,
                        worktree: None,
                        fields: [("filePath".into(), serde_json::to_value(&path).unwrap())].into(),
                    },
                    target: PlacementTarget::Tab {
                        stack: DockId::new("main").unwrap(),
                        index: 1,
                    },
                }],
                discard: Default::default(),
            },
        )
        .await;
        assert!(matches!(created, DocumentRpcResult::Value(_)));

        let Reply::Ok(head) = desktop
            .call::<file_rpc::OpenText>(&file_rpc::text::Open { path: path.clone() })
            .await
        else {
            panic!("native Editor file did not open")
        };
        assert!(!file_rpc::OpenText::decode_output(head).unwrap().dirty);
        let session = session_catalog(&mut desktop)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel.as_str() == "caller")
            .unwrap()
            .id;
        let marker = fixture.root().join("editor-api-caller");
        caller_wire_launch(&mut desktop, session, &marker).await;
        let mut caller = caller_peer(&config, captured_caller(&marker, &config).await, false).await;
        let Reply::Ok(resolved) = panel_get(
            &mut caller,
            &api::PanelRequest {
                target: Some(editor.as_str().into()),
                kind: Some(PanelKind::Editor),
            },
        )
        .await
        else {
            panic!("authenticated caller must resolve the existing Editor panel")
        };
        let resolution = api::Panel::decode_output(resolved).unwrap().resolution;
        assert!(
            matches!(resolution, api::PanelResolution::Resolved { panel, .. } if panel.id == editor)
        );

        let active = call_raw(&mut caller, "editor.active", json!({})).await;
        let opened = call_raw(
            &mut caller,
            "editor.openFile",
            json!({"path": "notes.ts", "line": 7}),
        )
        .await;
        let missing = call_raw(
            &mut caller,
            "editor.openFile",
            json!({"path": "missing.ts"}),
        )
        .await;
        let directory = call_raw(&mut caller, "editor.openFile", json!({"path": "."})).await;
        let Reply::Ok(snapshot) = desktop
            .call::<cate_protocol::document_rpc::Snapshot>(&())
            .await
        else {
            panic!("desktop must retain its admitted document")
        };
        let DocumentRpcResult::Value(snapshot) =
            cate_protocol::document_rpc::Snapshot::decode_output(snapshot).unwrap()
        else {
            panic!("expected the authoritative layout")
        };
        assert_eq!(snapshot.document.panels.len(), 2);
        assert_eq!(
            snapshot.document.panels[&editor].editor_file_path(),
            Some(path)
        );
        drop((caller, desktop));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(
            matches!(&active, Reply::Ok(value) if value["panelId"] == editor.as_str() && value["dirty"] == false)
                && matches!(&opened, Reply::Ok(value) if value["panelId"] == editor.as_str())
                && matches!(&missing, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest || error.code == RpcErrorCode::Gone)
                && matches!(&directory, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest),
            "external Editor calls should resolve the original panel and reject invalid paths. Active {active:?}, open {opened:?}, missing {missing:?}, directory {directory:?}"
        );
    });
}
