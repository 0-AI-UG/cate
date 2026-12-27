use super::*;
use cate_desktop::{
    DesktopDevice, DesktopDeviceConfig, DesktopOpeningWorkspace, DesktopWorkspace,
    DesktopWorkspaceConnection, DesktopWorkspaces, SelectedWorkspaceProgress,
    join_direct_workspace,
};
use cate_foundation::{paths::DataPaths, sha256_hex_digest};
use std::{num::NonZeroU64, path::PathBuf};
use tokio::process::Command;

#[path = "desktop_join/phase2_workspace_list.rs"]
mod phase2_workspace_list;
#[path = "desktop_join/phase2_workspace_opening.rs"]
mod phase2_workspace_opening;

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
        let invite = access.invite_portable(None).unwrap();
        let location = DesktopWorkspace::Direct {
            scope: invite.workspace,
            workspace: None,
        };
        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let opening = navigation.begin_workspace_open(window).unwrap();
        let opening = Box::pin(pair_and_open(
            opening,
            workspaces,
            invite,
            Instant::now() + WAIT,
        ))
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
        workspaces
            .forget_computer(&location.computer_key())
            .await
            .unwrap();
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

async fn rebind_fixture_listener(
    runtime: &mut cate_engine::LocalRuntime,
    address: SocketAddr,
    host: &DirectIdentity,
) -> DirectRuntimeAccess {
    timeout(WAIT, async {
        loop {
            match runtime.configure_direct(address, host).await {
                Ok(access) => break access,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(error) => panic!("could not restore the fixture's direct listener: {error}"),
            }
        }
    })
    .await
    .expect("the stopped fixture listener did not release its port")
}

/// Pairs as "Connect to a computer" does, then opens what it listed.
async fn pair_and_open(
    opening: cate_desktop::DesktopWindowOpening,
    workspaces: &DesktopWorkspaces,
    invitation: cate_protocol::pairing::DirectInvitation,
    deadline: Instant,
) -> Result<DesktopOpeningWorkspace, cate_desktop::DocumentTransportError> {
    let location = DesktopWorkspace::Direct {
        scope: invitation.workspace,
        workspace: None,
    };
    workspaces.pairing().pair(invitation, deadline).await?;
    opening
        .open_saved(workspaces, &location, None, deadline)
        .await
}

async fn open_invited_desktop(
    workspaces: &DesktopWorkspaces,
    access: &DirectRuntimeAccess,
) -> DesktopWorkspaceConnection {
    let offered = access.invite_portable(None).unwrap();
    let code = cate_desktop::format_direct_invitation(&offered).unwrap();
    let invitation = cate_desktop::parse_direct_invitation(&code).unwrap();
    let mut navigation = workspaces.navigation().await.unwrap();
    let window = NonZeroU64::MIN;
    navigation.open_window(window, None).unwrap();
    let opening = navigation.begin_workspace_open(window).unwrap();
    let opening = Box::pin(pair_and_open(
        opening,
        workspaces,
        invitation,
        Instant::now() + WAIT,
    ))
    .await
    .unwrap();
    finish_open(opening, workspaces).await
}

