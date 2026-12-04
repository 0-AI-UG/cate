use super::*;

struct PickerHarness {
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
    shutdown: watch::Sender<bool>,
    _canvas: watch::Sender<CanvasDemand>,
    _presence: watch::Sender<Option<PresenceInput>>,
    _drafts: watch::Sender<Option<EditorDraft>>,
}

fn picker_worker(root: &Path, launcher: PathBuf) -> (Owner, PickerHarness) {
    let (requests, incoming) = mpsc::channel(8);
    let (updates, snapshots) = watch::channel(Snapshot::starting());
    let (shutdown, closing) = watch::channel(false);
    let (canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
    let (presence, presence_input) = watch::channel(None);
    let (draft, drafts) = watch::channel(None);
    let owner = Owner {
        incoming,
        demanded_canvas,
        presence_input,
        drafts,
        editor_generation: 0,
        ssh_launcher: launcher,
        ssh_helper: std::env::current_exe().unwrap(),
        ssh_prompt_root: root.to_owned(),
        ssh_scope: None,
        ssh_releases: None,
        exports: None,
        updates,
        closing,
        quit_blockers: Default::default(),
    };
    (
        owner,
        PickerHarness {
            requests,
            snapshots,
            shutdown,
            _canvas: canvas,
            _presence: presence,
            _drafts: draft,
        },
    )
}

fn install_private_ssh_launcher(root: &Path) -> PathBuf {
    let launcher = root.join("ssh");
    fs::write(
        &launcher,
        r#"#!/bin/sh
[ "$1" = -o ] && [ "$2" = ControlMaster=auto ] && [ "$3" = -o ] && [ "$4" = ControlPersist=60 ] && [ "$5" = -S ] || exit 2
shift 6
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
exec /usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="${0%/*}" /bin/sh -c "$4"
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    launcher
}

#[tokio::test]
async fn opening_the_remote_picker_twice_keeps_the_existing_page_picker() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let engines = root.join("empty-engines");
        cate_foundation::prepare_private_directory(&engines).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: root.join("d"),
            engine_root: engines,
            release_key: *key.public_key(),
            client_name: "single remote picker fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let (mut owner, mut harness) = picker_worker(root, root.join("unused-ssh"));
        let actions = async {
            harness.requests.send(Request::RemotePicker).await.unwrap();
            let first = wait_picker(&mut harness.snapshots, |picker| !picker.busy).await;
            assert!(first.targets.is_empty());
            assert!(first.listing.is_none());

            harness.requests.send(Request::RemotePicker).await.unwrap();
            // With no folder to open, this action advances the existing picker
            // to its next generation without launching SSH or opening a workspace.
            harness
                .requests
                .send(Request::Picker(first.generation, PickerAction::Open))
                .await
                .unwrap();
            let next = wait_picker(&mut harness.snapshots, |picker| {
                !picker.busy && picker.generation != first.generation
            })
            .await;
            assert_eq!(next.generation, first.generation + 1);
            assert!(next.listing.is_none());
            assert!(harness.snapshots.borrow().history.listed.is_empty());

            harness.requests.send(Request::Back).await.unwrap();
            harness
                .snapshots
                .wait_for(|state| matches!(state.screen, Screen::Welcome))
                .await
                .unwrap();
            assert!(harness.snapshots.borrow().history.recent.is_empty());
            harness.shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        assert!(device.finish_exit().await.unwrap().is_empty());
    })
    .await
    .expect("the native picker must retain one page and return to Welcome");
}

