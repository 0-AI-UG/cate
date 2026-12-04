#![cfg(unix)]

use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_engine::EngineConfig;
use cate_model::{
    Batch, CanvasId, ClientId, DockId, FilePath, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, WindowId,
};
use cate_protocol::{ClientDeclaration, trust_rpc::TrustChange};
use cate_test_support::TestRun;
use std::{collections::BTreeMap, fs, path::Path, time::Duration};
use tokio::{sync::oneshot, time::timeout};

async fn featureless_desktop(config: &EngineConfig, name: &str, key: u8) -> LocalDocumentSession {
    let mut session = LocalDocumentSession::new(ClientId::new(name).unwrap());
    session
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
    while session.core().state() != DocumentConnectionState::Live {
        session.step().await.unwrap();
    }
    session
}

#[tokio::test]
#[ignore = "fixture producer for the signed panel renderer probe"]
async fn seed_native_desktop_canvas_fixture() {
    timeout(Duration::from_secs(10), async {
        let root =
            std::path::PathBuf::from(std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_ROOT").unwrap());
        let workspace = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_DESKTOP_FIXTURE_WORKSPACE").unwrap(),
        );
        assert_eq!(workspace.parent(), Some(root.as_path()));
        fs::create_dir(&workspace).unwrap();
        let file = "render-probe.txt";
        fs::write(workspace.join(file), "CATE NATIVE RENDER PROBE\n").unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let canvas = CanvasId::new("render-canvas").unwrap();
        let mut operations = vec![Operation::CreatePanel {
            id: PanelId::new("render-owner").unwrap(),
            panel: Panel {
                kind: PanelKind::Canvas,
                title: "Renderer Canvas".into(),
                canvas: Some(canvas.clone()),
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("render-main-stack").unwrap(),
            },
        }];
        for (index, (id, kind, title)) in [
            ("terminal", PanelKind::Terminal, "Rendered Terminal"),
            ("editor", PanelKind::Editor, "Rendered Editor"),
            ("browser", PanelKind::Browser, "Rendered Browser"),
            ("review", PanelKind::Review, "Rendered Review"),
            ("surface", PanelKind::Surface, "Rendered Surface"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut fields = BTreeMap::new();
            if kind == PanelKind::Editor {
                fields.insert(
                    "filePath".into(),
                    serde_json::to_value(FilePath::Utf8(file.into())).unwrap(),
                );
            }
            operations.push(Operation::CreatePanel {
                id: PanelId::new(id).unwrap(),
                panel: Panel {
                    kind,
                    title: title.into(),
                    canvas: None,
                    worktree: None,
                    fields,
                },
                target: PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: NodeId::new(format!("{id}-node")).unwrap(),
                    stack: DockId::new(format!("{id}-stack")).unwrap(),
                    rect: Rect {
                        x: (index % 3) as f64 * 390.0,
                        y: (index / 3) as f64 * 290.0,
                        width: 360.0,
                        height: 260.0,
                    },
                },
            });
        }
        let mut seed = featureless_desktop(&config, "native-renderer-seed", 8).await;
        seed.submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
        while seed.core().projection().unwrap().confirmed().sequence == 0 {
            seed.step().await.unwrap();
            assert!(seed.core().issue().is_none(), "{:?}", seed.core().issue());
        }
        drop(seed);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("signed renderer seed durability deadline");
}

#[tokio::test]
async fn featureless_desktop_receives_each_panel_kind_in_the_initial_document() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let panels = [
            ("terminal", PanelKind::Terminal),
            ("editor", PanelKind::Editor),
            ("browser", PanelKind::Browser),
            ("review", PanelKind::Review),
            ("surface", PanelKind::Surface),
            ("canvas", PanelKind::Canvas),
        ];
        let stack = DockId::new("main").unwrap();
        let mut seed = featureless_desktop(&config, "seed", 1).await;
        seed.submit(Batch {
            operations: panels
                .into_iter()
                .enumerate()
                .map(|(index, (name, kind))| Operation::CreatePanel {
                    id: PanelId::new(name).unwrap(),
                    panel: Panel {
                        kind,
                        title: format!("A {name}"),
                        canvas: (kind == PanelKind::Canvas).then(|| CanvasId::new(name).unwrap()),
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: if index == 0 {
                        PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: stack.clone(),
                        }
                    } else {
                        PlacementTarget::Tab {
                            stack: stack.clone(),
                            index,
                        }
                    },
                })
                .collect(),
            discard: Default::default(),
        })
        .unwrap();
        while seed.core().projection().unwrap().confirmed().sequence == 0 {
            seed.step().await.unwrap();
            assert!(seed.core().issue().is_none(), "{:?}", seed.core().issue());
        }
        let desktop = featureless_desktop(&config, "desktop", 2).await;
        let confirmed = desktop.core().projection().unwrap().confirmed();
        assert_eq!(confirmed.sequence, 1);
        assert_eq!(confirmed.document.panels.len(), panels.len());
        for (name, kind) in panels {
            let panel = &confirmed.document.panels[&PanelId::new(name).unwrap()];
            assert_eq!(panel.kind, kind);
            assert_eq!(panel.title, format!("A {name}"));
        }

        drop((desktop, seed));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("desktop document synchronization deadline");
}
