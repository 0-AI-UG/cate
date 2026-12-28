//! Closing a workspace stops its runtime two seconds later by default, so
//! opening it again soon can meet a runtime that is about to go, on its way
//! out or gone.

use super::{phase2_desktop_app_opening::open_after_trust, *};
use cate_model::{Operation, Panel, PlacementTarget, WindowId};
use cate_transport::machine::{MachineTarget, SshTarget};
use std::os::unix::fs::PermissionsExt;

/// Waits between closing and reopening, around the two-second stop.
const PAUSES: [u64; 5] = [0, 1_900, 1_990, 2_010, 2_200];

async fn add_panel(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    round: usize,
) -> PanelId {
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
        PlacementTarget::window(WindowId::main())
    } else {
        PlacementTarget::Window {
            window: WindowId::main(),
            place: cate_model::WindowPlace::First,
        }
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

/// Closes `folder` and opens it again with `open` after each pause. Every
/// panel added before must show on a live connection each time.
async fn close_and_reopen(
    requests: &mpsc::Sender<Request>,
    snapshots: &mut watch::Receiver<Snapshot>,
    folder: &DesktopWorkspace,
    open: impl Fn() -> Request,
) {
    let mut panels = Vec::new();
    for (round, pause) in PAUSES.into_iter().enumerate() {
        panels.push(add_panel(requests, snapshots, folder, round).await);

        let close = Request::CloseWorkspaces {
            closing: vec![folder.clone()],
            next: None,
            remove: false,
        };
        requests.send(close).await.unwrap();
        let closed = snapshots.wait_for(|state| {
            // Its computer still lists it, so the row stays.
            matches!(state.screen, Screen::Welcome) && state.history.listed.contains(folder)
        });
        tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .expect("the closed workspace still shows")
            .unwrap();
        tokio::time::sleep(Duration::from_millis(pause)).await;

        requests.send(open()).await.unwrap();
        let reopened = snapshots.wait_for(|state| {
            matches!(&state.screen,
                Screen::Workspace { folder: shown, connection_problem: None, document: Some(document), .. }
                    if shown == folder && document.layout.is_some()
                        && panels.iter().all(|panel| document.document.panels.contains_key(panel)))
        });
        let reopened = tokio::time::timeout(Duration::from_secs(10), reopened)
            .await
            .map(|shown| drop(shown.unwrap()));
        if reopened.is_err() {
            let state = snapshots.borrow();
            let notice = &state.notice;
            panic!("reopening after {pause} ms did not settle; notice {notice:?}");
        }
    }
    // The last one accepts an edit, so its runtime really runs.
    add_panel(requests, snapshots, folder, PAUSES.len()).await;
}

async fn finish(mut device: cate_desktop::DesktopDevice) {
    for mut child in device.finish_exit().await.unwrap() {
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        child.wait().unwrap();
    }
}

#[tokio::test]
async fn a_workspace_reopened_right_after_closing_is_connected_and_intact() {
    tokio::time::timeout(
        Duration::from_secs(60),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("p");
            fs::create_dir(&project).unwrap();
            let project = project.canonicalize().unwrap();
            let folder = DesktopWorkspace::Local(project.clone());
            let device = fixture_device(fixture.root(), fixture.root().join("d")).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: fixture.root().join("unused-ssh"),
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompts: fixture.root().to_owned().into(),
                ssh_scope: None,
                ssh_releases: None,
                computer: Default::default(),
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = async {
                snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Welcome))
                    .await
                    .unwrap();
                open_after_trust(&requests, &mut snapshots, project.clone(), None, true).await;
                let open = || Request::Open(project.clone());
                close_and_reopen(&requests, &mut snapshots, &folder, open).await;
                shutdown.send_replace(true);
            };
            let (finished, ()) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
            finished.unwrap();
            finish(device).await;
        }),
    )
    .await
    .expect("close and reopen deadline");
}

/// The machine starts the runtime over SSH, so each open runs a new bridge
/// there that can meet the old runtime on its way out.
#[tokio::test]
async fn an_ssh_workspace_reopened_right_after_closing_is_connected_and_intact() {
    tokio::time::timeout(
        Duration::from_secs(90),
        Box::pin(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().canonicalize().unwrap();
            let project = root.join("p");
            fs::create_dir(&project).unwrap();
            // The machine is this one, with the fixture root as its home.
            let launcher = root.join("ssh");
            let script = r#"#!/bin/sh
for command; do :; done
exec /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="${0%/*}" /bin/sh -c "$command"
"#;
            fs::write(&launcher, script).unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
            let target: SshTarget = "fixture".parse().unwrap();
            let path = project.to_str().unwrap().to_owned();
            let folder = DesktopWorkspace::Remote {
                target: MachineTarget::Ssh(target.clone()),
                folder: path.clone(),
            };
            let device = fixture_device(&root, root.join("d")).await;
            let (requests, incoming) = mpsc::channel(8);
            let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
            let (_drafts, drafts) = watch::channel(EditorDrafts::new());
            let (updates, mut snapshots) = watch::channel(Snapshot::starting());
            let (shutdown, closing) = watch::channel(false);
            let mut owner = Owner {
                incoming,
                demanded_canvas,
                presence_input: watch::channel(None).1,
                drafts,
                editor_generation: 0,
                ssh_launcher: launcher,
                ssh_helper: std::env::current_exe().unwrap(),
                ssh_prompts: root.clone().into(),
                ssh_scope: None,
                ssh_releases: None,
                computer: Default::default(),
                exports: None,
                updates,
                closing,
                quit_blockers: Default::default(),
            };
            let actions = async {
                requests
                    .send(Request::OpenMachineFolder(target))
                    .await
                    .unwrap();
                let generation = snapshots
                    .wait_for(|state| {
                        state
                            .machine_folder
                            .as_ref()
                            .is_some_and(|shown| shown.listing.is_some())
                    })
                    .await
                    .unwrap()
                    .machine_folder
                    .as_ref()
                    .unwrap()
                    .generation;
                requests
                    .send(Request::MachineFolder(
                        generation,
                        MachineFolderAction::Open(path),
                    ))
                    .await
                    .unwrap();
                let request = {
                    let state = snapshots
                        .wait_for(|state| {
                            matches!(state.screen, Screen::Trust { .. }) || state.notice.is_some()
                        })
                        .await
                        .unwrap();
                    let Screen::Trust { request, .. } = &state.screen else {
                        panic!("could not open the SSH workspace: {:?}", state.notice);
                    };
                    *request
                };
                requests
                    .send(Request::AnswerTrust {
                        request,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                let open = || Request::OpenSaved(folder.clone());
                close_and_reopen(&requests, &mut snapshots, &folder, open).await;
                shutdown.send_replace(true);
            };
            let (finished, ()) = tokio::join!(
                Box::pin(owner.drive(device.workspaces())),
                Box::pin(actions)
            );
            finished.unwrap();
            finish(device).await;
        }),
    )
    .await
    .expect("close and reopen deadline");
}