#[tokio::test]
async fn a_third_desktop_joins_by_code_and_watches_the_pty() {
    use cate_model::{CanvasId, Dock, NodeId, Rect};
    use cate_protocol::{
        pairing::format_direct_device_key, terminal_rpc as terminal, terminal_screen::Size,
    };
    timeout(Duration::from_secs(25), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"still connected").unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut owner = local(&config, &host).await;
        let trust = owner.call::<trust::Snapshot>(&()).await;
        assert!(
            owner
                .call::<trust::Change>(&trust::TrustChange {
                    expected: trust.cursor,
                    trusted: true,
                })
                .await
                .trusted
        );

        let snapshot = owner.snapshot().await;
        let panel = PanelId::new("shared-terminal").unwrap();
        let canvas = CanvasId::new("shared-canvas").unwrap();
        let canvas_panel = PanelId::new("shared-canvas-panel").unwrap();
        let node = NodeId::new("shared-terminal-node").unwrap();
        let create = DocumentMutation {
            epoch: snapshot.epoch.clone(),
            base_sequence: snapshot.sequence,
            key: OperationKey {
                client: ClientId::new("host-fixture").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: canvas_panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Canvas,
                            title: "Shared Canvas".into(),
                            canvas: Some(canvas.clone()),
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::window(WindowId::main()),
                    },
                    Operation::CreatePanel {
                        id: panel.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Shared fixture terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: DockId::new("terminal-stack").unwrap(),
                            rect: Rect { x: 100.0, y: 100.0, width: 640.0, height: 480.0 },
                        },
                    },
                ],
                discard: Default::default(),
            },
        };
        assert!(matches!(
            owner.call::<document::Apply>(&create).await,
            document::DocumentRpcResult::Value(_)
        ));
        let sessions = owner.call::<terminal::Sessions>(&()).await;
        let session = sessions
            .sessions
            .into_iter()
            .find(|session| session.id.panel == panel)
            .unwrap();
        let launch = owner
            .call::<terminal::Launch>(&terminal::LaunchRequest {
                session: session.id,
                operation: 1,
                program: FilePath::Utf8("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "printf 'shared screen\n'; read number; printf 'over-the-lan-%s\n' \"$((number * 7))\"; read hold".into(),
                ],
                environment: Default::default(),
                size: Size {
                    rows: 8,
                    cols: 40,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 24,
                palette: terminal::LaunchPalette {
                    ansi: [[0; 3]; 16],
                    foreground: [255; 3],
                    background: [0; 3],
                    cursor: [255; 3],
                },
            })
            .await;
        let terminal::LaunchOutcome::Started { terminal } = launch.outcome else {
            panic!("the shared fixture terminal did not launch");
        };

        let release = identity();
        let b_root = scratch.root().join("b");
        let c_root = scratch.root().join("c");
        fs::create_dir(&b_root).unwrap();
        fs::create_dir(&c_root).unwrap();
        for root in [&b_root, &c_root] {
            cate_foundation::prepare_private_directory(&root.join("empty-engine-root")).unwrap();
        }
        let mut b = DesktopDevice::open(desktop_config(&b_root, *release.public_key()))
            .await
            .unwrap();
        let mut c = DesktopDevice::open(desktop_config(&c_root, *release.public_key()))
            .await
            .unwrap();
        let b_key = format_direct_device_key(b.workspaces().identity().public_key()).unwrap();
        let c_key = format_direct_device_key(c.workspaces().identity().public_key()).unwrap();
        let mut b_connection = open_invited_desktop(b.workspaces(), &access).await;
        assert!(matches!(b_connection, DesktopWorkspaceConnection::Direct(_)));
        assert_eq!(
            owner.call::<runtime_rpc::DirectAccess>(&()).await.approved_devices,
            std::slice::from_ref(&b_key)
        );
        let mut c_connection = open_invited_desktop(c.workspaces(), &access).await;
        let surviving = b_connection.client_mut().unwrap();
        let revoked = c_connection.client_mut().unwrap();
        assert_eq!(desktop_file(surviving).await, b"still connected");
        assert_eq!(desktop_file(revoked).await, b"still connected");
        let document = revoked.session().core().projection().unwrap().visible();
        assert_eq!(document.panels[&panel].title, "Shared fixture terminal");
        assert_eq!(document.panels[&canvas_panel].canvas.as_ref(), Some(&canvas));
        assert!(matches!(
            &document.canvases[&canvas].nodes[&node].dock,
            Dock::Stack { panels, .. } if panels == std::slice::from_ref(&panel)
        ));
        let view = revoked.open_screen(terminal).unwrap();
        wait_for_network_terminal_text(revoked, view, "shared screen").await;
        let input = owner
            .call::<terminal::Control>(&terminal::TerminalCommand {
                epoch: snapshot.epoch,
                sequence: 1,
                terminal,
                action: terminal::TerminalAction::Input { bytes: b"6\r".to_vec() },
            })
            .await;
        assert_eq!(input.outcome, terminal::TerminalOutcome::Input { accepted: 2 });
        wait_for_network_terminal_text(revoked, view, "over-the-lan-42").await;
        let admitted = owner.call::<runtime_rpc::DirectAccess>(&()).await;
        assert!(admitted.approved_devices.contains(&b_key));
        assert!(admitted.approved_devices.contains(&c_key));
        assert_eq!(
            owner.call::<runtime_rpc::StopReadiness>(&()).await.clients,
            3
        );

        assert!(
            access
                .revoke(c.workspaces().identity().public_key())
                .await
                .unwrap()
        );
        while revoked.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
        assert!(!matches!(revoked.state(), ReconnectState::Live { .. }));
        assert!(matches!(surviving.state(), ReconnectState::Live { .. }));
        assert_eq!(desktop_file(surviving).await, b"still connected");
        assert_eq!(
            owner
                .call::<runtime_rpc::DirectAccess>(&())
                .await
                .approved_devices,
            [b_key]
        );

        drop((b_connection, c_connection));
        b.finish_exit().await.unwrap();
        c.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("shared desktop admission and revocation fixture deadline");
}

