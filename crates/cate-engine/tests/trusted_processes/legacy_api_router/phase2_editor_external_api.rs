use super::*;
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget};
use cate_protocol::{DocumentRpcResult, file_rpc};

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
