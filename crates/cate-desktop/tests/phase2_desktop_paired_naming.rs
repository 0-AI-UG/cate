#![cfg(all(target_os = "macos", feature = "e2e"))]

use cate_client::{DocumentConnectionState, TrustState};
use cate_desktop::{
    DesktopDevice, DesktopDeviceConfig, DesktopWorkspace, LocalDocumentSession,
    LocalReconnectSession, parse_direct_invitation,
};
use cate_foundation::{
    SigningKey,
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, runtime_rpc::Machine};
use cate_test_support::{FixtureProcess, TestRun};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    net::UdpSocket,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::timeout;

const WORKSPACE_NAME: &str = "Runtime Project Name";
const SIDEBAR_NEIGHBOUR: &str = "Sidebar Adjacent Workspace";

#[path = "phase2_desktop_paired_naming/join_form.rs"]
mod join_form;
#[path = "phase2_desktop_paired_naming/sidebar_connection.rs"]
mod sidebar_connection;

#[tokio::test]
#[ignore = "gap: paired-workspace-runtime-folder-name"]
async fn signed_direct_join_names_the_workspace_after_the_runtime_folder() {
    let result = run_native("folder").await;
    assert_eq!(result["runtimeFolderVisible"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: paired-workspace-explicit-name-retention"]
async fn signed_direct_workspace_retains_the_user_name_after_reopen() {
    let result = run_native("rename").await;
    assert_eq!(
        result["renameAvailable"], true,
        "the native workspace menu must let the person give this paired workspace a name: {result}"
    );
    assert_eq!(result["customNameVisibleAfterReopen"], true, "{result}");
}

#[tokio::test]
#[ignore = "requires an unlocked macOS console and signed fixture"]
async fn signed_direct_workspace_shows_its_computer_after_reopen() {
    let result = run_native("machine").await;
    assert_eq!(result["sidebarComputerVisible"], true, "{result}");
    assert_eq!(result["pickerComputerVisible"], true, "{result}");
    assert_eq!(result["reopenedComputerVisible"], true, "{result}");
}

async fn run_native(scenario: &str) -> Value {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let folder = root.join(WORKSPACE_NAME);
    let host_data = root.join("host");
    let bulk_delete = scenario == "sidebar-bulk-delete";
    let sidebar_probe = scenario == "sidebar-connection" || bulk_delete;
    let guest_data = root.join(if sidebar_probe { "d" } else { "guest" });
    let guest_engines = root.join("engines");
    let home = root.join("home");
    let invitation_dir = root.join("invite");
    for path in [
        &folder,
        &host_data,
        &guest_data,
        &guest_engines,
        &home,
        &invitation_dir,
    ] {
        prepare_private_directory(path).unwrap();
    }
    let (release_signer, _) = SigningKey::generate().unwrap();
    let key = root.join("release-key.spki");
    write_private(&key, release_signer.public_key());
    let guest_config = || DesktopDeviceConfig {
        data_root: guest_data.clone(),
        engine_root: guest_engines.clone(),
        release_key: *release_signer.public_key(),
        client_name: "paired naming fixture".into(),
        client_features: Vec::new(),
        idle_grace: Duration::from_secs(30),
        feed: None,
        bundled_engine: None,
    };
    let mut device = DesktopDevice::open(guest_config()).await.unwrap();
    device.finish_exit().await.unwrap();
    drop(device);
    let guest_paths = DataPaths::new(&guest_data).unwrap();
    write_private(
        &guest_paths.device.join("ui-state.json"),
        br#"{"whatsNewSeenVersion":"","onboardingCompleted":true}"#,
    );

    let paths = WorkspacePaths::new(&folder, &DataPaths::new(&host_data).unwrap()).unwrap();
    let engine =
        std::env::var_os("CATE_TEST_ENGINE").expect("inject a native compatible fixture engine");
    let mut runtime = FixtureProcess::spawn(
        Command::new(&engine)
            .env_clear()
            .current_dir(&root)
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .args(["--direct-bind", "127.0.0.1:0"])
            .arg("--direct-invitation-dir")
            .arg(&invitation_dir),
    )
    .unwrap();
    assert_eq!(
        runtime.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );
    let mut owner = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("paired-naming-host").unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![111],
            name: "private runtime folder".into(),
            features: vec![],
        },
    );
    owner.enable_trust().unwrap();
    timeout(Duration::from_secs(8), async {
        while owner.session().core().state() != DocumentConnectionState::Live
            || owner.session().trust().unwrap().state() != TrustState::AwaitingDecision
        {
            owner.step().await.unwrap();
        }
        owner.decide_trust(true).unwrap();
        while !owner.session().workspace_ready()
            || owner.session().trust().unwrap().state() != TrustState::Trusted
        {
            owner.step().await.unwrap();
        }
    })
    .await
    .expect("private Direct runtime did not become trusted");

    let machine = if scenario == "machine" {
        let requests = owner.repository_requests();
        let request = requests.call::<Machine>(&());
        tokio::pin!(request);
        let answer = timeout(Duration::from_secs(8), async {
            loop {
                tokio::select! {
                    reply = &mut request => break reply.unwrap(),
                    step = owner.step() => { step.unwrap(); }
                }
            }
        })
        .await
        .expect("private Direct runtime did not report its machine");
        Some(
            answer
                .name()
                .expect("a named Mac fixture is required")
                .to_owned(),
        )
    } else {
        None
    };
    let invitation_file = invitation_dir.join("invitation.txt");
    let code = fs::read_to_string(&invitation_file).unwrap();
    let invitation = parse_direct_invitation(code.trim()).unwrap();
    let location = DesktopWorkspace::Direct {
        scope: invitation.workspace,
    };
    let scope_prefix = invitation.workspace[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let label = format!("Direct workspace {scope_prefix}");
    let sidebar = if sidebar_probe {
        let mut guest = DesktopDevice::open(guest_config()).await.unwrap();
        sidebar_connection::open_saved_sidebar_fixture(guest.workspaces(), &invitation, &location)
            .await;
        let local = root.join("Sidebar Local Workspace");
        let local_runtime = sidebar_local_runtime(&engine, &local, &guest_paths).await;
        let mut neighbour_runtime = None;
        if bulk_delete {
            let neighbour = root.join(SIDEBAR_NEIGHBOUR);
            neighbour_runtime =
                Some(sidebar_local_runtime(&engine, &neighbour, &guest_paths).await);
            let workspaces = guest.workspaces();
            sidebar_connection::remember_local(workspaces, &local).await;
            sidebar_connection::remember_local(workspaces, &neighbour).await;
            assert!(
                workspaces
                    .history()
                    .reorder(&[
                        DesktopWorkspace::Local(local.clone()),
                        DesktopWorkspace::Local(neighbour),
                        location.clone(),
                    ])
                    .await
                    .unwrap()
            );
        }
        guest.finish_exit().await.unwrap();
        let offline = if bulk_delete {
            None
        } else {
            owner.stop();
            runtime.kill().unwrap();
            runtime.wait().await.unwrap();
            Some(UdpSocket::bind(invitation.direct).unwrap())
        };
        Some((local, local_runtime, neighbour_runtime, offline))
    } else {
        None
    };
    let stalled_listener = (scenario == "join-pending").then(|| {
        let endpoint = UdpSocket::bind("127.0.0.1:0").unwrap();
        let direct = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut stalled = invitation.clone();
        stalled.endpoint = endpoint.local_addr().unwrap();
        stalled.direct = direct.local_addr().unwrap();
        write_private(
            &invitation_dir.join("stalled.txt"),
            stalled.to_code().unwrap().as_bytes(),
        );
        (endpoint, direct)
    });
    let bundle = PathBuf::from(std::env::var_os("CATE_TEST_SIGNED_DESKTOP").unwrap())
        .canonicalize()
        .unwrap();
    assert_success(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&bundle),
    );
    let executable = bundle.join("Contents/MacOS/cate-desktop");
    let helper = root.join("paired-naming");
    assert_success(
        Command::new("/usr/bin/xcrun")
            .args([
                "--sdk",
                "macosx",
                "swiftc",
                "-parse-as-library",
                "-warnings-as-errors",
                "-module-cache-path",
            ])
            .arg(root.join("swift-cache"))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/e2e/native/paired_workspace_naming.swift"
            ))
            .arg("-o")
            .arg(&helper),
    );
    let output = Command::new(helper)
        .arg(scenario)
        .env(
            "CATE_PAIRED_NAMING_MACHINE",
            machine.as_deref().unwrap_or(""),
        )
        .arg(
            sidebar
                .as_ref()
                .map_or_else(|| Path::new(WORKSPACE_NAME), |(local, _, _, _)| local),
        )
        .arg(&label)
        .arg(executable)
        .arg(&guest_data)
        .arg(&guest_engines)
        .arg(&key)
        .arg(&home)
        .arg(&invitation_file)
        .arg(root.join("desktop.log"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "signed Direct fixture failed before its naming assertion: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(root.join("desktop.log")).unwrap_or_default()
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    if let Some((_, _, _, Some(offline))) = &sidebar {
        offline.set_nonblocking(true).unwrap();
        assert!(
            offline.recv(&mut [0; 2048]).is_ok(),
            "the sidebar did not open the remembered Direct endpoint",
        );
    }
    if let Some((endpoint, direct)) = stalled_listener {
        let received = [endpoint, direct].into_iter().any(|listener| {
            listener.set_nonblocking(true).unwrap();
            listener.recv(&mut [0; 2048]).is_ok()
        });
        assert!(
            received,
            "Join never started real authentication to the held private listener"
        );
    }
    let mut device = DesktopDevice::open(guest_config()).await.unwrap();
    let history = device.workspaces().history().list().await.unwrap();
    if let Some(machine) = machine {
        let computers = device.workspaces().history().computers().await.unwrap();
        assert!(computers.contains(&(location.clone(), machine)));
    }
    if matches!(scenario, "join-pending" | "join-cancel") {
        assert!(
            history.recent.is_empty() && history.sidebar.is_empty(),
            "canceled or failed Join should leave both picker lists empty"
        );
    } else {
        assert!(
            history.recent.contains(&location) && history.sidebar.contains(&location),
            "authenticated join did not persist its exact private Direct scope"
        );
    }
    if bulk_delete {
        assert_eq!(
            history.sidebar,
            [location],
            "Delete must only close the selected rows"
        );
        assert_eq!(
            history.recent.len(),
            3,
            "closing rows must keep them in recents"
        );
    }
    device.finish_exit().await.unwrap();
    owner.stop();
    println!("{scenario} signed Direct fixture: {result}");
    result
}

async fn sidebar_local_runtime(
    engine: &std::ffi::OsStr,
    folder: &Path,
    data: &DataPaths,
) -> FixtureProcess {
    prepare_private_directory(folder).unwrap();
    let paths = WorkspacePaths::new(folder, data).unwrap();
    let mut runtime = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .current_dir(folder)
            .arg("serve")
            .arg(folder)
            .arg("--data-root")
            .arg(paths.data_root()),
    )
    .unwrap();
    assert_eq!(
        runtime.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );
    runtime
}

fn write_private(path: &Path, bytes: &[u8]) {
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn assert_success(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
