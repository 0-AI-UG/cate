use super::{RelationChange, RelationWrites, editable_epoch};
use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, Relation, RelationId, RelationKind, WindowId,
};
use cate_protocol::ClientDeclaration;
use cate_test_support::{FixtureProcess, TestRun};
use std::{fs, path::Path, process::Command, time::Duration};
use tokio::sync::oneshot;

#[test]
fn relation_roles_exclude_canvas_and_surface_panel_types() {
    for kind in [PanelKind::Canvas, PanelKind::Surface] {
        assert!(!kind.takes_part_in_relations(), "{kind:?}");
    }
    for kind in [
        PanelKind::Terminal,
        PanelKind::Browser,
        PanelKind::Editor,
        PanelKind::Review,
    ] {
        assert!(kind.takes_part_in_relations(), "{kind:?}");
    }
}

#[tokio::test]
async fn desktop_relation_edits_refuse_canvas_and_surface_in_both_directions() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = run.root().join("work");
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
            LocalDocumentSession::new(ClientId::new("relation-client").unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![42],
                name: "Relation Fixture".into(),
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

        let canvas = CanvasId::new("canvas").unwrap();
        let [owner, terminal, browser, surface] =
            ["owner", "terminal", "browser", "surface"].map(|id| PanelId::new(id).unwrap());
        let create = |id: &PanelId, kind, canvas, target| Operation::CreatePanel {
            id: id.clone(),
            panel: Panel {
                kind,
                title: id.as_str().into(),
                canvas,
                worktree: None,
                fields: Default::default(),
            },
            target,
        };
        let mut operations = vec![create(
            &owner,
            PanelKind::Canvas,
            Some(canvas.clone()),
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        )];
        for (panel, kind, x) in [
            (&terminal, PanelKind::Terminal, 0.0),
            (&browser, PanelKind::Browser, 700.0),
            (&surface, PanelKind::Surface, 1400.0),
        ] {
            operations.push(create(
                panel,
                kind,
                None,
                PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: NodeId::new(panel.as_str()).unwrap(),
                    stack: DockId::new(panel.as_str()).unwrap(),
                    rect: Rect {
                        x,
                        y: 0.0,
                        width: 640.0,
                        height: 480.0,
                    },
                },
            ));
        }
        client
            .submit(Batch {
                operations,
                discard: Default::default(),
            })
            .unwrap();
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
        let before = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .clone();
        assert_eq!(before.document.panels.len(), 4);
        assert!(before.document.relations.is_empty());

        let id = RelationId::new("candidate").unwrap();
        let relation = |from: &PanelId, to: &PanelId| Relation {
            from: from.clone(),
            to: to.clone(),
            kind: RelationKind::Context,
            label: None,
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        let change = |replacement| RelationChange {
            epoch: epoch.clone(),
            canvas: canvas.clone(),
            id: id.clone(),
            expected: None,
            replacement: Some(replacement),
        };
        let mut writes = RelationWrites::default();
        for ineligible in [&owner, &surface] {
            for (from, to) in [(&terminal, ineligible), (ineligible, &terminal)] {
                let (reply, mut receipt) = oneshot::channel();
                writes.submit(Some(&mut client), change(relation(from, to)), reply);
                assert_eq!(
                    receipt.try_recv().unwrap(),
                    Err("Only Terminal, Files, Browser and Review panels can be related."),
                    "{} -> {}",
                    from.as_str(),
                    to.as_str(),
                );
                let projection = client.session().core().projection().unwrap();
                assert_eq!(projection.confirmed(), &before);
                assert_eq!(projection.visible(), &before.document);
                assert!(projection.pending().next().is_none());
            }
        }

        let relation = relation(&terminal, &browser);
        let (reply, mut receipt) = oneshot::channel();
        writes.submit(Some(&mut client), change(relation.clone()), reply);
        loop {
            client.step().await.unwrap();
            writes.reconcile(Some(&mut client));
            match receipt.try_recv() {
                Ok(result) => {
                    result.unwrap();
                    break;
                }
                Err(oneshot::error::TryRecvError::Empty) => continue,
                Err(error) => panic!("the relation edit lost its receipt: {error}"),
            }
        }
        let after = client.session().core().projection().unwrap().confirmed();
        assert_eq!(after.sequence, before.sequence + 1);
        assert_eq!(after.document.relations, [(id, relation)].into());
    })
    .await
    .expect("native relation edit fixture did not settle");
}
