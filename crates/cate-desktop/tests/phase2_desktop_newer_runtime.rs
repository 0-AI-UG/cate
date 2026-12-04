#![cfg(unix)]

use cate_client::{DocumentConnectionState, ReconnectState, TrustState, runtime_release_is_older};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, Compatibility};
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, path::Path, process::Command, time::Duration};

#[tokio::test]
async fn a_compatible_newer_runtime_stays_editable_and_is_ineligible_for_a_downgrade() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().join("p");
        let home = run.root().join("h");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&home).unwrap();
        let paths =
            WorkspacePaths::new(&workspace, &DataPaths::new(&run.root().join("d")).unwrap())
                .unwrap();
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a fixture engine");
        let mut engine = FixtureProcess::spawn(
            Command::new(engine)
                .env_clear()
                .current_dir(run.root())
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .args(["--shell", "/bin/sh", "--shell-home"])
                .arg(&home)
                .env("HOME", home),
        )
        .unwrap();
        assert_eq!(
            engine.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );

        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("newer-runtime-fixture").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![181],
                name: "Compatible runtime fixture".into(),
                features: vec![],
            },
        );
        client.enable_trust().unwrap();
        while client.session().core().state() != DocumentConnectionState::Live
            || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
        {
            client.step().await.unwrap();
        }
        client.decide_trust(true).unwrap();
        while !matches!(client.state(), ReconnectState::Live { .. })
            || !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != TrustState::Trusted
        {
            client.step().await.unwrap();
        }
        let peer = client.session().peer_version().unwrap().clone();
        let mut target = peer.clone();
        target.product = "2.0.4".into();
        assert_ne!(peer.product, target.product);
        assert_eq!(
            peer.compatibility_with(&target),
            Some(Compatibility::Compatible)
        );
        let ReconnectState::Live { attempt } = client.state() else {
            unreachable!()
        };
        assert!(!runtime_release_is_older(&peer, &target));

        target.product = "999.0.0".into();
        assert!(runtime_release_is_older(&peer, &target));

        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();
        let panel = PanelId::new("editable-with-newer-runtime").unwrap();
        client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Surface,
                        title: "Editable workspace".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("newer-runtime-main").unwrap(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        loop {
            let confirmed = client.session().core().projection().unwrap().confirmed();
            assert_eq!(confirmed.epoch, epoch);
            if let Some(record) = confirmed.document.panels.get(&panel) {
                assert_eq!(record.title, "Editable workspace");
                break;
            }
            client.step().await.unwrap();
        }
        assert_eq!(client.session().peer_version(), Some(&peer));
        assert_eq!(client.state(), ReconnectState::Live { attempt });
    })
    .await
    .expect("the compatible runtime must remain live while confirming an edit");
}