async fn wait_for_network_terminal_text(
    client: &mut LocalReconnectSession,
    view: cate_client::ScreenViewId,
    expected: &str,
) {
    timeout(WAIT, async {
        loop {
            if let Some(frame) = client.session().screens().frame(view) {
                let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
                if text.contains(expected) {
                    return;
                }
            }
            assert_ne!(
                client.step().await.unwrap(),
                LocalReconnectProgress::ConnectionFailed
            );
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the invited desktop did not render {expected:?}"));
}

#[tokio::test]
async fn a_revoked_paired_desktop_reports_refusal_instead_of_retrying() {
    use cate_client::ConnectionFailure;
    let (state, failure) = timeout(Duration::from_secs(20), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"admitted before revocation").unwrap();
        cate_foundation::prepare_private_directory(&scratch.root().join("empty-engine-root"))
            .unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("data")).unwrap();
        let host = identity();
        let release = identity();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut device = DesktopDevice::open(desktop_config(scratch.root(), *release.public_key()))
            .await
            .unwrap();
        let mut connection = open_invited_desktop(device.workspaces(), &access).await;
        let session = connection.client_mut().unwrap();
        assert_eq!(desktop_file(session).await, b"admitted before revocation");

        assert!(
            access
                .revoke(device.workspaces().identity().public_key())
                .await
                .unwrap()
        );
        let _ = timeout(WAIT, async {
            while !matches!(session.state(), ReconnectState::Blocked { .. }) {
                session.step().await.unwrap();
            }
        })
        .await;
        let state = session.state();
        let failure = session.failure().map(ToString::to_string);
        drop(connection);
        device.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        (state, failure)
    })
    .await
    .expect("paired desktop refusal fixture deadline");

    assert_eq!(
        state,
        ReconnectState::Blocked {
            reason: ConnectionFailure::Denied
        },
        "revocation must stop reconnect attempts and expose refusal, got {failure:?}"
    );
}

#[tokio::test]
async fn a_restored_paired_desktop_reconnects_to_the_same_runtime_after_it_goes_offline() {
    timeout(Duration::from_secs(30), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"before offline").unwrap();
        cate_foundation::prepare_private_directory(&scratch.root().join("empty-engine-root"))
            .unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let host = identity();
        let release = identity();
        let device_config = || desktop_config(scratch.root(), *release.public_key());
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let address = access.local_addr();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let mut first = DesktopDevice::open(device_config()).await.unwrap();
        let mut joined = open_invited_desktop(first.workspaces(), &access).await;
        assert_eq!(
            desktop_file(joined.client_mut().unwrap()).await,
            b"before offline"
        );
        let saved = joined.location();
        drop(joined);
        first.finish_exit().await.unwrap();
        drop(first);

        let mut restored = DesktopDevice::open(device_config()).await.unwrap();
        let workspaces = restored.workspaces();
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            std::slice::from_ref(&saved)
        );
        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let opening = navigation.begin_workspace_open(window).unwrap();
        let opening = opening
            .open_saved(workspaces, &saved, None, Instant::now() + WAIT)
            .await
            .unwrap();
        let mut connection = finish_open(opening, workspaces).await;
        assert_eq!(connection.location(), saved);
        let session = connection.client_mut().unwrap();
        assert_eq!(desktop_file(session).await, b"before offline");

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        loop {
            let progress = session.step().await.unwrap();
            if progress == LocalReconnectProgress::ConnectionFailed {
                break;
            }
        }
        assert!(!matches!(session.state(), ReconnectState::Live { .. }));
        assert_eq!(
            workspaces.history().list().await.unwrap().sidebar,
            std::slice::from_ref(&saved)
        );
        let next_window = NonZeroU64::new(2).unwrap();
        navigation.open_window(next_window, None).unwrap();
        assert!(navigation.begin_workspace_open(next_window).is_ok());

        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = rebind_fixture_listener(&mut runtime, address, &host).await;
        assert_eq!(access.local_addr(), address);
        fs::write(workspace.join("network.bin"), b"after reconnect").unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        assert_eq!(desktop_file(session).await, b"after reconnect");
        assert!(session.connection_problem().is_none());
        assert_eq!(connection.location(), saved);
        drop(connection);
        restored.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("paired desktop offline recovery fixture deadline");
}

