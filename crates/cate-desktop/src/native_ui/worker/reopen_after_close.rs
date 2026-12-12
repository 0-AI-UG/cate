//! Closing a workspace stops its runtime two seconds later by default, so
//! opening it again soon can meet a runtime that is about to go, on its way
//! out or gone.

use super::{phase2_desktop_app_opening::open_after_trust, *};
use cate_model::{DockId, Operation, Panel, PlacementTarget, WindowId};

/// Waits between closing and reopening, around the two-second stop.
const PAUSES: [u64; 5] = [0, 1_900, 1_990, 2_010, 2_200];

async fn add_panel(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    round: usize,
) -> PanelId {
    let stack = DockId::new("reopen-stack").unwrap();
    let id = PanelId::new(format!("reopen-{round}")).unwrap();
    let epoch = {
        let shown = snapshots
            .wait_for(|state| {
                matches!(&state.screen,
                    Screen::Workspace { document: Some(document), .. } if document.layout.is_some())
            })
            .await
            .unwrap();
        let Screen::Workspace {
            document: Some(document),
            ..
        } = &shown.screen
        else {
            unreachable!()
        };
        document.layout.as_ref().unwrap().epoch.clone()
    };
    let target = if round == 0 {
        PlacementTarget::Window {
            window: WindowId::main(),
            stack,
        }
    } else {
        PlacementTarget::Tab { stack, index: 0 }
    };
    let panel = Panel {
        kind: PanelKind::Terminal,
        title: id.as_str().into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    };
    let operation = Operation::CreatePanel {
        id: id.clone(),
        panel,
        target,
    };
    requests
        .send(Request::DockLayout {
            folder: folder.clone(),
            epoch,
            operation: Box::new(operation),
        })
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        snapshots.wait_for(|state| {
            matches!(&state.screen,
                Screen::Workspace { document: Some(document), .. }
                    if document.document.panels.contains_key(&id))
        }),
    )
    .await
    .expect("the runtime did not accept a new panel")
    .unwrap();
    id
}

#[tokio::test]
async fn a_workspace_reopened_right_after_closing_is_connected_and_intact() {
    tokio::time::timeout(Duration::from_secs(60), Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let folder = DesktopWorkspace::Local(project.clone());
        let mut device = fixture_device(fixture.root(), fixture.root().join("d")).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_drafts, drafts) = watch::channel(EditorDrafts::new());
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming, demanded_canvas, presence_input: watch::channel(None).1, drafts,
            editor_generation: 0, ssh_launcher: fixture.root().join("unused-ssh"),
            ssh_helper: std::env::current_exe().unwrap(), ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None, ssh_releases: None, exports: None, updates, closing,
            quit_blockers: Default::default(),
        };
        let actions = async {
            snapshots.wait_for(|state| matches!(state.screen, Screen::Welcome)).await.unwrap();
            open_after_trust(&requests, &mut snapshots, project.clone(), None, true).await;
            let mut panels = Vec::new();
            for (round, pause) in PAUSES.into_iter().enumerate() {
                let added = add_panel(&requests, &mut snapshots, &folder, round).await;
                panels.push(added);

                requests.send(Request::CloseWorkspaces { closing: vec![folder.clone()], next: None }).await.unwrap();
                tokio::time::timeout(Duration::from_secs(5), snapshots.wait_for(|state|
                    matches!(state.screen, Screen::Welcome) && state.history.listed.is_empty()))
                    .await.expect("the closed workspace still shows").unwrap();
                tokio::time::sleep(Duration::from_millis(pause)).await;

                requests.send(Request::Open(project.clone())).await.unwrap();
                let reopened = tokio::time::timeout(Duration::from_secs(10), snapshots.wait_for(|state| matches!(&state.screen,
                    Screen::Workspace { folder: shown, connection_problem: None, document: Some(document), .. }
                        if *shown == folder && document.layout.is_some()
                            && panels.iter().all(|panel| document.document.panels.contains_key(panel))
                ))).await.map(|shown| drop(shown.unwrap()));
                if reopened.is_err() {
                    let state = snapshots.borrow();
                    panic!("reopening after {pause} ms did not settle; notice {:?}", state.notice);
                }
            }
            // The last one accepts an edit, so its runtime really runs.
            add_panel(&requests, &mut snapshots, &folder, PAUSES.len()).await;
            shutdown.send_replace(true);
        };
        let (finished, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        finished.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
    })).await.expect("close and reopen deadline");
}
