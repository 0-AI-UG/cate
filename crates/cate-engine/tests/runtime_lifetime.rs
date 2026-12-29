#![cfg(unix)]

#[path = "runtime_lifetime/leaving.rs"]
mod leaving;
#[path = "runtime_lifetime/phase2_shared_connection.rs"]
mod phase2_shared_connection;

#[cfg(target_os = "macos")]
use cate_client::DocumentConnectionIssue;
use cate_client::ReconnectState;
#[cfg(target_os = "macos")]
use cate_desktop::DocumentTransportError;
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::ClientId;
#[cfg(target_os = "macos")]
use cate_protocol::RpcErrorCode;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo, runtime_rpc as rpc,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{fs, future::pending, path::Path, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

fn declaration(key: u8) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: vec![key],
        name: format!("lifetime-fixture-{key}"),
        features: vec![],
    }
}

async fn desktop(config: &EngineConfig, key: u8) -> LocalReconnectSession {
    let mut desktop = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(format!("fixture-{key}")).unwrap()),
        config.runtime.socket(),
        declaration(key),
    );
    while !matches!(desktop.state(), ReconnectState::Live { .. }) {
        desktop.step().await.unwrap();
    }
    desktop
}

#[cfg(target_os = "macos")]
async fn deliberate_stop(config: &EngineConfig) -> rpc::StopStatus {
    let connection = NegotiatedConnection::connect_client(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        declaration(3),
        Instant::now() + Duration::from_secs(3),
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
        panic!("missing stop readiness");
    };
    let status = rpc::StopReadiness::decode_output(value).unwrap();
    assert_eq!(status.readiness, rpc::Readiness::Idle);
    write
        .enqueue(&Frame::Control(
            rpc::CommitIdleStop::request(2, &status).unwrap(),
        ))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Response {
        id: 2,
        reply: Reply::Ok(value),
    })) = read.next_frame().await.unwrap()
    else {
        panic!("missing stop reply");
    };
    assert_eq!(
        rpc::CommitIdleStop::decode_output(value).unwrap(),
        rpc::UpdateOutcome::Committed
    );
    status
}

#[tokio::test]
async fn an_idle_runtime_releases_its_workspace_endpoint_after_the_grace_period() {
    let (_fixture, config) = idle_workspace();
    let runtime = config.start_local_terminals().await.unwrap();
    let grace = Duration::from_secs(1);
    let started = Instant::now();
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));

    assert!(
        timeout(grace - Duration::from_millis(200), &mut serving)
            .await
            .is_err()
    );
    assert!(config.runtime.socket().exists());
    timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(started.elapsed() >= grace);
    assert!(!config.runtime.socket().exists());
    assert!(connect_local(&config.runtime.socket()).await.is_err());
}

#[tokio::test]
async fn an_admitted_client_cancels_the_idle_deadline_and_departure_starts_a_full_grace_period() {
    let (_fixture, config) = idle_workspace();
    let runtime = config.start_local_terminals().await.unwrap();
    let grace = Duration::from_secs(2);
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
    tokio::time::sleep(grace / 2).await;
    let mut client = timeout(grace / 2, desktop(&config, 8)).await.unwrap();
    assert!(timeout(grace, &mut serving).await.is_err());
    assert!(matches!(client.state(), ReconnectState::Live { .. }));

    let departing = Instant::now();
    client.stop();
    assert!(
        timeout(grace - Duration::from_millis(250), &mut serving)
            .await
            .is_err()
    );
    timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(departing.elapsed() >= grace);
    assert!(!config.runtime.socket().exists());
}

#[tokio::test]
async fn a_command_started_during_idle_grace_keeps_the_runtime_alive_until_a_fresh_grace() {
    use cate_engine::TrustedProcessSpec;
    use cate_protocol::trust_rpc::TrustChange;
    use tokio::time::timeout_at;

    timeout(Duration::from_secs(12), async {
        let (_fixture, config) = idle_workspace();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let activity = trust.process_activity();
        assert_eq!(*activity.borrow(), 0);

        let grace = Duration::from_secs(2);
        let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
        let initial_deadline = Instant::now() + grace;
        assert!(timeout(grace / 2, &mut serving).await.is_err());

        // Admit a native child through the existing trust owner without
        // connecting a client that could cancel the idle countdown itself.
        let child = timeout_at(
            initial_deadline,
            trust.start_process(TrustedProcessSpec {
                program: "/bin/sleep".into(),
                args: vec!["30".into()],
                environment: Default::default(),
            }),
        )
        .await
        .expect("the process must start within the first grace period")
        .unwrap();
        assert!(Instant::now() < initial_deadline);
        assert_eq!(*activity.borrow(), 1);
        assert!(
            timeout(grace + Duration::from_millis(250), &mut serving)
                .await
                .is_err()
        );
        assert!(config.runtime.socket().exists());

        let releasing = Instant::now();
        let status = trust.stop_process(child.id()).await.unwrap();
        assert_eq!(status.pid, child.pid());
        assert!(status.exit.is_some());
        assert_eq!(*activity.borrow(), 0);
        drop(child);
        drop(trust);

        assert!(
            timeout_at(releasing + grace - Duration::from_millis(200), &mut serving)
                .await
                .is_err(),
            "a released process must leave a fresh full grace period"
        );
        assert!(config.runtime.socket().exists());
        timeout(grace + Duration::from_secs(2), serving)
            .await
            .expect("the newly idle runtime must exit")
            .unwrap()
            .unwrap();
        assert!(releasing.elapsed() >= grace);
        assert!(!config.runtime.socket().exists());
    })
    .await
    .expect("native idle-retention deadline");
}

