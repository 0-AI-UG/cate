#![cfg(target_os = "macos")]

use cate_engine::EngineConfig;
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, Relation, RelationId, RelationKind, Side, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc::{Apply, DocumentRpcResult},
    runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange, WorkspaceSettingsFeed},
    trust_rpc::TrustChange,
};
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{env, fs, path::PathBuf, time::Duration};

#[tokio::test]
#[ignore = "fixture producer for the native relation flow probe"]
async fn seed_native_desktop_canvas_fixture() {
    let root = PathBuf::from(env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
    let workspace = PathBuf::from(env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap());
    let data = root.join("d");
    assert_eq!(workspace.parent(), Some(root.as_path()));
    assert!(!data.exists());
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &data).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();

    let canvas = CanvasId::new("fixture-canvas").unwrap();
    let panel = |kind, title: &str| Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    let mut operations = vec![Operation::CreatePanel {
        id: PanelId::new("relation-canvas").unwrap(),
        panel: Panel {
            canvas: Some(canvas.clone()),
            ..panel(PanelKind::Canvas, "Fixture Canvas")
        },
        target: PlacementTarget::Window {
            window: WindowId::main(),
            stack: DockId::new("main-stack").unwrap(),
        },
    }];
    for (id, kind, title, x, y) in [
        ("sender", PanelKind::Terminal, "Flow sender", 40.0, 40.0),
        ("browser", PanelKind::Browser, "Flow Browser", 420.0, 40.0),
        (
            "receiver",
            PanelKind::Terminal,
            "Flow receiver",
            800.0,
            40.0,
        ),
        (
            "alternate",
            PanelKind::Terminal,
            "Flow alternate",
            420.0,
            420.0,
        ),
        ("editor", PanelKind::Editor, "Flow Editor", 800.0, 420.0),
    ] {
        operations.push(Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: panel(kind, title),
            target: PlacementTarget::CanvasNode {
                canvas: canvas.clone(),
                node: NodeId::new(id).unwrap(),
                stack: DockId::new(id).unwrap(),
                rect: Rect {
                    x,
                    y,
                    width: 240.0,
                    height: 210.0,
                },
            },
        });
    }
    for (from, to, kind, label, from_side, to_side) in [
        (
            "sender",
            "browser",
            RelationKind::Use,
            "Shared first",
            Side::Right,
            Side::Left,
        ),
        (
            "browser",
            "receiver",
            RelationKind::Context,
            "Shared handoff",
            Side::Right,
            Side::Left,
        ),
        (
            "receiver",
            "editor",
            RelationKind::Context,
            "Receiver starts",
            Side::Bottom,
            Side::Top,
        ),
        (
            "alternate",
            "browser",
            RelationKind::Use,
            "Alternate starts",
            Side::Top,
            Side::Bottom,
        ),
    ] {
        operations.push(Operation::AddRelation {
            id: RelationId::new(format!("{from}-{to}")).unwrap(),
            relation: Relation {
                from: PanelId::new(from).unwrap(),
                to: PanelId::new(to).unwrap(),
                kind,
                label: Some(label.into()),
                from_side: Some(from_side),
                to_side: Some(to_side),
                waypoint: None,
            },
        });
    }
    let request = DocumentMutation {
        epoch: runtime.endpoint().epoch().clone(),
        base_sequence: 0,
        key: OperationKey {
            client: ClientId::new("relation-flow-fixture").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations,
            discard: Default::default(),
        },
    };
    let (stop, stopping) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(runtime.serve(async { stopping.await.unwrap() }));
    let connection = NegotiatedConnection::connect_client(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![1],
            name: "Native relationship colors fixture".into(),
            features: vec!["canvas".into()],
        },
        tokio::time::Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (mut reader, mut writer) = connection.into_parts();
    writer
        .enqueue(&Frame::Control(Apply::request(1, &request).unwrap()))
        .unwrap();
    writer.flush().await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), reader.next_frame())
        .await
        .unwrap()
        .unwrap();
    let Some(Frame::Control(Message::Response {
        id: 1,
        reply: Reply::Ok(value),
    })) = reply
    else {
        panic!("missing fixture mutation response: {reply:?}");
    };
    let DocumentRpcResult::Value(ack) = Apply::decode_output(value).unwrap() else {
        panic!("runtime refused the relation scene");
    };
    assert_eq!(ack.sequence, 1);
    if env::var("CATE_NATIVE_HIDE_DECLARED_RELATIONS").as_deref() == Ok("1") {
        let change = WorkspaceSettingChange {
            key: "panelRelationsEnabled".into(),
            value: serde_json::json!(false),
        };
        writer
            .enqueue(&Frame::Control(
                SetWorkspaceSetting::request(2, &change).unwrap(),
            ))
            .unwrap();
        writer.flush().await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), reader.next_frame())
            .await
            .unwrap()
            .unwrap();
        let Some(Frame::Control(Message::Response {
            id: 2,
            reply: Reply::Ok(value),
        })) = reply
        else {
            panic!("native workspace settings refused disabling relations: {reply:?}");
        };
        let WorkspaceSettingsFeed::Change { patch, .. } =
            SetWorkspaceSetting::decode_output(value).unwrap()
        else {
            panic!("expected a workspace setting change");
        };
        assert_eq!(patch.len(), 1);
        assert_eq!(patch["panelRelationsEnabled"], false);
    }
    drop((reader, writer));
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}
