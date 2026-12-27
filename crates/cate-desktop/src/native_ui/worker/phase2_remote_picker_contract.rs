use super::*;

struct PickerHarness {
    requests: mpsc::Sender<Request>,
    snapshots: watch::Receiver<Snapshot>,
    shutdown: watch::Sender<bool>,
    _canvas: watch::Sender<CanvasDemand>,
    _presence: watch::Sender<Option<PresenceInput>>,
    _drafts: watch::Sender<EditorDrafts>,
}

fn picker_worker(root: &Path, launcher: PathBuf) -> (Owner, PickerHarness) {
    let (requests, incoming) = mpsc::channel(8);
    let (updates, snapshots) = watch::channel(Snapshot::starting());
    let (shutdown, closing) = watch::channel(false);
    let (canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
    let (presence, presence_input) = watch::channel(None);
    let (draft, drafts) = watch::channel(EditorDrafts::new());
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
            client_name: "single machine folder fixture".into(),
            client_features: Vec::new(),
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        let (mut owner, mut harness) = picker_worker(root, root.join("unused-ssh"));
        let target: SshTarget = "fixture".parse().unwrap();
        let actions = async {
            // An unreachable machine shows why in the one dialog; opening
            // it again replaces that dialog rather than stacking another.
            harness
                .requests
                .send(Request::OpenMachineFolder(target.clone()))
                .await
                .unwrap();
            let first = wait_failed(&mut harness.snapshots).await;
            assert!(first.listing.is_none());
            harness
                .requests
                .send(Request::OpenMachineFolder(target.clone()))
                .await
                .unwrap();
            // A folder action without a reached machine does nothing.
            harness
                .requests
                .send(Request::MachineFolder(
                    first.generation,
                    MachineFolderAction::Open("/".into()),
                ))
                .await
                .unwrap();
            let next = harness
                .snapshots
                .wait_for(|state| {
                    state.machine_folder.as_deref().is_some_and(|folder| {
                        folder.generation > first.generation
                            && matches!(folder.step, MachineFolderStep::Failed(_))
                    })
                })
                .await
                .unwrap()
                .machine_folder
                .clone()
                .unwrap();
            assert_eq!(next.target, target);
            assert!(matches!(harness.snapshots.borrow().screen, Screen::Welcome));

            harness
                .requests
                .send(Request::CloseMachineFolder)
                .await
                .unwrap();
            harness
                .snapshots
                .wait_for(|state| state.machine_folder.is_none())
                .await
                .unwrap();
            let state = harness.snapshots.borrow().clone();
            assert!(matches!(state.screen, Screen::Welcome));
            assert!(state.history.recent.is_empty() && state.history.listed.is_empty());
            assert!(state.history.machines.is_empty());
            harness.shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        assert!(device.finish_exit().await.unwrap().is_empty());
    })
    .await
    .expect("the machine folder dialog must stay single and close to Welcome");
}

#[tokio::test]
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
            requests
                .send(Request::OpenMachineFolder(target.clone()))
                .await
                .unwrap();
            let folders = snapshots
                .wait_for(|state| {
                    state
                        .machine_folder
                        .as_deref()
                        .is_some_and(|folder| !folder.busy && folder.listing.is_some())
                })
                .await
                .unwrap()
                .machine_folder
                .clone()
                .unwrap();
            assert_eq!(Path::new(&folders.listing.as_ref().unwrap().path), root);
            requests.send(Request::CloseMachineFolder).await.unwrap();
            let returned = snapshots
                .wait_for(|state| state.machine_folder.is_none())
                .await
                .unwrap()
                .clone();
            shutdown.send_replace(true);
            returned
        };
        let (result, returned) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        device.finish_exit().await.unwrap();
        // Cancel opens nothing; the Open Workspace picker lists the machine
        // that answered, as legacy `WorkspacePicker` does.
        assert!(matches!(returned.screen, Screen::Welcome));
        assert!(returned.history.listed.is_empty());
        assert_eq!(returned.history.machines, std::slice::from_ref(&target));
    })
    .await
    .expect("private Remote folder picker did not settle");
}