fn idle_workspace() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    (fixture, config)
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn an_idle_macos_runtime_advertises_keep_awake_without_holding_an_assertion() {
    timeout(Duration::from_secs(8), async {
        let (_fixture, config) = idle_workspace();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut client = desktop(&config, 1).await;

        let status = client.runtime_power_status().await.unwrap();
        assert!(status.supported);
        assert_eq!(status.mode, rpc::KeepAwake::Off);
        assert_eq!(status.revision, 0);
        assert_eq!(status.expires_at_ms, None);
        assert!(!status.automatic);

        client.stop();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("native power capability deadline");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn timed_keep_awake_retains_an_idle_runtime_then_expires() {
    timeout(Duration::from_secs(12), exercise_power_policy())
        .await
        .expect("native keep-awake deadline");
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "gap: runtime-keep-awake-admits-nonpreset-duration"]
async fn keep_awake_rejects_the_legacy_seven_minute_request() {
    timeout(Duration::from_secs(8), async {
        let (_fixture, config) = idle_workspace();
        let guard = Arc::new(PanelDocumentGuard::stateless().unwrap());
        let runtime = config.start_local(guard).await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut owner = desktop(&config, 1).await;
        let initial = owner.runtime_power_status().await.unwrap();
        let change = rpc::PowerChange {
            epoch: initial.epoch.clone(),
            expected_revision: initial.revision,
            mode: rpc::KeepAwake::Timed { seconds: 7 * 60 },
        };
        let result = owner.set_runtime_keep_awake(&change).await;
        let status = owner.runtime_power_status().await.unwrap();
        owner.stop();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();

        assert!(
            matches!(&result, Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
                if error.code == RpcErrorCode::InvalidRequest),
            "seven minutes should be rejected without a power change, got {result:?}"
        );
        assert_eq!(status, initial);
    })
    .await
    .expect("native keep-awake validation deadline");
}

#[cfg(target_os = "macos")]
async fn exercise_power_policy() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let wall_deadline = |seconds| {
        (SystemTime::now() + Duration::from_secs(seconds))
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()
    };
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    let guard = Arc::new(PanelDocumentGuard::stateless().unwrap());
    let runtime = config.start_local(guard.clone()).await.unwrap();
    let mut serving =
        tokio::spawn(runtime.serve_with_idle(pending(), Some(Duration::from_millis(150))));
    let mut owner = desktop(&config, 1).await;
    let initial = owner.runtime_power_status().await.unwrap();
    assert!(initial.supported);
    assert_eq!(initial.mode, rpc::KeepAwake::Off);
    assert_eq!(initial.expires_at_ms, None);
    let mut observer = desktop(&config, 2).await;
    let initial_cursor = initial.cursor();

    // The desktop routes open power controls while continuing to issue workspace
    // requests. Hiding the controls must retire an exact observation before
    // showing them again.
    assert!(observer.observe_power(Some(initial_cursor.clone())));
    observer.runtime_workspace_location().await.unwrap();
    assert!(observer.take_power_reply().is_none());
    observer.cancel_power_observation();
    assert!(observer.observe_power(None));
    let reopened = timeout(Duration::from_secs(3), async {
        loop {
            if let Some(reply) = observer.take_power_reply() {
                break reply.unwrap();
            }
            observer.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(reopened, initial);

    for _ in 0..20 {
        assert!(
            timeout(
                Duration::from_millis(30),
                observer.poll_runtime_power_status(&initial_cursor)
            )
            .await
            .is_err()
        );
    }
    let mut next = Box::pin(observer.poll_runtime_power_status(&initial_cursor));
    assert!(timeout(Duration::from_millis(50), &mut next).await.is_err());
    let change = rpc::PowerChange {
        epoch: initial.epoch,
        expected_revision: initial.revision,
        mode: rpc::KeepAwake::UntilStopped,
    };
    let awake = owner.set_runtime_keep_awake(&change).await.unwrap();
    assert_eq!(awake.mode, rpc::KeepAwake::UntilStopped);
    assert_eq!(awake.expires_at_ms, None);
    assert_eq!(
        timeout(Duration::from_secs(2), next)
            .await
            .unwrap()
            .unwrap(),
        awake
    );
    assert_eq!(owner.set_runtime_keep_awake(&change).await.unwrap(), awake);
    let before = wall_deadline(30 * 60);
    let scheduled = owner
        .set_runtime_keep_awake(&rpc::PowerChange {
            epoch: awake.epoch.clone(),
            expected_revision: awake.revision,
            mode: rpc::KeepAwake::Timed { seconds: 30 * 60 },
        })
        .await
        .unwrap();
    assert_eq!(scheduled.mode, rpc::KeepAwake::Timed { seconds: 30 * 60 });
    assert!(
        (before..=wall_deadline(30 * 60)).contains(&u128::from(scheduled.expires_at_ms.unwrap()))
    );
    assert_eq!(
        observer
            .poll_runtime_power_status(&awake.cursor())
            .await
            .unwrap(),
        scheduled
    );
    let off = owner
        .set_runtime_keep_awake(&rpc::PowerChange {
            epoch: scheduled.epoch.clone(),
            expected_revision: scheduled.revision,
            mode: rpc::KeepAwake::Off,
        })
        .await
        .unwrap();
    assert_eq!(off.mode, rpc::KeepAwake::Off);
    assert_eq!(off.expires_at_ms, None);
    assert_eq!(
        observer
            .poll_runtime_power_status(&scheduled.cursor())
            .await
            .unwrap(),
        off
    );
    assert!(
        matches!(owner.set_runtime_keep_awake(&rpc::PowerChange { epoch: off.epoch.clone(), expected_revision: off.revision, mode: rpc::KeepAwake::Timed { seconds: 0 } }).await,
        Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error))) if error.code == RpcErrorCode::InvalidRequest)
    );
    let timed_change = rpc::PowerChange {
        epoch: off.epoch,
        expected_revision: off.revision,
        mode: rpc::KeepAwake::Timed { seconds: 2 },
    };
    let before = wall_deadline(2);
    let timed = owner.set_runtime_keep_awake(&timed_change).await.unwrap();
    assert_eq!(timed.mode, rpc::KeepAwake::Timed { seconds: 2 });
    let expires_at = u128::from(timed.expires_at_ms.unwrap());
    assert!((before..=wall_deadline(2)).contains(&expires_at));
    assert_eq!(
        owner.set_runtime_keep_awake(&timed_change).await.unwrap(),
        timed
    );
    observer.stop();
    owner.stop();
    assert!(
        timeout(Duration::from_millis(400), &mut serving)
            .await
            .is_err()
    );
    let mut observer = desktop(&config, 2).await;
    assert_eq!(observer.runtime_power_status().await.unwrap(), timed);
    let expired = timeout(
        Duration::from_secs(4),
        observer.poll_runtime_power_status(&timed.cursor()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(expired.mode, rpc::KeepAwake::Off);
    assert_eq!(expired.expires_at_ms, None);
    assert_eq!(expired.revision, timed.revision + 1);
    observer.stop();
    timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!config.runtime.socket().exists());

    let runtime = config.start_local(guard).await.unwrap();
    let mut serving = tokio::spawn(runtime.serve(pending()));
    let mut new_owner = desktop(&config, 1).await;
    let fresh = new_owner.runtime_power_status().await.unwrap();
    assert_eq!(fresh.mode, rpc::KeepAwake::Off);
    assert_eq!(fresh.expires_at_ms, None);
    assert_ne!(fresh.epoch, timed.epoch);
    assert_eq!(
        new_owner
            .poll_runtime_power_status(&timed.cursor())
            .await
            .unwrap(),
        fresh
    );
    assert!(matches!(
        new_owner.poll_runtime_power_status(&rpc::PowerCursor {
            revision: fresh.revision + 1,
            ..fresh.cursor()
        }).await,
        Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
            if error.code == RpcErrorCode::Conflict
    ));
    assert_eq!(
        new_owner
            .set_runtime_keep_awake(&rpc::PowerChange {
                epoch: fresh.epoch,
                expected_revision: fresh.revision,
                mode: rpc::KeepAwake::UntilStopped,
            })
            .await
            .unwrap()
            .mode,
        rpc::KeepAwake::UntilStopped
    );
    new_owner.stop();
    assert!(
        timeout(Duration::from_millis(250), &mut serving)
            .await
            .is_err()
    );
    deliberate_stop(&config).await;
    serving.await.unwrap().unwrap();
    assert!(!config.runtime.socket().exists());
}