#[tokio::test]
#[ignore = "gap: desktop-remote-folders-restore-open-picker"]
async fn cancelling_the_remote_folder_choice_restores_the_machine_picker() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let launcher = install_private_ssh_launcher(root);
        let mut device = lifecycle_test::fixture_device(root, root.join("d")).await;
        let (
            mut owner,
            PickerHarness {
                requests,
                mut snapshots,
                shutdown,
                _canvas,
                _presence,
                _drafts,
            },
        ) = picker_worker(root, launcher);
        let target: SshTarget = "fixture".parse().unwrap();
        let actions = async {
            requests.send(Request::RemotePicker).await.unwrap();
            let chooser = wait_picker(&mut snapshots, |picker| picker.listing.is_none()).await;
            assert!(chooser.targets.is_empty());
            requests
                .send(Request::Picker(
                    chooser.generation,
                    PickerAction::Connect(target.clone()),
                ))
                .await
                .unwrap();
            let folders = wait_picker(&mut snapshots, |picker| picker.listing.is_some()).await;
            assert_eq!(Path::new(&folders.listing.as_ref().unwrap().path), root);
            assert_ne!(chooser.generation, folders.generation);
            requests.send(Request::Back).await.unwrap();
            let returned = snapshots
                .wait_for(|state| match &state.screen {
                    Screen::Welcome => true,
                    Screen::RemotePicker(picker) => picker.listing.is_none() && !picker.busy,
                    _ => false,
                })
                .await
                .unwrap();
            assert!(returned.history.listed.is_empty());
            shutdown.send_replace(true);
            (returned.screen.clone(), folders.generation)
        };
        let (result, (returned, folder_generation)) =
            tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        device.finish_exit().await.unwrap();
        let Screen::RemotePicker(picker) = returned else {
            panic!(
                "Cancel left the machine folder step for Welcome without restoring the Open picker"
            );
        };
        assert_ne!(picker.generation, folder_generation);
        assert_eq!(picker.targets.as_ref(), std::slice::from_ref(&target));
    })
    .await
    .expect("private Remote folder picker did not settle");
}

#[tokio::test]
#[ignore = "gap: desktop-open-remote-picker-preserves-workspace"]
async fn open_workspace_menu_request_keeps_the_current_workspace_visible() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let project = root.join("local-project");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let location = DesktopWorkspace::Local(project.clone());
        let mut device = lifecycle_test::fixture_device(root, root.join("d")).await;
        let (mut owner, PickerHarness { requests, mut snapshots, shutdown, _canvas, _presence, _drafts }) = picker_worker(root, root.join("unused-ssh"));
        let actions = async {
            requests.send(Request::Open(project)).await.unwrap();
            trust_workspace(&requests, &mut snapshots, &location).await;
            let snapping = snapshots.borrow().canvas_snapping;
            // File > Open Workspace… and Cmd-O dispatch BackToWorkspaces.
            requests.send(Request::Back).await.unwrap();
            // An acknowledged later request distinguishes preserved state from
            // a Back request that is still waiting in the worker queue.
            requests.send(Request::ToggleCanvasSnapping).await.unwrap();
            let shown = snapshots
                .wait_for(|state| {
                    matches!(state.screen, Screen::Welcome) || state.canvas_snapping != snapping
                })
                .await
                .unwrap();
            assert_eq!(shown.history.listed, [location.clone()]);
            shutdown.send_replace(true);
            shown.screen.clone()
        };
        let (result, shown) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
                child.wait().unwrap();
            }
        }
        assert!(
            matches!(&shown, Screen::Workspace { folder, document: Some(_), .. } if folder == &location),
            "Open Workspace replaced the synchronized workspace with Welcome instead of keeping it visible under the picker"
        );
    }).await.expect("private Open Workspace request did not settle");
}

#[tokio::test]
#[ignore = "gap: desktop-open-picker-join-action"]
async fn the_open_picker_can_switch_from_ssh_machines_to_the_pairing_code() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let mut device = lifecycle_test::fixture_device(root, root.join("d")).await;
        let (mut owner, PickerHarness { requests, mut snapshots, shutdown, _canvas, _presence, _drafts }) = picker_worker(root, root.join("unused-ssh"));
        let actions = async {
            requests.send(Request::RemotePicker).await.unwrap();
            wait_picker(&mut snapshots, |picker| picker.listing.is_none()).await;
            requests.send(Request::ShowJoin).await.unwrap();
            let switched = matches!(tokio::time::timeout(
                Duration::from_secs(1),
                snapshots.wait_for(|state| matches!(state.screen, Screen::Join)),
            ).await, Ok(Ok(_)));

            if !switched {
                // Confirm the same Join action and input are live from Welcome.
                requests.send(Request::Back).await.unwrap();
                snapshots.wait_for(|state| matches!(state.screen, Screen::Welcome)).await.unwrap();
                requests.send(Request::ShowJoin).await.unwrap();
                snapshots.wait_for(|state| matches!(state.screen, Screen::Join)).await.unwrap();
            }
            requests.send(Request::JoinWorkspace(zeroize::Zeroizing::new("invalid fixture code".into()))).await.unwrap();
            let rejected = snapshots.wait_for(|state| matches!(state.screen, Screen::Join) && state.notice.is_some()).await.unwrap();
            assert!(rejected.history.listed.is_empty());
            shutdown.send_replace(true);
            switched
        };
        let (result, switched) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        device.finish_exit().await.unwrap();
        assert!(switched, "the Join action was ignored in the active SSH picker but reached the pairing-code input from Welcome");
    }).await.expect("private Remote picker Join transition did not settle");
}

