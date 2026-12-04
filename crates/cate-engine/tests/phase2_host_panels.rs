#![cfg(unix)]

use cate_engine::EngineConfig;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, Message, OperationKey, Reply, RpcErrorCode, VersionInfo,
    document_rpc,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{fs, path::Path, time::Duration};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout},
};

#[path = "phase2_host_panels/phase2_host.rs"]
mod phase2_host;

async fn workspace_runtime() -> (TestRun, EngineConfig, cate_engine::LocalRuntime) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    (fixture, config, runtime)
}

#[tokio::test]
async fn an_admitted_workspace_rejects_an_unknown_panel_type_without_creating_anything() {
    let (_fixture, config, runtime) = workspace_runtime().await;
    let document = runtime.document_handle().clone();
    let before = document.snapshot().await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let connection = NegotiatedConnection::connect_client(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![93],
            name: "host panel fixture".into(),
            features: vec![],
        },
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (mut reader, mut writer) = connection.into_parts();
    let panel = PanelId::new("new-terminal").unwrap();
    let known = serde_json::to_value(DocumentMutation {
        epoch: before.epoch.clone(),
        base_sequence: before.sequence,
        key: OperationKey {
            client: ClientId::new("host-panel-fixture").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Known terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main-stack").unwrap(),
                },
            }],
            discard: Default::default(),
        },
    })
    .unwrap();
    let mut unknown = known.clone();
    let kind = &mut unknown["batch"]["operations"][0]["panel"]["kind"];
    assert_eq!(*kind, "terminal");
    *kind = "unknown-panel".into();

    for (id, params) in [(1, unknown), (2, known)] {
        writer
            .enqueue(&Frame::Control(Message::Request {
                id,
                method: document_rpc::APPLY.into(),
                params,
            }))
            .unwrap();
        writer.flush().await.unwrap();
        let reply = timeout(Duration::from_secs(3), reader.next_frame())
            .await
            .unwrap()
            .unwrap();
        let Some(Frame::Control(Message::Response {
            id: reply_id,
            reply,
        })) = reply
        else {
            panic!("missing panel-create response");
        };
        assert_eq!(reply_id, id);
        let snapshot = document.snapshot().await.unwrap();
        if id == 1 {
            assert!(
                matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest)
            );
            assert_eq!(snapshot.document, before.document);
            assert_eq!(snapshot.sequence, before.sequence);
        } else {
            assert!(matches!(reply, Reply::Ok(_)));
            assert_eq!(snapshot.sequence, before.sequence + 1);
            assert_eq!(snapshot.document.panels[&panel].kind, PanelKind::Terminal);
        }
    }

    drop((reader, writer));
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn moving_a_canvas_panel_after_its_owner_removes_the_empty_node() {
    use cate_model::{CanvasId, NodeId, Placement, Rect};

    let (_fixture, _config, runtime) = workspace_runtime().await;
    let document = runtime.document_handle();
    let before = document.snapshot().await.unwrap();
    let stack = DockId::new("primary").unwrap();
    let canvas = CanvasId::new("canvas").unwrap();
    let node = NodeId::new("only-node").unwrap();
    let owner = PanelId::new("canvas-owner").unwrap();
    let child = PanelId::new("moved-terminal").unwrap();
    let create = |id: PanelId, kind, canvas, target| Operation::CreatePanel {
        panel: Panel {
            kind,
            title: id.as_str().into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        },
        id,
        target,
    };
    let mutation = |counter, operations| DocumentMutation {
        epoch: before.epoch.clone(),
        base_sequence: before.sequence + counter - 1,
        key: OperationKey {
            client: ClientId::new("host-panel-fixture").unwrap(),
            counter,
        },
        batch: Batch {
            operations,
            discard: Default::default(),
        },
    };
    document
        .apply(mutation(
            1,
            vec![
                create(
                    owner.clone(),
                    PanelKind::Canvas,
                    Some(canvas.clone()),
                    PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: stack.clone(),
                    },
                ),
                create(
                    PanelId::new("unrelated-tab").unwrap(),
                    PanelKind::Editor,
                    None,
                    PlacementTarget::Tab {
                        stack: stack.clone(),
                        index: 1,
                    },
                ),
                create(
                    child.clone(),
                    PanelKind::Terminal,
                    None,
                    PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: node.clone(),
                        stack: DockId::new("canvas-terminal").unwrap(),
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 400.0,
                            height: 300.0,
                        },
                    },
                ),
            ],
        ))
        .await
        .unwrap();
    let placed = document.snapshot().await.unwrap();
    assert!(matches!(placed.document.placements().unwrap()[&child],
        Placement::Canvas { node: ref placed_node, .. } if placed_node == &node));

    document
        .apply(mutation(
            2,
            vec![Operation::MovePanel {
                id: child.clone(),
                target: PlacementTarget::Tab {
                    stack: stack.clone(),
                    index: 1,
                },
            }],
        ))
        .await
        .unwrap();
    assert_eq!(document.flush().await.unwrap(), before.sequence + 2);
    let moved = document.snapshot().await.unwrap();
    assert!(!moved.document.canvases[&canvas].nodes.contains_key(&node));
    let placements = moved.document.placements().unwrap();
    for (index, panel) in [owner, child, PanelId::new("unrelated-tab").unwrap()]
        .iter()
        .enumerate()
    {
        assert_eq!(
            placements[panel],
            Placement::Window {
                window: WindowId::main(),
                stack: stack.clone(),
                index
            }
        );
    }
    runtime.serve(async {}).await.unwrap();
}
