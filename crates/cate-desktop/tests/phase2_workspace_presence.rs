#![cfg(unix)]

use cate_client::{DocumentConnectionState, PresenceView, TrustState};
use cate_desktop::LocalDocumentSession;
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, presence_rpc::Attention};
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command, time::Duration};

struct Workspace {
    _root: TestRun,
    paths: WorkspacePaths,
    engine: FixtureProcess,
}

impl Workspace {
    async fn start() -> Self {
        let root = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = root.root().join("project");
        fs::create_dir(&folder).unwrap();
        let paths =
            WorkspacePaths::new(&folder, &DataPaths::new(&root.root().join("d")).unwrap()).unwrap();
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a test engine");
        let mut engine = FixtureProcess::spawn(
            Command::new(engine)
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .current_dir(root.root()),
        )
        .unwrap();
        assert_eq!(
            engine.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        Self {
            _root: root,
            paths,
            engine,
        }
    }

    async fn attach(&self, name: &str, key: u8) -> LocalDocumentSession {
        let mut client = LocalDocumentSession::new(ClientId::new(name).unwrap());
        client.enable_trust().unwrap();
        client.enable_presence().unwrap();
        client
            .connect(
                &self.paths.socket(),
                ClientDeclaration {
                    public_key: vec![key],
                    name: name.into(),
                    features: vec![],
                },
            )
            .await
            .unwrap();
        while client.core().state() != DocumentConnectionState::Live
            || client.trust().unwrap().state() != TrustState::AwaitingDecision
        {
            client.step().await.unwrap();
        }
        client.decide_trust(true).unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        client
    }

    async fn stop(mut self) {
        let pid = Pid::from_raw(self.engine.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        assert!(self.engine.wait().await.unwrap().success());
    }
}

async fn add_and_focus(client: &mut LocalDocumentSession, id: &PanelId) {
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: PanelKind::Surface,
                    title: id.as_str().into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("initial-stack").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
    while !client
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document
        .panels
        .contains_key(id)
    {
        client.step().await.unwrap();
    }
    client
        .publish_presence(
            PresenceView {
                viewed: [id.clone()].into(),
                focused: Some(id.clone()),
                attention: Attention::Active,
            },
            true,
        )
        .unwrap();
}

async fn observe_focus(client: &mut LocalDocumentSession, id: &PanelId) {
    loop {
        let state = client.presence().unwrap().projection().snapshot();
        if state.is_some_and(|snapshot| {
            snapshot.entries.iter().any(|entry| {
                entry.connection == snapshot.connection && entry.focused.as_ref() == Some(id)
            })
        }) {
            break;
        }
        client.step().await.unwrap();
    }
}

#[tokio::test]
async fn two_workspace_attachments_keep_document_and_presence_local_and_retire_independently() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let left_workspace = Workspace::start().await;
        let right_workspace = Workspace::start().await;
        let mut left = left_workspace.attach("left-workspace", 7).await;
        let mut right = right_workspace.attach("right-workspace", 8).await;
        let left_panel = PanelId::new("left-panel").unwrap();
        let right_panel = PanelId::new("right-panel").unwrap();
        add_and_focus(&mut left, &left_panel).await;
        add_and_focus(&mut right, &right_panel).await;
        observe_focus(&mut left, &left_panel).await;
        observe_focus(&mut right, &right_panel).await;
        let left_snapshot = left.core().projection().unwrap().confirmed();
        let right_snapshot = right.core().projection().unwrap().confirmed();
        assert_eq!(
            left_snapshot.document.panels.keys().collect::<Vec<_>>(),
            [&left_panel]
        );
        assert_eq!(
            right_snapshot.document.panels.keys().collect::<Vec<_>>(),
            [&right_panel]
        );
        assert_ne!(left_snapshot.epoch, right_snapshot.epoch);
        assert_eq!(
            right
                .presence()
                .unwrap()
                .projection()
                .snapshot()
                .unwrap()
                .entries
                .len(),
            1
        );

        left.disconnect();
        assert_eq!(left.core().state(), DocumentConnectionState::Disconnected);
        assert!(left.presence().unwrap().projection().snapshot().is_none());
        left_workspace.stop().await;
        right
            .submit(Batch {
                operations: vec![Operation::SetTitle {
                    id: right_panel.clone(),
                    title: "still open".into(),
                }],
                discard: Default::default(),
            })
            .unwrap();
        while right
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .document
            .panels[&right_panel]
            .title
            != "still open"
        {
            right.step().await.unwrap();
        }
        observe_focus(&mut right, &right_panel).await;
        right.disconnect();
        right_workspace.stop().await;
    })
    .await
    .expect("isolated workspace attachments must synchronize and retire");
}
