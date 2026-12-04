use super::{edit_dock, editable_epoch};
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Axis, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::ClientDeclaration;
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, path::Path, process::Command, time::Duration};

#[tokio::test]
async fn renaming_a_docked_panel_confirms_only_its_title_through_the_native_layout_session() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().join("repo");
        fs::create_dir(&workspace).unwrap();
        let data = DataPaths::new(&run.root().join("d")).unwrap();
        let paths = WorkspacePaths::new(&workspace, &data).unwrap();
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
                .arg(run.root()),
        )
        .unwrap();
        assert_eq!(
            engine.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("dock-title-client").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![42],
                name: "Dock Title Fixture".into(),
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
        while editable_epoch(&client).is_none() {
            client.step().await.unwrap();
        }
        let epoch = editable_epoch(&client).unwrap().clone();
        let [first, second, third] = ["p1", "p2", "p3"].map(|id| PanelId::new(id).unwrap());
        let stack = DockId::new("s1").unwrap();
        for (id, target) in [
            (
                first.clone(),
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            ),
            (
                second.clone(),
                PlacementTarget::Tab {
                    stack: stack.clone(),
                    index: 1,
                },
            ),
            (
                third,
                PlacementTarget::Split {
                    stack,
                    new_stack: DockId::new("s2").unwrap(),
                    split: DockId::new("sp").unwrap(),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            ),
        ] {
            let title = format!("Panel {}", id.as_str());
            edit_dock(
                Some(&mut client),
                &epoch,
                Operation::CreatePanel {
                    id,
                    panel: Panel {
                        title,
                        kind: PanelKind::Surface,
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target,
                },
            )
            .unwrap();
        }
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .pending()
            .next()
            .is_some()
        {
            client.step().await.unwrap();
        }
        let initial = client.session().core().projection().unwrap().confirmed();
        assert_eq!(initial.document.panels[&first].title, "Panel p1");
        assert_eq!(initial.document.panels[&second].title, "Panel p2");
        assert_eq!(initial.document.panels.len(), 3);
        let mut expected = initial.document.clone();
        let initial_sequence = initial.sequence;
        expected.panels.get_mut(&first).unwrap().title = "Build".into();

        edit_dock(
            Some(&mut client),
            &epoch,
            Operation::SetTitle {
                id: first,
                title: "Build".into(),
            },
        )
        .unwrap();
        assert_eq!(
            *client.session().core().projection().unwrap().visible(),
            expected
        );
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .pending()
            .next()
            .is_some()
        {
            client.step().await.unwrap();
        }
        let confirmed = client.session().core().projection().unwrap().confirmed();
        assert_eq!(confirmed.sequence, initial_sequence + 1);
        assert_eq!(confirmed.document, expected);
    })
    .await
    .expect("native dock title fixture did not settle");
}
