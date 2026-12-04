#![cfg(target_os = "macos")]

use cate_engine::EngineConfig;
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, Relation, RelationId, RelationKind, Side, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcMethod, VersionInfo,
    document_rpc::{Apply, DocumentRpcResult, Snapshot},
    runtime_rpc::{SetWorkspaceSetting, WorkspaceSettingChange, WorkspaceSettingsFeed},
    trust_rpc::TrustChange,
};
use cate_transport::{
    Frame, FrameReader, FrameWriter, LocalClientStream, NegotiatedConnection, connect_local,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite};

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

    let context_witness = env::var_os("CATE_NATIVE_RELATION_MODE_CONTROL_DIR").map(PathBuf::from);
    if let Some(control) = &context_witness {
        fs::write(
            control.join("socket"),
            config.runtime.socket().to_str().unwrap(),
        )
        .unwrap();
    }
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
        let mut record = panel(kind, title);
        if id == "sender" && context_witness.is_some() {
            record
                .fields
                .insert("relationContextMode".into(), serde_json::json!("always"));
        }
        let x = if context_witness.is_some() {
            match id {
                "receiver" => 420.0,
                "browser" => 800.0,
                _ => x,
            }
        } else {
            x
        };
        operations.push(Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: record,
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
    let flows = [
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
    ];
    let context = [(
        "sender",
        "receiver",
        RelationKind::Trigger,
        "Shared first",
        Side::Right,
        Side::Left,
    )];
    for &(from, to, kind, label, from_side, to_side) in if context_witness.is_some() {
        context.as_slice()
    } else {
        flows.as_slice()
    } {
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
    let (mut reader, mut writer) = connect(&config.runtime.socket()).await.into_parts();
    let DocumentRpcResult::Value(ack) = call::<Apply>(&mut reader, &mut writer, 1, &request).await
    else {
        panic!("runtime refused the relation scene");
    };
    assert_eq!(ack.sequence, 1);
    if env::var("CATE_NATIVE_HIDE_DECLARED_RELATIONS").as_deref() == Ok("1") {
        let change = WorkspaceSettingChange {
            key: "panelRelationsEnabled".into(),
            value: serde_json::json!(false),
        };
        let reply = call::<SetWorkspaceSetting>(&mut reader, &mut writer, 2, &change).await;
        let WorkspaceSettingsFeed::Change { patch, .. } = reply else {
            panic!("expected a workspace setting change");
        };
        assert_eq!(patch.len(), 1);
        assert_eq!(patch["panelRelationsEnabled"], false);
    }
    drop((reader, writer));
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "fixture peer updates the prompt context mode during native capture"]
async fn set_fixture_sender_context_mode() {
    let control = PathBuf::from(env::var_os("CATE_NATIVE_RELATION_MODE_CONTROL_DIR").unwrap());
    let socket = PathBuf::from(fs::read_to_string(control.join("socket")).unwrap());
    let mode = env::var("CATE_TEST_RELATION_SENDER_CONTEXT_MODE").unwrap();
    assert!(matches!(mode.as_str(), "off" | "always"));
    let (mut reader, mut writer) = connect(&socket).await.into_parts();
    let DocumentRpcResult::Value(before) = call::<Snapshot>(&mut reader, &mut writer, 1, &()).await
    else {
        panic!("private relation document is unavailable");
    };
    let id = PanelId::new("sender").unwrap();
    assert_eq!(before.document.relations.len(), 1);
    let mut panel = before.document.panels[&id].clone();
    assert_eq!(panel.kind, PanelKind::Terminal);
    let previous = panel
        .fields
        .insert("relationContextMode".into(), serde_json::json!(mode));
    assert_eq!(
        previous,
        Some(serde_json::json!(if mode == "off" {
            "always"
        } else {
            "off"
        }))
    );
    let request = DocumentMutation {
        epoch: before.epoch,
        base_sequence: before.sequence,
        key: OperationKey {
            client: ClientId::new("relation-flow-context-peer").unwrap(),
            counter: u64::from(mode == "always") + 1,
        },
        batch: Batch {
            operations: vec![Operation::ReplacePanel {
                id: id.clone(),
                panel,
            }],
            discard: Default::default(),
        },
    };
    let DocumentRpcResult::Value(ack) = call::<Apply>(&mut reader, &mut writer, 2, &request).await
    else {
        panic!("native relation context mode was not accepted");
    };
    let DocumentRpcResult::Value(after) = call::<Snapshot>(&mut reader, &mut writer, 3, &()).await
    else {
        panic!("private relation document is unavailable after the change");
    };
    assert_eq!(ack.sequence, before.sequence + 1);
    assert_eq!(after.sequence, ack.sequence);
    assert_eq!(
        after.document.panels[&id].fields["relationContextMode"],
        mode
    );
    assert_eq!(after.document.canvases, before.document.canvases);
    assert_eq!(after.document.relations, before.document.relations);
}

async fn connect(socket: &Path) -> NegotiatedConnection<LocalClientStream> {
    NegotiatedConnection::connect_client(
        connect_local(socket).await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![1],
            name: "Native relationship colors fixture".into(),
            features: vec!["canvas".into()],
        },
        tokio::time::Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap()
}

async fn call<M: RpcMethod>(
    reader: &mut FrameReader<impl AsyncRead + Unpin>,
    writer: &mut FrameWriter<impl AsyncWrite + Unpin>,
    id: u64,
    request: &M::Params,
) -> M::Output {
    writer
        .enqueue(&Frame::Control(M::request(id, request).unwrap()))
        .unwrap();
    writer.flush().await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), reader.next_frame())
        .await
        .unwrap()
        .unwrap();
    let Some(Frame::Control(Message::Response {
        id: observed,
        reply: Reply::Ok(value),
    })) = reply
    else {
        panic!("unexpected fixture mutation response: {reply:?}");
    };
    assert_eq!(id, observed);
    M::decode_output(value).unwrap()
}