#[tokio::test]
async fn the_native_remote_picker_lists_a_saved_machine_without_any_recent_workspaces() {
    use cate_desktop::{DesktopDeviceConfig, MachineFolderBrowser};
    use cate_foundation::{SigningKey, prepare_private_directory};

    tokio::time::timeout(Duration::from_secs(12), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let engine_root = root.join("unused-engines");
        prepare_private_directory(&engine_root).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: root.join("device"),
            engine_root,
            release_key: *key.public_key(),
            client_name: "Private workspace picker fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();

        let launcher = root.join("ssh-fixture");
        fs::write(
            &launcher,
            br#"#!/bin/sh
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = picker-fixture ] || exit 2
printf '%s\n' '{"status":"listed","path":"/fixture","folders":["project"],"incomplete":false}'
"#,
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let target: SshTarget = "picker-fixture".parse().unwrap();
        let browser = MachineFolderBrowser {
            target: MachineTarget::Ssh(target.clone()),
            launcher: launcher.clone(),
            bootstrap: "/fixture/bootstrap".into(),
            askpass: None,
        };
        let machines = device.workspaces().ssh_machines().await.unwrap();
        assert!(machines.list().await.unwrap().is_empty());
        let reply = machines
            .browse(
                &browser,
                None,
                tokio::time::Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap();
        assert_eq!(reply.path, "/fixture");
        assert_eq!(reply.folders, ["project"]);

        let (
            mut owner,
            PickerHarness {
                requests,
                mut snapshots,
                shutdown,
                _canvas,
                _presence,
                _drafts,
            },
        ) = picker_worker(root, launcher);
        let actions = async {
            for _ in 0..2 {
                snapshots
                    .wait_for(|state| matches!(state.screen, Screen::Welcome))
                    .await
                    .unwrap();
                assert!(snapshots.borrow().history.listed.is_empty());
                requests.send(Request::RemotePicker).await.unwrap();
                let picker = wait_picker(&mut snapshots, |picker| picker.listing.is_none()).await;
                assert_eq!(picker.targets.as_ref(), std::slice::from_ref(&target));
                assert!(picker.accepts(picker.generation));
                assert!(snapshots.borrow().history.listed.is_empty());
                requests.send(Request::Back).await.unwrap();
            }
            snapshots
                .wait_for(|state| matches!(state.screen, Screen::Welcome))
                .await
                .unwrap();
            shutdown.send_replace(true);
        };
        let (served, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        served.unwrap();
        assert!(device.finish_exit().await.unwrap().is_empty());
    })
    .await
    .expect("private native saved machine picker deadline");
}

pub(super) async fn observe_machine_install_upload(
    device: &DesktopDevice,
    root: &Path,
    launcher: PathBuf,
    target: MachineTarget,
    catalog: Arc<DesktopSshReleaseConfig>,
    installed: PathBuf,
) -> (Snapshot, String, u64) {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (mut owner, harness) = picker_worker(root, launcher);
        owner.ssh_releases = Some(catalog);
        let actions = async {
            harness
                .requests
                .send(Request::SavedWorkspace(
                    DesktopWorkspace::Remote {
                        target,
                        folder: "/fixture-project".into(),
                    },
                    SavedWorkspaceAction::Open,
                ))
                .await
                .unwrap();
            let receipt = loop {
                match fs::read_to_string(root.join("upload-quarter")) {
                    Ok(receipt) => break receipt,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(error) => panic!("the private upload marker is unreadable: {error}"),
                }
            };
            let screen = harness.snapshots.borrow().clone();
            let staged_size = fs::read_dir(installed.parent().unwrap().parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap())
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".bootstrap.")
                })
                .unwrap()
                .metadata()
                .unwrap()
                .len();
            fs::write(root.join("release-upload"), b"").unwrap();
            // Wait for this installed fixture to finish before cancelling the open.
            while !installed.is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            harness.requests.send(Request::Back).await.unwrap();
            harness.shutdown.send_replace(true);
            (screen, receipt, staged_size)
        };
        let (result, observed) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        observed
    })
    .await
    .expect("the private signed transfer should reach and leave the upload gate")
}
