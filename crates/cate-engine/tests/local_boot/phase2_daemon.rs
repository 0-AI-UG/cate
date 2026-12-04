use super::{Process, declaration, fixture, lifecycle_call, run};
use cate_engine::EngineConfig;
use cate_protocol::{
    ClientFeature, VersionInfo, presence_rpc as presence, runtime_rpc::WorkspaceLocation,
    terminal_rpc as terminal, trust_rpc::TrustChange,
};
use cate_transport::{NegotiatedConnection, connect_local};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

#[test]
fn daemon_readiness_matches_the_private_socket_and_admitted_client() {
    run(async {
        let (_fixture, config) = fixture();
        let mut process = Process::spawn_with_args(&config, &["--new-session"]);
        let ready = process.ready().await;
        let socket = config.runtime.socket();
        assert_eq!(ready["runtime_id"], config.runtime.runtime_id());
        assert_eq!(ready["socket"], socket.to_str().unwrap());
        assert_eq!(
            fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let status_file = config.runtime.status_file();
        let status: serde_json::Value =
            serde_json::from_slice(&fs::read(&status_file).unwrap()).unwrap();
        assert_eq!(status["runtime_id"], ready["runtime_id"]);
        assert_eq!(status["root"], config.runtime.workspace().to_str().unwrap());
        assert_eq!(status["pid"], process.0.id());
        assert_eq!(status["version"], ready["version"]);
        assert_eq!(status["epoch"], ready["epoch"]);
        assert_eq!(status["endpoints"]["local"], ready["socket"]);
        let log = fs::read_to_string(config.runtime.directory().join("runtime.log")).unwrap();
        assert!(log.contains(&format!("{} ready", ready["epoch"].as_str().unwrap())));

        let mut client = declaration();
        client.features = vec!["canvas".into(), "futureFixtureFeature".into()];
        let connection = NegotiatedConnection::connect_client(
            connect_local(&socket).await.unwrap(),
            VersionInfo::default(),
            client.clone(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (mut read, mut write) = connection.into_parts();
        let mut wire = 0;
        assert_eq!(
            lifecycle_call::<WorkspaceLocation>(&mut read, &mut write, &mut wire, &()).await,
            Some(config.runtime.workspace().to_str().unwrap().into())
        );
        lifecycle_call::<presence::Update>(
            &mut read,
            &mut write,
            &mut wire,
            &presence::PresenceReport {
                report: 1,
                viewed: BTreeSet::new(),
                focused: None,
                attention: presence::Attention::Active,
                active: true,
            },
        )
        .await;
        let snapshot = lifecycle_call::<presence::Poll>(
            &mut read,
            &mut write,
            &mut wire,
            &presence::PresencePollRequest { after: None },
        )
        .await;
        assert_eq!(
            snapshot.cursor.epoch.as_str(),
            ready["epoch"].as_str().unwrap()
        );
        let [entry] = snapshot.entries.as_slice() else {
            panic!("expected exactly one admitted client: {snapshot:?}");
        };
        assert_eq!(entry.connection, snapshot.connection);
        assert_eq!(entry.device, snapshot.local_device);
        assert_eq!(entry.name, client.name);
        assert_eq!(entry.features, BTreeSet::from([ClientFeature::Canvas]));
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
        assert!(!socket.exists());
        assert!(!status_file.exists());
    });
}

#[test]
fn a_crashed_outer_runtime_with_a_live_stale_pid_does_not_block_a_nested_workspace() {
    run(async {
        let (_fixture, config) = fixture();
        let mut parent = Process::spawn(&config);
        let ready = parent.ready().await;
        parent.signal(rustix::process::Signal::KILL);
        assert_eq!(parent.exited().await.signal(), Some(9));
        assert!(
            config.runtime.socket().exists(),
            "crash left a real socket inode"
        );
        assert!(connect_local(&config.runtime.socket()).await.is_err());

        let status = config.runtime.status_file();
        let stale = serde_json::to_vec(&serde_json::json!({
            "runtimeId": config.runtime.runtime_id(),
            "root": config.runtime.workspace(),
            "pid": std::process::id(),
            "version": "0",
            "endpoints": {"local": ready["socket"]},
        }))
        .unwrap();
        fs::write(&status, &stale).unwrap();
        fs::set_permissions(&status, fs::Permissions::from_mode(0o600)).unwrap();
        let inner = config.runtime.workspace().join("nested");
        fs::create_dir(&inner).unwrap();
        let child_config = EngineConfig::new(&inner, config.runtime.data_root()).unwrap();
        let mut nested = Process::spawn(&child_config);
        let child_ready = nested.ready().await;
        assert_eq!(child_ready["runtime_id"], child_config.runtime.runtime_id());
        assert_ne!(child_ready["runtime_id"], ready["runtime_id"]);
        let (mut read, mut write) = super::connect(&child_config, true).await;
        let mut wire = 0;
        assert_eq!(
            lifecycle_call::<WorkspaceLocation>(&mut read, &mut write, &mut wire, &()).await,
            Some(inner.to_str().unwrap().into())
        );
        assert_eq!(fs::read(status).unwrap(), stale);
        nested.signal(rustix::process::Signal::TERM);
        assert!(nested.exited().await.success());
    });
}

#[test]
fn a_private_socket_accepts_connections_during_gated_startup_login_capture() {
    run(async {
        let (fixture, config) = fixture();
        let initial = config.start_local_terminals().await.unwrap();
        let trust = initial.trust();
        let expected = trust.snapshot().await.unwrap().cursor;
        assert!(
            trust
                .change(TrustChange {
                    expected,
                    trusted: true
                })
                .await
                .unwrap()
                .trusted
        );
        drop(trust);
        initial.serve(async {}).await.unwrap();

        let home = fixture.root().join("home");
        fs::create_dir(&home).unwrap();
        let shell = fixture.root().join("sh");
        fs::write(
            &shell,
            r#"#!/bin/sh
if [ "$1" = '-ilc' ]; then
    : >"$HOME/entered"
    attempts=0
    while [ "$attempts" -lt 60 ]; do
        if [ -f "$HOME/release" ]; then
            export CATE_TEST_CAPTURED=private-startup-fixture PATH=/usr/bin:/bin
            exec /bin/sh -c "$2"
        fi
        /bin/sleep 0.1
        attempts=$((attempts + 1))
    done
    exit 78
fi
exec /bin/sh "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        let mut process = Process(
            Command::new(env!("CARGO_BIN_EXE_cate-engine"))
                .arg("serve")
                .arg(config.runtime.workspace())
                .arg("--data-root")
                .arg(config.runtime.data_root())
                .arg("--shell")
                .arg(shell)
                .arg("--shell-home")
                .arg(&home)
                .args(["--login-environment-program", "/usr/bin/env"])
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        timeout(Duration::from_secs(4), async {
            while !home.join("entered").exists() {
                if let Some(status) = process.0.try_wait().unwrap() {
                    let mut diagnostic = String::new();
                    process
                        .0
                        .stderr
                        .take()
                        .unwrap()
                        .read_to_string(&mut diagnostic)
                        .unwrap();
                    panic!("engine exited before private login capture: {status}: {diagnostic}");
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("trusted private login capture was not started");
        assert!(!home.join("release").exists());
        let early = timeout(
            Duration::from_secs(1),
            connect_local(&config.runtime.socket()),
        )
        .await
        .expect("bound socket did not complete its connect")
        .expect("the owner has not bound the socket while login capture is blocked");
        drop(early);
        fs::write(home.join("release"), b"").unwrap();
        process.ready().await;
        let (mut read, mut write) = super::connect(&config, true).await;
        let mut wire = 0;
        let captured = timeout(Duration::from_secs(3), async {
            loop {
                let status =
                    lifecycle_call::<terminal::LoginStatus>(&mut read, &mut write, &mut wire, &())
                        .await;
                if status.summary.as_ref().is_some_and(|summary| {
                    summary.outcome != terminal::LoginCaptureOutcome::Pending
                }) {
                    break status;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("private capture did not settle after the shell was released");
        assert!(captured.configured);
        assert!(
            matches!(
                captured.summary.as_ref().unwrap().outcome,
                terminal::LoginCaptureOutcome::Captured { .. }
            ),
            "private login should complete after release: {captured:?}"
        );
        process.signal(rustix::process::Signal::TERM);
        assert!(process.exited().await.success());
    });
}
