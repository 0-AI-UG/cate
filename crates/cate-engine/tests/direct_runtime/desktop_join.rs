use super::*;
use cate_desktop::{
    DesktopDevice, DesktopDeviceConfig, DesktopOpeningWorkspace, DesktopWorkspace,
    DesktopWorkspaceConnection, DesktopWorkspaces, SelectedWorkspaceProgress,
    join_direct_workspace,
};
use cate_foundation::{paths::DataPaths, sha256_hex_digest};
use std::{num::NonZeroU64, path::PathBuf};
use tokio::process::Command;

fn desktop_config(root: &Path, release_key: [u8; 44]) -> DesktopDeviceConfig {
    DesktopDeviceConfig {
        data_root: root.join("desktop-data"),
        engine_root: root.join("empty-engine-root"),
        release_key,
        client_name: "Direct desktop shell".into(),
        client_features: vec![],
        idle_grace: Duration::from_secs(30),
        feed: None,
        bundled_engine: None,
    }
}

#[tokio::test]
async fn desktop_join_selects_reopens_and_forgets_a_paired_workspace() {
    timeout(Duration::from_secs(20), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        let engine_root = scratch.root().join("empty-engine-root");
        fs::create_dir(&workspace).unwrap();
        cate_foundation::prepare_private_directory(&engine_root).unwrap();
        fs::write(workspace.join("network.bin"), b"native join fixture").unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let grant_path = runtime
            .endpoint()
            .paths()
            .directory()
            .join("direct-devices.json");
        let host = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let release = identity();
        let device_config = || desktop_config(scratch.root(), *release.public_key());
        let mut desktop = DesktopDevice::open(device_config()).await.unwrap();
        let workspaces = desktop.workspaces();
        let invite = access
            .invite_portable(workspaces.identity().public_key(), None)
            .unwrap();
        let location = DesktopWorkspace::Direct {
            scope: invite.workspace,
        };
        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let opening = navigation.begin_workspace_open(window).unwrap();
        let opening = Box::pin(opening.join_direct(workspaces, invite, Instant::now() + WAIT))
            .await
            .unwrap();
        let pending = workspaces.history().list().await.unwrap();
        assert_eq!(pending.recent, std::slice::from_ref(&location));
        assert!(pending.sidebar.is_empty());
        let mut connection = finish_open(opening, workspaces).await;
        assert!(matches!(&connection, DesktopWorkspaceConnection::Direct(_)));
        assert_eq!(connection.location(), location);
        assert_eq!(
            desktop_file(connection.client_mut().unwrap()).await,
            b"native join fixture"
        );
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            std::slice::from_ref(&location)
        );
        assert!(!workspaces.forget_closed(&location).await.unwrap());
        let grant = fs::read(&grant_path).unwrap();
        drop(connection);
        navigation.close_window(window);
        desktop.finish_exit().await.unwrap();
        drop(desktop);

        let mut desktop = DesktopDevice::open(device_config()).await.unwrap();
        let workspaces = desktop.workspaces();
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let opening = navigation.begin_workspace_open(window).unwrap();
        let opening =
            Box::pin(opening.open_saved(workspaces, &location, None, Instant::now() + WAIT))
                .await
                .unwrap();
        let mut reopened = finish_open(opening, workspaces).await;
        assert_eq!(
            desktop_file(reopened.client_mut().unwrap()).await,
            b"native join fixture"
        );
        drop(reopened);
        assert!(workspaces.history().close(&location).await.unwrap());
        assert!(workspaces.forget_closed(&location).await.unwrap());
        let history = workspaces.history().list().await.unwrap();
        assert!(history.sidebar.is_empty() && history.recent.is_empty());
        assert_eq!(fs::read(grant_path).unwrap(), grant);
        let opening = navigation.begin_workspace_open(window).unwrap();
        assert!(
            Box::pin(opening.open_saved(workspaces, &location, None, Instant::now() + WAIT))
                .await
                .is_err()
        );
        navigation.close_window(window);
        desktop.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires the compiled native Bonjour helper and macOS DNS-SD daemon"]
async fn paired_desktop_reopens_after_bonjour_address_changes() {
    use cate_desktop::{DesktopBonjourConfig, parse_direct_invitation};
    use cate_protocol::pairing::format_direct_device_key;
    use cate_transport::{
        DirectListener,
        local_discovery::{Bonjour, Candidate, Discovery},
    };
    use runtime_rpc::{
        DirectInviteRequest, DirectNetwork, DirectNetworkChange, DirectNetworkMode,
        DirectNetworkSnapshot, InviteDirectDevice, SetDirectNetwork,
    };
    use std::num::NonZeroU16;

    async fn set_direct(
        owner: &mut Peer<UnixStream>,
        current: &DirectNetworkSnapshot,
        mode: DirectNetworkMode,
    ) -> DirectNetworkSnapshot {
        owner
            .call::<SetDirectNetwork>(&DirectNetworkChange {
                epoch: current.epoch.clone(),
                expected_revision: current.revision,
                mode,
            })
            .await
    }

    async fn enable(
        owner: &mut Peer<UnixStream>,
        current: &DirectNetworkSnapshot,
        socket: UdpSocket,
    ) -> DirectNetworkSnapshot {
        let bind = socket.local_addr().unwrap();
        drop(socket);
        let enabled = set_direct(owner, current, DirectNetworkMode::Direct { bind }).await;
        assert_eq!(enabled.bound, Some(bind));
        enabled
    }

    async fn observe(discovery: &mut Discovery, expected: Candidate) {
        timeout(WAIT, async {
            while discovery.next_event().await.unwrap() != expected {}
        })
        .await
        .expect("Bonjour must report the managed listener’s address change");
    }

    async fn bind_retired(address: SocketAddr) -> UdpSocket {
        timeout(Duration::from_secs(5), async {
            loop {
                match UdpSocket::bind(address).await {
                    Ok(socket) => return socket,
                    Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    Err(error) => panic!("could not bind retired Direct address: {error}"),
                }
            }
        })
        .await
        .expect("retired QUIC endpoint did not release its UDP socket")
    }

    timeout(Duration::from_secs(35), async {
        const LOCAL_ONLY: u32 = u32::MAX;
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = scratch.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let file = workspace.join("network.bin");
        fs::write(&file, b"original address").unwrap();
        let helper = PathBuf::from(
            std::env::var_os("CATE_TEST_BONJOUR").expect("inject the compiled Bonjour helper"),
        );
        let bonjour = Bonjour::new(helper.clone()).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d"))
            .unwrap()
            .with_bonjour_helper(&helper)
            .unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut owner = local(&config, &identity()).await;
        let initial = owner.call::<DirectNetwork>(&()).await;
        let initial = enable(
            &mut owner,
            &initial,
            UdpSocket::bind(loopback()).await.unwrap(),
        )
        .await;
        let original = initial.bound.unwrap();

        let desktop_config = desktop_config(&root, *identity().public_key());
        cate_foundation::prepare_private_directory(&desktop_config.engine_root).unwrap();
        let data = DataPaths::new(&desktop_config.data_root).unwrap();
        let mut desktop = DesktopDevice::open_with_native_helpers(
            desktop_config,
            None,
            Some(DesktopBonjourConfig {
                executable: helper,
                interface: LOCAL_ONLY,
            }),
        )
        .await
        .unwrap();
        let workspaces = desktop.workspaces();
        let guest = workspaces.identity().public_key();
        let issued = owner
            .call::<InviteDirectDevice>(&DirectInviteRequest {
                epoch: initial.epoch.clone(),
                device_key: format_direct_device_key(guest).unwrap(),
                advertised_ip: None,
            })
            .await;
        let invitation = parse_direct_invitation(&issued.code).unwrap();
        let runtime_key = invitation.runtime_key;
        let scope = invitation.workspace;
        let pairing = data
            .device
            .join("direct-pairings")
            .join(sha256_hex_digest(scope))
            .join("pairing.json");
        let location = DesktopWorkspace::Direct { scope };
        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let pending = navigation.begin_workspace_open(window).unwrap();
        let opening = Box::pin(pending.join_direct(workspaces, invitation, Instant::now() + WAIT))
            .await
            .unwrap();
        let mut connection = finish_open(opening, workspaces).await;
        assert_eq!(
            desktop_file(connection.client_mut().unwrap()).await,
            b"original address"
        );
        let saved_pairing = fs::read(&pairing).unwrap();
        drop(connection);

        let mut observed = bonjour.browse(LOCAL_ONLY, &runtime_key).unwrap();
        observe(&mut observed, Candidate::Added(original)).await;
        let off = set_direct(&mut owner, &initial, DirectNetworkMode::Off).await;
        assert!(off.bound.is_none());
        observe(&mut observed, Candidate::Removed(original)).await;
        // Keep the original address occupied by a silent socket so the saved
        // route reaches its probe deadline and cannot be assigned to a new peer.
        let _stale_original = bind_retired(original).await;

        let wrong_hint_socket = UdpSocket::bind(loopback()).await.unwrap();
        let wrong_hint_port =
            NonZeroU16::new(wrong_hint_socket.local_addr().unwrap().port()).unwrap();
        let outsider = identity();
        let _wrong_hint = bonjour
            .advertise(LOCAL_ONLY, wrong_hint_port, outsider.public_key())
            .await
            .unwrap();
        let spoof = DirectListener::bind(loopback(), &outsider, &[*guest]).unwrap();
        let spoofed_addr = spoof.local_addr().unwrap();
        let spoofed_port = NonZeroU16::new(spoofed_addr.port()).unwrap();
        let forged = bonjour
            .advertise(LOCAL_ONLY, spoofed_port, &runtime_key)
            .await
            .unwrap();
        observe(&mut observed, Candidate::Added(spoofed_addr)).await;

        let pending = navigation.begin_workspace_open(window).unwrap();
        let opening =
            Box::pin(pending.open_saved(workspaces, &location, None, Instant::now() + WAIT))
                .await
                .unwrap();
        let advance = async {
            let rejection = spoof
                .accept(VersionInfo::default(), Instant::now() + WAIT)
                .await
                .err()
                .expect("copying the hint cannot authenticate an impostor");
            assert_ne!(
                rejection.kind(),
                io::ErrorKind::TimedOut,
                "the normal reopen must attempt TLS against the visible impostor"
            );
            drop(forged);
            fs::write(&file, b"second address").unwrap();
            enable(&mut owner, &off, UdpSocket::bind(loopback()).await.unwrap()).await
        };
        let (mut reopened, second) = tokio::join!(finish_open(opening, workspaces), advance);
        let second_address = second.bound.unwrap();
        assert_ne!(second_address, original);
        assert_eq!(reopened.location(), location);
        assert_eq!(
            desktop_file(reopened.client_mut().unwrap()).await,
            b"second address"
        );
        assert_eq!(fs::read(&pairing).unwrap(), saved_pairing);
        assert!(
            timeout(
                Duration::from_millis(250),
                wrong_hint_socket.recv(&mut [0; 2048])
            )
            .await
            .is_err(),
            "the client must ignore advertisements for another runtime hint"
        );

        observe(&mut observed, Candidate::Added(second_address)).await;
        let off = set_direct(&mut owner, &second, DirectNetworkMode::Off).await;
        observe(&mut observed, Candidate::Removed(second_address)).await;
        let session = reopened.client_mut().unwrap();
        loop {
            if session.step().await.unwrap() == LocalReconnectProgress::ConnectionFailed {
                break;
            }
        }
        let stale_second = bind_retired(second_address).await;
        fs::write(&file, b"third address").unwrap();
        let third = enable(&mut owner, &off, UdpSocket::bind(loopback()).await.unwrap()).await;
        observe(&mut observed, Candidate::Added(third.bound.unwrap())).await;

        assert_eq!(desktop_file(session).await, b"third address");
        timeout(WAIT, stale_second.recv(&mut [0; 2048]))
            .await
            .expect("the live client must probe its last authenticated address before rediscovery")
            .unwrap();
        assert_eq!(fs::read(&pairing).unwrap(), saved_pairing);
        drop(reopened);
        navigation.close_window(window);
        desktop.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn forgetting_a_pending_direct_reopen_withdraws_the_existing_trust_prompt() {
    timeout(Duration::from_secs(20), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = desktop_config(scratch.root(), *identity().public_key());
        cate_foundation::prepare_private_directory(&config.engine_root).unwrap();
        let data = DataPaths::new(&config.data_root).unwrap();
        let mut desktop = DesktopDevice::open(config).await.unwrap();
        let workspaces = desktop.workspaces();
        let runtime = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let mut runtime = runtime.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        let access = runtime
            .configure_direct(loopback(), &identity())
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let device = workspaces.identity();
        let invite = access.invite_portable(device.public_key(), None).unwrap();
        let scope = invite.workspace;
        let location = DesktopWorkspace::Direct { scope };
        let pairing = data
            .device
            .join("direct-pairings")
            .join(sha256_hex_digest(scope));
        drop(
            workspaces
                .join_direct(invite, Instant::now() + WAIT)
                .await
                .unwrap(),
        );
        let original_pin = fs::read(pairing.join("pairing.json")).unwrap();
        let mut navigation = workspaces.navigation().await.unwrap();
        let window = NonZeroU64::MIN;
        navigation.open_window(window, None).unwrap();
        let pending = navigation.begin_workspace_open(window).unwrap();
        let mut opening =
            Box::pin(pending.open_saved(workspaces, &location, None, Instant::now() + WAIT))
                .await
                .unwrap();
        let stale = loop {
            if let Some(prompt) = opening.trust_prompt() {
                break prompt;
            }
            assert!(
                Box::pin(opening.step(workspaces.host()))
                    .await
                    .unwrap()
                    .is_some()
            );
        };
        let mut waiting = opening.trust_prompt().unwrap();
        let withdrawal = tokio::spawn(async move { waiting.withdrawn().await });

        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "desktop_join::forget_closed_direct_in_second_process",
            ])
            .env_clear()
            .env("CATE_TEST_DIRECT_FORGET_ROOT", scratch.root())
            .env(
                "CATE_TEST_DIRECT_FORGET_SCOPE",
                serde_json::to_string(&scope).unwrap(),
            )
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "Forget process: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // Re-pair with the same device and endpoint before the old prompt is
        // polled. The new record cannot authorize a decision belonging to the
        // forgotten record even when the saved JSON contents are identical.
        let replacement = access.invite_portable(device.public_key(), None).unwrap();
        assert_eq!(replacement.workspace, scope);
        join_direct_workspace(
            pairing.clone(),
            loopback(),
            replacement,
            device,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        assert_eq!(
            fs::read(pairing.join("pairing.json")).unwrap(),
            original_pin
        );
        assert!(opening.trust_prompt().is_none());
        assert_eq!(
            opening.answer_trust(stale, true).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        timeout(WAIT, withdrawal).await.unwrap().unwrap();
        assert!(
            Box::pin(opening.step(workspaces.host()))
                .await
                .unwrap()
                .is_none()
        );
        assert!(opening.take_connection().is_none());
        assert!(!trust.current().decided);
        let history = workspaces.history().list().await.unwrap();
        assert!(history.sidebar.is_empty() && history.recent.is_empty());
        desktop.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "spawned by the pending Direct reopen fixture"]
async fn forget_closed_direct_in_second_process() {
    let root = PathBuf::from(std::env::var_os("CATE_TEST_DIRECT_FORGET_ROOT").unwrap());
    let scope =
        serde_json::from_str(&std::env::var("CATE_TEST_DIRECT_FORGET_SCOPE").unwrap()).unwrap();
    let mut desktop = DesktopDevice::open(desktop_config(&root, *identity().public_key()))
        .await
        .unwrap();
    assert!(
        desktop
            .workspaces()
            .forget_closed(&DesktopWorkspace::Direct { scope })
            .await
            .unwrap()
    );
    desktop.finish_exit().await.unwrap();
}

async fn finish_open(
    mut opening: DesktopOpeningWorkspace,
    workspaces: &DesktopWorkspaces,
) -> DesktopWorkspaceConnection {
    loop {
        if let Some(prompt) = opening.trust_prompt() {
            opening.answer_trust(prompt, false).unwrap();
        }
        match Box::pin(opening.step(workspaces.host()))
            .await
            .unwrap()
            .unwrap()
        {
            SelectedWorkspaceProgress::HistoryRecorded(result) => {
                result.unwrap();
                return opening.take_connection().unwrap();
            }
            SelectedWorkspaceProgress::Connection(LocalReconnectProgress::ConnectionFailed) => {
                panic!("paired workspace connection failed");
            }
            _ => {}
        }
    }
}