#[tokio::test]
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
        let target: SshTarget = "fixture".parse().unwrap();
        let actions = async {
            requests.send(Request::Open(project)).await.unwrap();
            trust_workspace(&requests, &mut snapshots, &location).await;
            // Open Workspace… is a popover over the workspace; its SSH
            // machine opens the folder dialog over the same workspace.
            requests.send(Request::OpenMachineFolder(target)).await.unwrap();
            wait_failed(&mut snapshots).await;
            let visible = |state: &Snapshot| {
                matches!(&state.screen, Screen::Workspace { folder, document: Some(_), .. } if folder == &location)
            };
            assert!(visible(&snapshots.borrow()));
            requests.send(Request::CloseMachineFolder).await.unwrap();
            let shown = snapshots.wait_for(|state| state.machine_folder.is_none()).await.unwrap().clone();
            assert_eq!(shown.history.listed.as_slice(), std::slice::from_ref(&location));
            shutdown.send_replace(true);
            visible(&shown)
        };
        let (result, visible) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
                child.wait().unwrap();
            }
        }
        assert!(visible, "the machine folder dialog replaced the synchronized workspace");
    }).await.expect("private Open Workspace request did not settle");
}

#[tokio::test]
async fn the_open_picker_can_switch_from_ssh_machines_to_the_pairing_code() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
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
        ) = picker_worker(root, root.join("unused-ssh"));
        let target: SshTarget = "fixture".parse().unwrap();
        let actions = async {
            requests
                .send(Request::OpenMachineFolder(target))
                .await
                .unwrap();
            wait_failed(&mut snapshots).await;
            requests.send(Request::CloseMachineFolder).await.unwrap();
            // The picker's Join form sends its code; a code that does not
            // parse shows its error in the form and opens nothing.
            requests
                .send(Request::JoinWorkspace(zeroize::Zeroizing::new(
                    "invalid fixture code".into(),
                )))
                .await
                .unwrap();
            let rejected = snapshots
                .wait_for(|state| state.join_error.is_some())
                .await
                .unwrap()
                .clone();
            assert!(rejected.machine_folder.is_none());
            assert!(matches!(rejected.screen, Screen::Welcome));
            assert!(rejected.history.listed.is_empty());
            shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        device.finish_exit().await.unwrap();
    })
    .await
    .expect("private Open picker Join transition did not settle");
}

/// Waits for the machine folder dialog to show that its machine failed.
async fn wait_failed(snapshots: &mut watch::Receiver<Snapshot>) -> Arc<MachineFolderScreen> {
    let state = snapshots
        .wait_for(|state| {
            state
                .machine_folder
                .as_deref()
                .is_some_and(|folder| matches!(folder.step, MachineFolderStep::Failed(_)))
        })
        .await
        .unwrap();
    Arc::clone(state.machine_folder.as_ref().unwrap())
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
exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="${0%/*}/home" /bin/sh -c "$4"
"#,
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(root.join("home/project")).unwrap();
        let target: SshTarget = "picker-fixture".parse().unwrap();
        let browser = MachineFolderBrowser {
            target: MachineTarget::Ssh(target.clone()),
            launcher: launcher.clone(),
            bootstrap: std::env::var("CATE_TEST_ENGINE").expect("inject a fixture engine"),
            askpass: None,
            data_root: root.join("m").to_str().unwrap().into(),
            install_root: None,
            declaration: cate_protocol::ClientDeclaration {
                kind: Default::default(),
                public_key: vec![5],
                name: "picker fixture".into(),
                features: vec![],
            },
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
        assert_eq!(reply.path, root.join("home").to_str().unwrap());
        assert_eq!(reply.folders, ["project"]);

        let (
            mut owner,
            PickerHarness {
                requests: _,
                mut snapshots,
                shutdown,
                _canvas,
                _presence,
                _drafts,
            },
        ) = picker_worker(root, launcher);
        let actions = async {
            // The Open Workspace picker's "Other computers" lists it.
            let shown = snapshots
                .wait_for(|state| {
                    matches!(state.screen, Screen::Welcome) && !state.history.machines.is_empty()
                })
                .await
                .unwrap()
                .clone();
            assert_eq!(shown.history.machines, std::slice::from_ref(&target));
            assert!(shown.history.listed.is_empty());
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
