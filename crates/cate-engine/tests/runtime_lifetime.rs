#![cfg(unix)]

#[path = "runtime_lifetime/leaving.rs"]
mod leaving;
#[path = "runtime_lifetime/phase2_shared_connection.rs"]
mod phase2_shared_connection;

use cate_client::{DocumentConnectionIssue, ReconnectState};
use cate_desktop::{DocumentTransportError, LocalDocumentSession, LocalReconnectSession};
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::ClientId;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo, runtime_rpc as rpc,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{
    fs, future::pending, io::Write, os::unix::fs::OpenOptionsExt, path::Path, sync::Arc,
    time::Duration,
};
use tokio::time::{Instant, timeout};

fn declaration(key: u8) -> ClientDeclaration {
    ClientDeclaration {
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

fn assert_conflict(result: Result<rpc::LifetimeSnapshot, DocumentTransportError>) {
    assert!(
        matches!(&result,
            Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
                if error.code == RpcErrorCode::Conflict),
        "expected a lifetime policy conflict, got {result:?}"
    );
}

async fn wait_for_automatic_power(desktop: &mut LocalReconnectSession, expected: bool) {
    timeout(Duration::from_secs(3), async {
        loop {
            let power = desktop.runtime_power_status().await.unwrap();
            assert_eq!(power.mode, rpc::KeepAwake::Off);
            if power.automatic == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("automatic power did not follow the lifetime policy");
}

#[tokio::test]
async fn shared_always_available_policy_survives_a_deliberate_stop_and_controls_idle_exit() {
    timeout(Duration::from_secs(15), exercise_lifetime_policy())
        .await
        .expect("native lifetime policy deadline");
}

async fn exercise_lifetime_policy() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let grace = Duration::from_millis(150);
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
    let mut first = desktop(&config, 1).await;
    let original = first.runtime_lifetime_policy().await.unwrap();
    assert!(!original.always_available);
    assert_eq!(original.activity, rpc::LifetimeActivity::default());
    wait_for_automatic_power(&mut first, false).await;
    let original_power = first.runtime_power_status().await.unwrap().cursor();
    assert!(!config.runtime.directory().join("settings.json").exists());
    let mut second = desktop(&config, 2).await;
    let change = rpc::LifetimeChange {
        epoch: original.epoch.clone(),
        expected_revision: original.revision,
        always_available: true,
    };
    let initial_cursor = original.cursor();
    let mut observing = Box::pin(second.poll_runtime_lifetime_policy(&initial_cursor));
    assert!(
        timeout(Duration::from_millis(50), &mut observing)
            .await
            .is_err()
    );
    let updated = first.set_runtime_always_available(&change).await.unwrap();
    assert_eq!(updated.revision, 1);
    assert!(updated.always_available);
    wait_for_automatic_power(&mut first, cfg!(target_os = "macos")).await;
    assert_eq!(
        timeout(Duration::from_secs(2), observing)
            .await
            .unwrap()
            .unwrap(),
        updated
    );
    if cfg!(target_os = "macos") {
        let observed = timeout(
            Duration::from_secs(2),
            second.poll_runtime_power_status(&original_power),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(observed.automatic);
        assert_eq!(observed.revision, original_power.revision);
    }
    // Abandon more polls than the transport can retain as in-flight requests.
    let updated_cursor = updated.cursor();
    for _ in 0..20 {
        assert!(
            timeout(
                Duration::from_millis(30),
                second.poll_runtime_lifetime_policy(&updated_cursor)
            )
            .await
            .is_err()
        );
    }
    assert_eq!(
        second
            .set_runtime_always_available(&rpc::LifetimeChange {
                epoch: updated.epoch.clone(),
                expected_revision: updated.revision,
                always_available: true,
            })
            .await
            .unwrap(),
        updated
    );
    assert_eq!(
        timeout(
            Duration::from_secs(2),
            second.poll_runtime_lifetime_policy(&initial_cursor)
        )
        .await
        .unwrap()
        .unwrap(),
        updated
    );
    assert_conflict(
        second
            .poll_runtime_lifetime_policy(&rpc::LifetimeCursor {
                epoch: updated.epoch.clone(),
                revision: updated.revision + 1,
            })
            .await,
    );
    assert_eq!(
        first.set_runtime_always_available(&change).await.unwrap(),
        updated
    );
    assert_conflict(
        second
            .set_runtime_always_available(&rpc::LifetimeChange {
                always_available: false,
                ..change.clone()
            })
            .await,
    );
    let activity_change = rpc::LifetimeActivityChange {
        epoch: updated.epoch.clone(),
        expected_revision: updated.revision,
        activity: rpc::LifetimeActivity {
            agents: false,
            commands: false,
            clients: false,
        },
    };
    let selected = second
        .set_runtime_lifetime_activity(&activity_change)
        .await
        .unwrap();
    assert!(selected.always_available);
    assert_eq!(selected.activity, activity_change.activity);
    assert_eq!(selected.revision, updated.revision + 1);
    assert_eq!(first.runtime_lifetime_policy().await.unwrap(), selected);
    assert_eq!(
        second
            .set_runtime_lifetime_activity(&activity_change)
            .await
            .unwrap(),
        selected
    );
    assert_conflict(second.set_runtime_always_available(&change).await);
    first.stop();
    second.stop();
    assert!(timeout(grace * 3, &mut serving).await.is_err());
    let stopped = deliberate_stop(&config).await;
    serving.await.unwrap().unwrap();
    assert!(!config.runtime.socket().exists());

    let runtime = config
        .start_local_terminals_resuming(None, stopped.epoch)
        .await
        .unwrap();
    let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
    assert!(timeout(grace * 3, &mut serving).await.is_err());
    let mut desktop = desktop(&config, 1).await;
    let restored = desktop
        .poll_runtime_lifetime_policy(&updated.cursor())
        .await
        .unwrap();
    assert_ne!(restored.epoch, original.epoch);
    assert_eq!(restored.revision, 0);
    assert!(restored.always_available);
    assert_eq!(restored.activity, selected.activity);
    wait_for_automatic_power(&mut desktop, cfg!(target_os = "macos")).await;
    let disable = rpc::LifetimeChange {
        epoch: restored.epoch.clone(),
        expected_revision: restored.revision,
        always_available: false,
    };
    assert_conflict(
        desktop
            .set_runtime_always_available(&rpc::LifetimeChange {
                epoch: original.epoch,
                ..disable.clone()
            })
            .await,
    );
    let settings = config.runtime.directory().join("settings.json");
    let persisted = fs::read(&settings).unwrap();
    let external = br#"{"format":2,"keepRunningWhile":[]}"#;
    fs::write(&settings, external).unwrap();
    assert_conflict(desktop.set_runtime_always_available(&disable).await);
    assert_eq!(desktop.runtime_lifetime_policy().await.unwrap(), restored);
    assert_eq!(fs::read(&settings).unwrap(), external);
    fs::write(settings, persisted).unwrap();
    let disabled = desktop
        .set_runtime_always_available(&disable)
        .await
        .unwrap();
    assert!(!disabled.always_available);
    assert_eq!(disabled.activity, selected.activity);
    wait_for_automatic_power(&mut desktop, false).await;
    desktop.stop();
    timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!config.runtime.socket().exists());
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

#[tokio::test]
async fn validated_external_lifetime_settings_reach_polls_and_idle_admission() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let settings = config.runtime.directory().join("settings.json");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&settings)
            .unwrap()
            .write_all(br#"{"format":1,"keepRunningWhile":["commands","clients","always"]}"#)
            .unwrap();

        let grace = Duration::from_millis(100);
        let mut serving = tokio::spawn(runtime.serve_with_idle(pending(), Some(grace)));
        // The file changed after loading and before the idle grace elapsed.
        assert!(timeout(grace * 4, &mut serving).await.is_err());
        let mut client = desktop(&config, 1).await;
        let retained = client.runtime_lifetime_policy().await.unwrap();
        assert_eq!(retained.revision, 1);
        assert!(retained.always_available);

        let cursor = retained.cursor();
        let mut observing = Box::pin(client.poll_runtime_lifetime_policy(&cursor));
        assert!(
            timeout(Duration::from_millis(30), &mut observing)
                .await
                .is_err()
        );
        let external = br#"{"format":1,"keepRunningWhile":[]}"#;
        fs::write(&settings, external).unwrap();
        let observed = timeout(Duration::from_secs(3), observing)
            .await
            .expect("an external edit must wake the pending policy poll")
            .unwrap();
        assert_eq!(observed.epoch, retained.epoch);
        assert_eq!(observed.revision, retained.revision + 1);
        assert!(!observed.always_available);
        assert!(!observed.activity.commands && !observed.activity.clients);
        assert_eq!(fs::read(&settings).unwrap(), external);
        assert_conflict(
            client
                .set_runtime_always_available(&rpc::LifetimeChange {
                    epoch: retained.epoch,
                    expected_revision: retained.revision,
                    always_available: true,
                })
                .await,
        );
        client.stop();
        timeout(Duration::from_secs(3), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!config.runtime.socket().exists());
    })
    .await
    .expect("native external lifetime settings deadline");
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

#[tokio::test]
async fn lifetime_observers_receive_one_external_change_and_ignore_publication_echoes() {
    timeout(Duration::from_secs(10), async {
        let (_fixture, config) = idle_workspace();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut writer = desktop(&config, 21).await;
        let mut observer = desktop(&config, 22).await;
        let initial = writer.runtime_lifetime_policy().await.unwrap();
        let local = writer
            .set_runtime_lifetime_activity(&rpc::LifetimeActivityChange {
                epoch: initial.epoch,
                expected_revision: initial.revision,
                activity: rpc::LifetimeActivity {
                    agents: false,
                    commands: false,
                    clients: false,
                },
            })
            .await
            .unwrap();
        assert_eq!(
            observer
                .poll_runtime_lifetime_policy(&rpc::LifetimeCursor {
                    epoch: local.epoch.clone(),
                    revision: local.revision - 1,
                })
                .await
                .unwrap(),
            local
        );
        let settings = config.runtime.directory().join("settings.json");
        let published = fs::read(&settings).unwrap();
        let cursor = local.cursor();
        let mut poll = Box::pin(observer.poll_runtime_lifetime_policy(&cursor));
        fs::write(&settings, published).unwrap();
        assert!(
            timeout(Duration::from_millis(1_200), &mut poll)
                .await
                .is_err(),
            "an exact self-publication echo advanced the waiting subscriber"
        );
        fs::write(
            &settings,
            br#"{"format":1,"keepRunningWhile":["commands"]}"#,
        )
        .unwrap();
        let external = timeout(Duration::from_secs(3), poll)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(external.epoch, local.epoch);
        assert_eq!(external.revision, local.revision + 1);
        assert!(external.activity.commands);
        assert!(!external.activity.clients);
        observer.stop();
        writer.stop();

        fs::write(&settings, br#"{"format":1,"keepRunningWhile":["clients"]}"#).unwrap();
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let mut replacement = desktop(&config, 23).await;
        let current = replacement.runtime_lifetime_policy().await.unwrap();
        assert_eq!(current.revision, external.revision + 1);
        assert!(!current.activity.commands);
        assert!(current.activity.clients);
        replacement.stop();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("native settings observer deadline");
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
    observer.runtime_lifetime_policy().await.unwrap();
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
