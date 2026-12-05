use super::{
    phase2_desktop_app_opening::{open_after_trust, start_fixture_runtime},
    *,
};
use cate_client::DocumentConnectionState;
use cate_desktop::{DesktopUiState, LocalDocumentSession};
use cate_model::{DockId, Operation, Panel, PanelKind, PlacementTarget, WindowId};
use rustix::process::{Pid, Signal, kill_process};

#[tokio::test]
async fn closing_the_window_worker_preserves_the_frame_and_replays_its_workspace_recovery() {
    let phase = std::cell::Cell::new("starting the private runtime");
    let exercise = async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("workspace");
        let data = fixture.root().join("d");
        let engines = fixture.root().join("engines");
        fs::create_dir(&project).unwrap();
        fs::create_dir(fixture.root().join("home")).unwrap();
        prepare_private_directory(&engines).unwrap();
        let mut runtime = start_fixture_runtime(fixture.root(), &project, &data).await;
        let (signer, _) = SigningKey::generate().unwrap();
        let config = || DesktopDeviceConfig {
            data_root: data.clone(),
            engine_root: engines.clone(),
            release_key: *signer.public_key(),
            client_name: "isolated native quit fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        };
        let mut device = DesktopDevice::open(config()).await.unwrap();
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
            ssh_launcher: "/usr/bin/ssh".into(),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };

        let expected = DesktopUiState {
            main_window_bounds: Some([192.0, 144.0, 1010.0, 710.0]),
            sidebar_width: Some(264.0),
            ..DesktopUiState::default()
        };
        let panel = PanelId::new("quit-test-panel").unwrap();
        let actions = async {
            phase.set("opening the workspace");
            open_after_trust(&requests, &mut snapshots, project.clone(), None, true).await;
            phase.set("saving the window frame");
            requests
                .send(Request::SaveUiState(expected.clone()))
                .await
                .unwrap();
            snapshots
                .wait_for(|state| state.ui_state.as_ref() == Some(&expected))
                .await
                .unwrap();
            phase.set("admitting an editable layout");
            let epoch = {
                let ready = snapshots.wait_for(|state| matches!(
                    &state.screen, Screen::Workspace { document: Some(canvas), .. } if canvas.layout.is_some()
                )).await.unwrap();
                let Screen::Workspace {
                    document: Some(canvas),
                    ..
                } = &ready.screen
                else {
                    unreachable!();
                };
                canvas.layout.as_ref().unwrap().epoch.clone()
            };
            phase.set("creating a panel through the native layout port");
            requests
                .send(Request::DockLayout {
                    folder: DesktopWorkspace::Local(project.canonicalize().unwrap()),
                    epoch: epoch.clone(),
                    operation: Box::new(Operation::CreatePanel {
                        id: panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Surface,
                            title: "Quit fixture panel".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("quit-test-stack").unwrap(),
                        },
                    }),
                })
                .await
                .unwrap();
            snapshots
                .wait_for(|state| {
                    matches!(
                        &state.screen, Screen::Workspace { document: Some(canvas), .. }
                            if canvas.document.panels.contains_key(&panel)
                    )
                })
                .await
                .unwrap();
            // The application sends this same signal and awaits its device worker
            // before releasing the application lease and activating an update.
            phase.set("retiring the window owner");
            shutdown.send_replace(true);
            epoch
        };
        let (closed, epoch) = tokio::join!(Box::pin(owner.drive(device.workspaces())), actions);
        closed.unwrap();
        phase.set("finishing the device before another desktop opens");
        assert!(device.finish_exit().await.unwrap().is_empty());
        drop(device);

        let mut reopened = DesktopDevice::open(config()).await.unwrap();
        assert_eq!(reopened.workspaces().ui_state().await.unwrap(), expected);
        let workspace = DesktopWorkspace::Local(project.canonicalize().unwrap());
        let history = reopened.workspaces().history().list().await.unwrap();
        assert_eq!(history.launch_workspace(), Some(&workspace));
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
        phase.set("reopening the retired worker's recovery slot");
        let identity = reopened.workspaces().identity();
        let recovery = data.join("device/documents").join(paths.runtime_id());
        let mut restored = LocalDocumentSession::open_recoverable_window(
            identity.client_id().clone(),
            paths.runtime_id().into(),
            recovery,
        )
        .await
        .unwrap();
        assert!(
            restored
                .core()
                .projection()
                .unwrap()
                .visible()
                .panels
                .contains_key(&panel)
        );
        phase.set("reattaching the recovered document to the original runtime");
        restored.enable_trust().unwrap();
        restored
            .connect(
                &paths.socket(),
                identity
                    .declaration("isolated native quit fixture".into(), Vec::new())
                    .unwrap(),
            )
            .await
            .unwrap();
        loop {
            if restored.core().state() == DocumentConnectionState::Live {
                let latest = restored.core().projection().unwrap().confirmed();
                assert_eq!(latest.epoch, epoch);
                if latest.sequence >= 1 && latest.document.panels.contains_key(&panel) {
                    break;
                }
            }
            restored.step().await.unwrap();
        }
        restored.disconnect();
        restored.persist().await.unwrap();
        drop(restored);
        phase.set("waiting for durable workspace state");
        let document = paths.directory().join("document.json");
        loop {
            let saved = fs::read(&document)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
            if saved.is_some_and(|saved| {
                saved["document"]["panels"][panel.as_str()]["title"] == "Quit fixture panel"
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(reopened.finish_exit().await.unwrap().is_empty());
        let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        assert!(runtime.wait().await.unwrap().success());
    };
    tokio::time::timeout(Duration::from_secs(30), exercise)
        .await
        .unwrap_or_else(|_| panic!("native quit worker timed out while {}", phase.get()));
}