/// A paired computer cannot start the runtime: an open that meets it on its
/// way out waits for the one its host starts next.
#[tokio::test]
async fn a_paired_workspace_opened_while_its_runtime_stops_connects_to_the_next_one() {
    timeout(Duration::from_secs(30), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"before the stop").unwrap();
        cate_foundation::prepare_private_directory(&scratch.root().join("empty-engine-root"))
            .unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let host = identity();
        let release = identity();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let address = access.local_addr();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let mut device = DesktopDevice::open(desktop_config(scratch.root(), *release.public_key()))
            .await
            .unwrap();
        let workspaces = device.workspaces();
        let joined = open_invited_desktop(workspaces, &access).await;
        let saved = joined.location();
        drop(joined);

        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let opening = navigation.begin_workspace_open(window).unwrap();
        stop.send(()).unwrap();
        let mut opening = opening
            .open_saved(workspaces, &saved, None, Instant::now() + WAIT)
            .await
            .unwrap();
        let restart = async {
            serving.await.unwrap().unwrap();
            fs::write(workspace.join("network.bin"), b"after the stop").unwrap();
            let mut runtime = config.start_local_terminals().await.unwrap();
            rebind_fixture_listener(&mut runtime, address, &host).await;
            let (stop, stopped) = oneshot::channel::<()>();
            let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
            (stop, serving)
        };
        let opened = async {
            loop {
                if let Some(prompt) = opening.trust_prompt() {
                    opening.answer_trust(prompt, false).unwrap();
                }
                let progress = Box::pin(opening.step(workspaces.host())).await.unwrap();
                if let Some(SelectedWorkspaceProgress::HistoryRecorded(result)) = progress {
                    result.unwrap();
                    break opening.take_connection().unwrap();
                }
            }
        };
        let (mut connection, (stop, serving)) = tokio::join!(opened, restart);
        assert_eq!(connection.location(), saved);
        let session = connection.client_mut().unwrap();
        assert_eq!(desktop_file(session).await, b"after the stop");
        drop(connection);
        device.finish_exit().await.unwrap();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("paired reopen deadline");
}

