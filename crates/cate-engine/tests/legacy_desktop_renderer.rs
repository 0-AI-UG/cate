#![cfg(unix)]

use cate_client::DocumentConnectionState;
use cate_desktop::LocalDocumentSession;
use cate_engine::EngineConfig;
use cate_model::{
    Batch, CanvasId, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
    WindowId,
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
