use super::*;
use cate_desktop::{DeviceIdentity, LocalReconnectProgress, NetworkWorkspaceEndpoint};
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};
use cate_protocol::DocumentSnapshot;
use cate_test_support::FixtureProcess;
use cate_transport::DirectDialer;
use std::net::SocketAddr;

const WAIT: Duration = Duration::from_secs(15);
const LOOPBACK: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

fn paired_peer(
    config: &EngineConfig,
    address: SocketAddr,
    device: &DeviceIdentity,
) -> LocalReconnectSession {
    let runtime_key = cate_engine::read_direct_host_key(config.runtime.directory()).unwrap();
    let endpoint =
        NetworkWorkspaceEndpoint::direct(LOOPBACK, address, runtime_key, device.tls_identity())
            .unwrap();
    LocalReconnectSession::network(
        LocalDocumentSession::new(device.client_id().clone()),
        endpoint,
        device.declaration("Paired peer".into(), vec![]).unwrap(),
    )
}

async fn ready_snapshot(
    client: &mut LocalReconnectSession,
    sequence: u64,
    old_epoch: Option<&cate_model::EpochId>,
) -> DocumentSnapshot {
    timeout(WAIT, async {
        loop {
            if matches!(client.state(), ReconnectState::Live { .. })
                && let Some(view) = client.session().core().projection()
                && view.pending().next().is_none()
                && view.confirmed().durable_through == sequence
                && old_epoch != Some(&view.confirmed().epoch)
            {
                return view.confirmed().clone();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{} did not negotiate durable sequence {sequence} after {old_epoch:?}: {:?}",
            client.session().core().client().as_str(),
            client.state()
        )
    })
}

#[tokio::test]
async fn deliberate_shared_stop_stays_stopped_until_each_peer_explicitly_retries() {
    let (fixture, config) = idle_workspace();
    let device = DeviceIdentity::open(fixture.root().join("remote-device"))
        .await
        .unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let access = runtime.configure_manual_direct(LOOPBACK).await.unwrap();
    assert!(access.approve(device.public_key()).await.unwrap());
    let address = access.local_addr();
    drop(access);
    let mut serving = tokio::spawn(runtime.serve(pending()));
    let mut a = desktop(&config, 41).await;
    let mut b = paired_peer(&config, address, &device);
    let initial = ready_snapshot(&mut a, 0, None).await;
    assert_eq!(ready_snapshot(&mut b, 0, None).await, initial);
    let runtime_key = cate_engine::read_direct_host_key(config.runtime.directory()).unwrap();
    let stop_dialer = DirectDialer::bind(LOOPBACK, &device.tls_identity(), runtime_key).unwrap();
    let (transport, connection) = stop_dialer
        .connect_session(
            address,
            VersionInfo::default(),
            device
                .declaration("Paired stop request".into(), vec![])
                .unwrap(),
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
    let (mut read, mut write) = connection.into_parts();
    write
        .enqueue(&Frame::Control(
            rpc::StopReadiness::request(1, &()).unwrap(),
        ))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response {
        id: 1,
        reply: Reply::Ok(value),
    })) = read.next_frame().await.unwrap()
    else {
        panic!("missing shared stop state");
    };
    let readiness = rpc::StopReadiness::decode_output(value).unwrap();
    assert_eq!(readiness.epoch, initial.epoch);
    assert_eq!(readiness.readiness, rpc::Readiness::Shared);
    assert_eq!(readiness.clients, 3);
    write
        .enqueue(&Frame::Control(
            rpc::CommitConfirmedStop::request(2, &readiness).unwrap(),
        ))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response {
        id: 2,
        reply: Reply::Ok(value),
    })) = read.next_frame().await.unwrap()
    else {
        panic!("missing confirmed shared stop receipt");
    };
    assert_eq!(
        rpc::CommitConfirmedStop::decode_output(value).unwrap(),
        rpc::UpdateOutcome::Committed
    );
    drop((read, write));
    drop((transport, stop_dialer));
    timeout(WAIT, &mut serving).await.unwrap().unwrap().unwrap();
    async fn stopped(client: &mut LocalReconnectSession, epoch: &cate_model::EpochId) {
        timeout(WAIT, async {
            while client.stopped_runtime().is_none() {
                client.step().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(matches!(client.state(), ReconnectState::Stopped));
        assert_eq!(&client.stopped_runtime().unwrap().epoch, epoch);
    }
    tokio::join!(
        stopped(&mut a, &initial.epoch),
        stopped(&mut b, &initial.epoch)
    );
    assert_eq!(
        cate_foundation::read_workspace_stop(&config.runtime)
            .unwrap()
            .unwrap()
            .epoch,
        initial.epoch
    );

    let mut runtime = config
        .start_local_terminals_resuming(None, initial.epoch.clone())
        .await
        .unwrap();
    let replacement_access = timeout(WAIT, async {
        loop {
            match runtime.configure_manual_direct(address).await {
                Ok(access) => break access,
                // Quinn can still be draining the old endpoint after shutdown.
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(error) => panic!("replacement Direct listener failed: {error}"),
            }
        }
    })
    .await
    .expect("the stopped Direct listener should release its port");
    assert_eq!(replacement_access.local_addr(), address);
    drop(replacement_access);
    runtime.complete_explicit_start().await.unwrap();
    let (stop, ending) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { ending.await.unwrap() }));
    assert!(config.runtime.socket().exists());
    assert!(
        cate_foundation::read_workspace_stop(&config.runtime)
            .unwrap()
            .is_none()
    );
    for client in [&mut a, &mut b] {
        assert!(!client.wake().unwrap());
        assert!(
            timeout(Duration::from_millis(300), client.step())
                .await
                .is_err(),
            "a stopped peer should not start a dial after the runtime returns"
        );
        assert!(matches!(client.state(), ReconnectState::Stopped));
    }
    a.retry().unwrap();
    let a_snapshot = ready_snapshot(&mut a, 0, Some(&initial.epoch)).await;
    assert!(matches!(b.state(), ReconnectState::Stopped));
    b.retry().unwrap();
    assert_eq!(
        ready_snapshot(&mut b, 0, Some(&initial.epoch)).await,
        a_snapshot
    );
    drop((a, b));
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn two_native_peers_automatically_reconnect_after_an_actual_runtime_crash() {
    shared_runtime_crash(false).await;
}

#[tokio::test]
#[ignore = "gap: shared-direct-reconnect-after-runtime-crash"]
async fn a_local_and_paired_peer_reconnect_after_a_runtime_crash() {
    shared_runtime_crash(true).await;
}

async fn shared_runtime_crash(paired: bool) {
    let (fixture, config) = idle_workspace();
    let device = if paired {
        let device = DeviceIdentity::open(fixture.root().join("remote-device"))
            .await
            .unwrap();
        let mut setup = config.start_local_terminals().await.unwrap();
        let access = setup.configure_manual_direct(LOOPBACK).await.unwrap();
        assert!(access.approve(device.public_key()).await.unwrap());
        Some(device)
    } else {
        None
    };
    let start = |address: Option<SocketAddr>| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        command
            .env_clear()
            .arg("serve")
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(config.runtime.data_root());
        if let Some(address) = address {
            command.arg("--direct-bind").arg(address.to_string());
        }
        FixtureProcess::spawn(&mut command).unwrap()
    };
    let mut original = start(paired.then_some(LOOPBACK));
    let ready = timeout(WAIT, original.read_json(""))
        .await
        .unwrap()
        .unwrap();
    let address = ready["direct"].as_str().map(|value| value.parse().unwrap());
    let mut a = desktop(&config, 48).await;
    let mut b = if let Some(device) = &device {
        paired_peer(&config, address.unwrap(), device)
    } else {
        desktop(&config, 49).await
    };
    assert_eq!(
        ready_snapshot(&mut b, 0, None).await,
        ready_snapshot(&mut a, 0, None).await
    );
    let panel = PanelId::new("durable-crash-control").unwrap();
    a.submit(Batch {
        operations: vec![Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "before crash".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }],
        discard: Default::default(),
    })
    .unwrap();
    let (a_before, b_before) = tokio::join!(
        ready_snapshot(&mut a, 1, None),
        ready_snapshot(&mut b, 1, None)
    );
    assert_eq!(a_before, b_before);
    assert_eq!(b_before.document.panels[&panel].kind, PanelKind::Terminal);
    original.kill().unwrap();
    assert!(
        !timeout(WAIT, original.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert!(
        cate_foundation::read_workspace_stop(&config.runtime)
            .unwrap()
            .is_none()
    );
    async fn failed(client: &mut LocalReconnectSession) {
        timeout(WAIT, async {
            while client.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
        })
        .await
        .unwrap();
        assert!(client.stopped_runtime().is_none());
    }
    failed(&mut a).await;
    let mut replacement = start(address);
    let ready = timeout(WAIT, replacement.read_json(""))
        .await
        .unwrap()
        .unwrap();
    if let Some(address) = address {
        assert_eq!(ready["direct"], address.to_string());
    }
    let (new_a, new_b) = tokio::join!(
        ready_snapshot(&mut a, 1, Some(&a_before.epoch)),
        ready_snapshot(&mut b, 1, Some(&a_before.epoch)),
    );
    assert_eq!(new_a, new_b);
    assert_eq!(new_a.document, a_before.document);
    assert_eq!(new_a.client_counters, a_before.client_counters);
    b.submit(Batch {
        operations: vec![Operation::SetTitle {
            id: panel.clone(),
            title: "after automatic reconnect".into(),
        }],
        discard: Default::default(),
    })
    .unwrap();
    let (final_a, final_b) = tokio::join!(
        ready_snapshot(&mut a, 2, None),
        ready_snapshot(&mut b, 2, None)
    );
    assert_eq!(final_a, final_b);
    assert_eq!(
        final_a.document.panels[&panel].title,
        "after automatic reconnect"
    );
    assert_eq!(final_a.client_counters[b.session().core().client()], 1);
    drop((a, b));
    let pid = rustix::process::Pid::from_raw(replacement.id().try_into().unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(
        timeout(WAIT, replacement.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}
