//! Machines over a real OpenSSH server: the fixture's own sshd on loopback,
//! with its own keys, config, known hosts and home folder. The worker runs
//! the system `ssh` and the real engine, as the app does.

use super::{
    lifecycle_test::{fixture_device, install_fixture_engine},
    phase2_remote_picker_contract::{PickerHarness as Harness, picker_worker as worker},
    *,
};
use cate_desktop::{InstalledEngineVerifier, MachineInstallProgress, MachineWorkspaceLauncher};
use cate_protocol::ClientDeclaration;
use cate_test_support::{PRIVATE_SSH_ALIAS, private_ssh};
use cate_transport::machine::list_ssh_hosts;
use std::num::NonZeroU16;
use tokio::time::Instant;

const BUILD: &str = "cate-test-fixture";

/// The fixture's home folder on "the machine", where its Cate data lives.
fn home(root: &Path) -> PathBuf {
    root.join("h")
}

fn alias() -> SshTarget {
    PRIVATE_SSH_ALIAS.parse().unwrap()
}

fn logins(root: &Path) -> usize {
    fs::read_to_string(root.join("sshd.log"))
        .unwrap()
        .matches("Accepted publickey")
        .count()
}

async fn settled(
    snapshots: &mut watch::Receiver<Snapshot>,
    after: u64,
) -> Arc<MachineFolderScreen> {
    let state = snapshots
        .wait_for(|state| {
            state.machine_folder.as_deref().is_some_and(|folder| {
                folder.generation > after
                    && !folder.busy
                    && folder.step != MachineFolderStep::Checking
            })
        })
        .await
        .unwrap();
    Arc::clone(state.machine_folder.as_ref().unwrap())
}

fn failure(screen: &MachineFolderScreen) -> &str {
    let MachineFolderStep::Failed(error) = &screen.step else {
        panic!("the machine was reached: {:?}", screen.listing);
    };
    error
}

/// Asks for the machine's folders and waits for them.
async fn reach(harness: &mut Harness, target: SshTarget, after: u64) -> Arc<MachineFolderScreen> {
    harness
        .requests
        .send(Request::OpenMachineFolder(target))
        .await
        .unwrap();
    settled(&mut harness.snapshots, after).await
}

async fn act(
    harness: &mut Harness,
    shown: &MachineFolderScreen,
    action: MachineFolderAction,
) -> Arc<MachineFolderScreen> {
    harness
        .requests
        .send(Request::MachineFolder(shown.generation, action))
        .await
        .unwrap();
    settled(&mut harness.snapshots, shown.generation + 1).await
}

fn listed(screen: &MachineFolderScreen) -> (&Path, &[String]) {
    let listing = screen.listing.as_ref().unwrap_or_else(|| {
        panic!("the machine was not reached: {}", failure(screen));
    });
    (Path::new(&listing.path), &listing.folders)
}