#[tokio::test]
#[ignore = "gap: paired-desktop-deliberate-stop-notice"]
async fn a_joined_desktop_confirms_stop_and_both_clients_wait_for_an_explicit_restart() {
    use cate_protocol::runtime_rpc::{Readiness, UpdateOutcome};
    timeout(Duration::from_secs(30), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"running").unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("data")).unwrap();
        let host = identity();
        let release = identity();
        let mut running = config.start_local_terminals().await.unwrap();
        let access = running.configure_direct(loopback(), &host).await.unwrap();
        let address = access.local_addr();
        let serving = tokio::spawn(running.serve(std::future::pending()));

        let a_root = scratch.root().join("a");
        let b_root = scratch.root().join("b");
        for root in [&a_root, &b_root] {
            fs::create_dir(root).unwrap();
            cate_foundation::prepare_private_directory(&root.join("empty-engine-root")).unwrap();
        }
        let mut first = DesktopDevice::open(desktop_config(&a_root, *release.public_key()))
            .await
            .unwrap();
        let mut second = DesktopDevice::open(desktop_config(&b_root, *release.public_key()))
            .await
            .unwrap();
        let mut first_connection = open_invited_desktop(first.workspaces(), &access).await;
        let mut second_connection = open_invited_desktop(second.workspaces(), &access).await;
        assert_eq!(
            desktop_file(first_connection.client_mut().unwrap()).await,
            b"running"
        );
        assert_eq!(
            desktop_file(second_connection.client_mut().unwrap()).await,
            b"running"
        );

        let window = NonZeroU64::MIN;
        let location = second_connection.location();
        let mut navigation = second.workspaces().navigation().await.unwrap();
        navigation.open_window(window, Some(&location)).unwrap();
        let request = second_connection
            .request_runtime_stop(&mut navigation, window)
            .await
            .unwrap();
        assert_eq!(request.readiness(), Readiness::Shared);
        assert_eq!(request.clients(), 2);
        assert_eq!(
            second_connection
                .answer_runtime_stop(request, true)
                .await
                .unwrap(),
            Some(UpdateOutcome::Committed)
        );
        let stopped = cate_foundation::read_workspace_stop(&config.runtime)
            .unwrap()
            .unwrap();
        for connection in [&mut first_connection, &mut second_connection] {
            let client = connection.client_mut().unwrap();
            let observed = timeout(WAIT, async {
                while client.stopped_runtime().is_none() {
                    client.step().await.unwrap();
                }
            })
            .await;
            assert!(
                observed.is_ok(),
                "a joined desktop did not receive the deliberate stop notice: {:?} ({:?})",
                client.state(),
                client.failure()
            );
            assert_eq!(client.stopped_runtime().unwrap(), &stopped);
            assert_eq!(client.state(), ReconnectState::Stopped);
            assert!(!client.wake().unwrap());
        }
        serving.await.unwrap().unwrap();
        assert!(!config.runtime.socket().exists());
        assert_eq!(
            cate_foundation::read_workspace_stop(&config.runtime)
                .unwrap()
                .unwrap(),
            stopped
        );
        drop((first_connection, second_connection));

        let mut restarted = config
            .start_local_terminals_resuming(None, stopped.epoch.clone())
            .await
            .unwrap();
        let access = rebind_fixture_listener(&mut restarted, address, &host).await;
        assert_eq!(access.local_addr(), address);
        fs::write(workspace.join("network.bin"), b"explicit restart").unwrap();
        let (stop, stopping) = oneshot::channel();
        let serving = tokio::spawn(restarted.serve(async { stopping.await.unwrap() }));
        for device in [&mut first, &mut second] {
            let workspaces = device.workspaces();
            let mut navigation = workspaces.navigation().await.unwrap();
            navigation.open_window(window, Some(&location)).unwrap();
            let opening = navigation.begin_workspace_open(window).unwrap();
            let opening =
                Box::pin(opening.open_saved(workspaces, &location, None, Instant::now() + WAIT))
                    .await
                    .unwrap();
            let mut restored = finish_open(opening, workspaces).await;
            assert_eq!(
                desktop_file(restored.client_mut().unwrap()).await,
                b"explicit restart"
            );
            drop(restored);
            device.finish_exit().await.unwrap();
        }
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("shared desktop deliberate stop and restart fixture deadline");
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires the compiled native Bonjour helper and macOS DNS-SD daemon"]
async fn paired_desktop_reopens_after_bonjour_address_changes() {
    use cate_desktop::{DesktopBonjourConfig, parse_direct_invitation};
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
                acknowledged: true,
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
        let location = DesktopWorkspace::Direct {
            scope,
            workspace: None,
        };
        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, None).unwrap();
        let pending = navigation.begin_workspace_open(window).unwrap();
        let opening = Box::pin(pair_and_open(
            pending,
            workspaces,
            invitation,
            Instant::now() + WAIT,
        ))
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
        let invite = access.invite_portable(None).unwrap();
        let scope = invite.workspace;
        let location = DesktopWorkspace::Direct {
            scope,
            workspace: None,
        };
        let pairing = data
            .device
            .join("direct-pairings")
            .join(sha256_hex_digest(scope));
        workspaces
            .pairing()
            .pair(invite, Instant::now() + WAIT)
            .await
            .unwrap();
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
                "desktop_join::forget_computer_in_second_process",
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
        let replacement = access.invite_portable(None).unwrap();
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
async fn forget_computer_in_second_process() {
    let root = PathBuf::from(std::env::var_os("CATE_TEST_DIRECT_FORGET_ROOT").unwrap());
    let scope =
        serde_json::from_str(&std::env::var("CATE_TEST_DIRECT_FORGET_SCOPE").unwrap()).unwrap();
    let mut desktop = DesktopDevice::open(desktop_config(&root, *identity().public_key()))
        .await
        .unwrap();
    let workspace = DesktopWorkspace::Direct {
        scope,
        workspace: None,
    };
    desktop
        .workspaces()
        .forget_computer(&workspace.computer_key())
        .await
        .unwrap();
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

#[tokio::test]
async fn a_stopped_paired_workspace_declines_start_on_the_guest_and_stays_stopped() {
    use cate_desktop::DocumentTransportError;

    timeout(Duration::from_secs(18), async {
        let scratch = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = scratch.root().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("network.bin"), b"paired workspace").unwrap();
        let release = identity();
        let device_config = desktop_config(scratch.root(), *release.public_key());
        cate_foundation::prepare_private_directory(&device_config.engine_root).unwrap();
        let config = EngineConfig::new(&workspace, &scratch.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        let (_stop, stopped) = oneshot::channel::<()>();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut device = DesktopDevice::open(device_config).await.unwrap();
        let workspaces = device.workspaces();
        let mut guest = open_invited_desktop(workspaces, &access).await;
        assert_eq!(
            desktop_file(guest.client_mut().unwrap()).await,
            b"paired workspace"
        );
        let location = guest.location();
        assert!(matches!(location, DesktopWorkspace::Direct { .. }));

        let mut owner = local(&config, &host).await;
        let readiness = owner.call::<runtime_rpc::StopReadiness>(&()).await;
        assert_eq!(readiness.clients, 2);
        assert_eq!(
            owner
                .call::<runtime_rpc::CommitConfirmedStop>(&readiness)
                .await,
            runtime_rpc::UpdateOutcome::Committed
        );
        let client = guest.client_mut().unwrap();
        let notice = loop {
            match client.step().await.unwrap() {
                LocalReconnectProgress::RuntimeStopped => {
                    break client.stopped_runtime().cloned();
                }
                LocalReconnectProgress::ConnectionFailed => break None,
                _ => {}
            }
        };
        println!(
            "paired reconnect observed stop notification: {}",
            notice.is_some()
        );
        drop(guest);
        drop(owner);
        serving.await.unwrap().unwrap();
        let stopped = cate_foundation::read_workspace_stop(&config.runtime)
            .unwrap()
            .expect("the host's confirmed stop must persist");
        assert_eq!(stopped.epoch, readiness.epoch);
        if let Some(notice) = notice {
            assert_eq!(notice, stopped);
        }

        let window = NonZeroU64::MIN;
        let mut navigation = workspaces.navigation().await.unwrap();
        navigation.open_window(window, Some(&location)).unwrap();
        let start = navigation
            .begin_workspace_start(window, stopped.clone())
            .unwrap();
        let result = Box::pin(start.start(workspaces, None, Instant::now() + WAIT)).await;
        assert!(
            matches!(
                result,
                Err(DocumentTransportError::Io(error))
                    if error.kind() == io::ErrorKind::Unsupported
                        && error.to_string() == "start the workspace on its computer"
            ),
            "guest Start must fail at the native workspace action boundary"
        );
        assert_eq!(workspaces.host().tracked_jobs().unwrap(), 0);
        assert_eq!(
            cate_foundation::read_workspace_stop(&config.runtime).unwrap(),
            Some(stopped)
        );
        assert!(!config.runtime.socket().exists());
        drop(navigation);
        device.finish_exit().await.unwrap();
    })
    .await
    .expect("paired stopped workspace fixture deadline");
}
