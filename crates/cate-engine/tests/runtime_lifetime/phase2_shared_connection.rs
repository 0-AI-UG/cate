use super::*;
use cate_desktop::LocalReconnectProgress;
use cate_model::{Batch, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId};
use cate_protocol::DocumentSnapshot;
use cate_test_support::FixtureProcess;

const WAIT: Duration = Duration::from_secs(8);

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
    .expect("client did not negotiate the requested durable workspace generation")
}

#[tokio::test]
async fn deliberate_shared_stop_stays_stopped_until_each_peer_explicitly_retries() {
    let (_fixture, config) = idle_workspace();
    let runtime = config.start_local_terminals().await.unwrap();
    let mut serving = tokio::spawn(runtime.serve(pending()));
    let (mut a, mut b) = tokio::join!(desktop(&config, 41), desktop(&config, 42));
    let initial = ready_snapshot(&mut a, 0, None).await;
    let connection = NegotiatedConnection::connect_client(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        declaration(43),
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
    let (_fixture, config) = idle_workspace();
    let start = || {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        command
            .env_clear()
            .arg("serve")
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(config.runtime.data_root());
        FixtureProcess::spawn(&mut command).unwrap()
    };
    let mut original = start();
    timeout(WAIT, original.read_json(""))
        .await
        .unwrap()
        .unwrap();
    let (mut a, mut b) = tokio::join!(desktop(&config, 48), desktop(&config, 49));
    let panel = PanelId::new("durable-crash-control").unwrap();
    a.submit(Batch {
        operations: vec![Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Surface,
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
    tokio::join!(failed(&mut a), failed(&mut b));
    let mut replacement = start();
    timeout(WAIT, replacement.read_json(""))
        .await
        .unwrap()
        .unwrap();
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