#[tokio::test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
async fn a_machine_from_the_ssh_config_is_set_up_browsed_and_opened() {
    Box::pin(tokio::time::timeout(Duration::from_secs(90), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let mut sshd = private_ssh(root).await;
        let launcher = sshd.configured_launcher();
        // The first contact remembers the host in the fixture's own file.
        fs::remove_file(root.join("known_hosts")).unwrap();
        let home = home(root);
        let hosts = list_ssh_hosts(&home).unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].alias, PRIVATE_SSH_ALIAS);
        assert!(!home.join(".cate").exists());

        let mut device = fixture_device(root, root.join("d")).await;
        let (mut owner, mut harness) = worker(root, launcher);
        let mut seen = harness.snapshots.clone();
        let progress = tokio::spawn(async move {
            let mut steps = Vec::new();
            while seen.changed().await.is_ok() {
                let install = seen
                    .borrow_and_update()
                    .machine_folder
                    .as_ref()
                    .and_then(|folder| folder.install.as_ref())
                    .map(|install| install.progress);
                if install.is_some() && steps.last() != Some(&install) {
                    steps.push(install);
                }
            }
            steps
        });
        let actions = async {
            let shown = reach(&mut harness, alias(), 0).await;
            assert_eq!(
                listed(&shown),
                (home.as_path(), &[".cate".into(), ".ssh".into()][..])
            );
            let engine = home.join(format!(".cate/runtime/{BUILD}/cate-engine"));
            assert_eq!(
                engine.metadata().unwrap().permissions().mode() & 0o777,
                0o500
            );
            assert_eq!(
                fs::read(&engine).unwrap().len() as u64,
                fs::metadata(std::env::var_os("CATE_TEST_ENGINE").unwrap())
                    .unwrap()
                    .len()
            );
            assert!(
                fs::read_to_string(root.join("known_hosts"))
                    .unwrap()
                    .contains("127.0.0.1")
            );
            assert_eq!(harness.snapshots.borrow().history.machines, [alias()]);

            let created = act(
                &mut harness,
                &shown,
                MachineFolderAction::CreateFolder("My project".into()),
            )
            .await;
            let project = home.join("My project");
            assert_eq!(listed(&created), (project.as_path(), &[][..]));
            let missing = act(
                &mut harness,
                &created,
                MachineFolderAction::Browse("~/absent".into()),
            )
            .await;
            assert!(
                missing
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("does not exist"))
            );
            assert_eq!(listed(&missing).0, project);
            let above = act(
                &mut harness,
                &missing,
                MachineFolderAction::Browse("~".into()),
            )
            .await;
            assert_eq!(listed(&above).1, ["My project", ".cate", ".ssh"]);

            let folder = DesktopWorkspace::Remote {
                target: MachineTarget::Ssh(alias()),
                folder: project.to_str().unwrap().into(),
            };
            harness
                .requests
                .send(Request::MachineFolder(
                    above.generation,
                    MachineFolderAction::Open("~/My project".into()),
                ))
                .await
                .unwrap();
            trust_workspace(&harness.requests, &mut harness.snapshots, &folder).await;
            // Probe, install, folders and the workspace share one login.
            assert_eq!(logins(root), 1);
            stop_remote_workspace(&harness.requests, &mut harness.snapshots, &folder).await;
            harness.requests.send(Request::Back).await.unwrap();
            harness
                .snapshots
                .wait_for(|state| matches!(state.screen, Screen::Welcome))
                .await
                .unwrap();

            // The next visit finds the engine there and starts in the folder
            // opened last; without that folder, in the home folder.
            let engine_before = engine.metadata().unwrap().modified().unwrap();
            let again = reach(&mut harness, alias(), above.generation).await;
            assert_eq!(listed(&again).0, project);
            assert_eq!(
                engine.metadata().unwrap().modified().unwrap(),
                engine_before
            );
            fs::remove_dir(&project).unwrap();
            let gone = reach(&mut harness, alias(), again.generation).await;
            assert_eq!(listed(&gone).0, home);
            harness.shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        drop(owner);
        drop(harness);
        let steps = progress.await.unwrap();
        assert!(
            steps.iter().any(|step| matches!(
                step,
                Some(MachineInstallProgress::Upload { sent, total }) if sent < total
            )),
            "{steps:?}"
        );
        assert!(
            steps.contains(&Some(MachineInstallProgress::Install)),
            "{steps:?}"
        );
        device.finish_exit().await.unwrap();
        sshd.daemon.kill().await.unwrap();
    }))
    .await
    .expect("machine setup over SSH deadline");
}

#[tokio::test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
async fn a_machine_that_cannot_be_reached_says_why_and_try_again_reaches_it() {
    Box::pin(tokio::time::timeout(Duration::from_secs(90), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let mut sshd = private_ssh(root).await;
        let launcher = sshd.configured_launcher();
        let mut device = fixture_device(root, root.join("d")).await;
        let (mut owner, mut harness) = worker(root, launcher);
        let known_hosts = root.join("known_hosts");
        let genuine = fs::read_to_string(&known_hosts).unwrap();
        let authorized = root.join("client.pub");
        let client = fs::read_to_string(&authorized).unwrap();
        let actions = async {
            // Another key than the one this host had.
            let (address, _) = genuine.split_once(' ').unwrap();
            let mut other = client.split_ascii_whitespace();
            fs::write(
                &known_hosts,
                format!(
                    "{address} {} {}\n",
                    other.next().unwrap(),
                    other.next().unwrap()
                ),
            )
            .unwrap();
            let shown = reach(&mut harness, alias(), 0).await;
            assert_eq!(
                failure(&shown),
                format!(
                    "The host key of {PRIVATE_SSH_ALIAS} does not match the one in known_hosts. \
                     Check the machine, then fix known_hosts."
                )
            );
            fs::write(&known_hosts, &genuine).unwrap();

            // The machine does not know this device's key.
            fs::write(&authorized, "").unwrap();
            let shown = reach(&mut harness, alias(), shown.generation).await;
            assert!(
                failure(&shown).starts_with(&format!("{PRIVATE_SSH_ALIAS} refused the login.")),
                "{}",
                failure(&shown)
            );
            fs::write(&authorized, &client).unwrap();

            // Nothing listens on that port.
            let closed = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = closed.local_addr().unwrap().port();
            drop(closed);
            let unreachable = SshTarget {
                port: NonZeroU16::new(port),
                ..alias()
            };
            let shown = reach(&mut harness, unreachable, shown.generation).await;
            assert_eq!(
                failure(&shown),
                format!("{PRIVATE_SSH_ALIAS} could not be reached over SSH.")
            );
            assert!(harness.snapshots.borrow().history.machines.is_empty());

            // The machine refuses the install itself: its own words show.
            let data = home(root).join(".cate");
            fs::create_dir(&data).unwrap();
            fs::set_permissions(&data, fs::Permissions::from_mode(0o500)).unwrap();
            let shown = reach(&mut harness, alias(), shown.generation).await;
            let refused = failure(&shown).to_owned();
            fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(
                refused.contains(".cate/runtime") && refused.contains("Permission denied"),
                "{refused}"
            );
            assert_eq!(fs::read_dir(&data).unwrap().count(), 0);

            let shown = reach(&mut harness, alias(), shown.generation).await;
            assert_eq!(listed(&shown).0, home(root));
            assert_eq!(harness.snapshots.borrow().history.machines, [alias()]);
            harness.shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        device.finish_exit().await.unwrap();
        sshd.daemon.kill().await.unwrap();
    }))
    .await
    .expect("machine failure over SSH deadline");
}

#[tokio::test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
async fn opening_a_machine_workspace_updates_its_older_engine() {
    Box::pin(replace_machine_engine("CATE_TEST_UPDATE_SOURCE_ENGINE")).await;
}

#[tokio::test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
async fn opening_a_machine_workspace_repairs_its_incompatible_engine() {
    Box::pin(replace_machine_engine("CATE_TEST_REPAIR_SOURCE_ENGINE")).await;
}

/// The machine still runs an older Cate in the folder that is opened.
async fn replace_machine_engine(older: &str) {
    tokio::time::timeout(Duration::from_secs(90), async {
        let fixture = RemoteFixture::open();
        let root = &fixture.0;
        let mut sshd = private_ssh(root).await;
        let launcher = sshd.configured_launcher();
        let project = home(root).join("p");
        fs::create_dir(&project).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let engines = root.join("engines");
        let install = |variable: &str| {
            let engine = std::env::var_os(variable).expect("inject the exact fixture engine");
            install_fixture_engine(Path::new(&engine), &engines, &signer)
        };
        let previous = install(older);
        let mut device = DesktopDevice::open(DesktopDeviceConfig {
            data_root: root.join("d"),
            engine_root: engines.clone(),
            release_key: *signer.public_key(),
            client_name: "machine engine fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(5),
            feed: None,
            bundled_engine: None,
        })
        .await
        .unwrap();
        device
            .workspaces()
            .engine_pins()
            .select_current(
                &InstalledEngineVerifier::new(),
                &install("CATE_TEST_ENGINE"),
            )
            .await
            .unwrap();
        let (mut owner, mut harness) = worker(root, launcher.clone());
        let mut seen = harness.snapshots.clone();
        let notices = tokio::spawn(async move {
            let mut notices: Vec<String> = Vec::new();
            while seen.changed().await.is_ok() {
                if let Some(notice) = &seen.borrow_and_update().notice
                    && notices.last() != Some(notice)
                {
                    notices.push(notice.clone());
                }
            }
            notices
        });
        let actions = async {
            let shown = reach(&mut harness, alias(), 0).await;
            assert_eq!(listed(&shown).0, home(root));
            let data = home(root).join(".cate");
            let bootstrap = data.join(format!("runtime/{BUILD}/cate-engine"));
            let running = Box::pin(
                MachineWorkspaceLauncher {
                    target: MachineTarget::Ssh(alias()),
                    launcher,
                    bootstrap: bootstrap.to_str().unwrap().into(),
                    askpass: None,
                    workspace: project.to_str().unwrap().into(),
                    data_root: data.to_str().unwrap().into(),
                    install_root: data.join("runtime").to_str().unwrap().into(),
                    idle_timeout_seconds: NonZeroU16::new(30).unwrap(),
                }
                .open(
                    previous.release(),
                    signer.public_key(),
                    &previous.verified_executable().unwrap(),
                    ClientDeclaration {
                        public_key: vec![19],
                        name: "older Cate".into(),
                        features: vec![],
                    },
                    Instant::now() + Duration::from_secs(30),
                ),
            )
            .await
            .unwrap();
            let manifest = previous.release().manifest();
            assert_eq!(running.peer_version().product, manifest.version);
            assert_eq!(running.peer_version().compatibility, manifest.compatibility);
            drop(running);

            let folder = DesktopWorkspace::Remote {
                target: MachineTarget::Ssh(alias()),
                folder: project.to_str().unwrap().into(),
            };
            harness
                .requests
                .send(Request::MachineFolder(
                    shown.generation,
                    MachineFolderAction::Open(project.to_str().unwrap().into()),
                ))
                .await
                .unwrap();
            trust_workspace(&harness.requests, &mut harness.snapshots, &folder).await;
            stop_remote_workspace(&harness.requests, &mut harness.snapshots, &folder).await;
            harness.shutdown.send_replace(true);
        };
        let (result, ()) = tokio::join!(owner.drive(device.workspaces()), actions);
        result.unwrap();
        drop(owner);
        drop(harness);
        let notices = notices.await.unwrap();
        for stage in [IdleUpdateProgress::Stopping, IdleUpdateProgress::Launching] {
            assert!(notices.contains(&update_progress(stage)), "{notices:?}");
        }
        device.finish_exit().await.unwrap();
        sshd.daemon.kill().await.unwrap();
    })
    .await
    .expect("machine engine replacement over SSH deadline");
}
