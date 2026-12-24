#![cfg(unix)]
#[cfg(target_os = "macos")]
#[path = "bridge/ssh_tunnel.rs"]
mod ssh_tunnel;

use cate_engine::{EngineConfig, connect_or_start_local};
use cate_foundation::{
    EngineReleaseManifest, EngineRetirement, SigningKey, VerifiedEngineRelease,
    engine_release_signing_message, prepare_private_directory,
};
use cate_protocol::{
    ClientDeclaration, HelloInfo, Message, Reply, VersionInfo, document_rpc as rpc,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection};
use std::{
    fs,
    future::Future,
    io,
    os::fd::OwnedFd,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    fs::File,
    time::{Instant, timeout},
};

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(30), test)
                .await
                .expect("bridge test deadline");
        });
}
#[derive(Default)]
struct OwnedProcess(Option<Child>);
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl OwnedProcess {
    async fn exited(&mut self, deadline: Duration) -> std::process::ExitStatus {
        timeout(deadline, async {
            loop {
                if let Some(status) = self.0.as_mut().unwrap().try_wait().unwrap() {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("process exit deadline")
    }
    fn pipes(&mut self) -> (FrameReader<File>, FrameWriter<File>) {
        let child = self.0.as_mut().unwrap();
        let input: OwnedFd = child.stdin.take().unwrap().into();
        let output: OwnedFd = child.stdout.take().unwrap().into();
        (
            FrameReader::new(File::from_std(output.into())),
            FrameWriter::new(File::from_std(input.into())),
        )
    }
}
fn fixture() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("project ' ; $() spaced");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
fn bridge(config: &EngineConfig) -> OwnedProcess {
    OwnedProcess(Some(
        Command::new(env!("CARGO_BIN_EXE_cate-engine"))
            .arg("bridge")
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(&config.data.root)
            .arg("--idle-timeout-seconds")
            .arg("1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ))
}
fn declaration() -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![19],
        name: "bridge fixture".into(),
        features: vec![],
    }
}
async fn hello(read: &mut FrameReader<File>, write: &mut FrameWriter<File>) -> VersionInfo {
    write
        .enqueue(&Frame::Control(Message::Hello {
            version: HelloInfo {
                version: VersionInfo::default(),
                client: Some(declaration()),
                bulk: None,

                caller: None,
                tunnel: None,
            },
        }))
        .unwrap();
    write.flush().await.unwrap();
    let Some(Frame::Control(Message::Hello { version })) = read.next_frame().await.unwrap() else {
        panic!("stdout must contain only native protocol frames")
    };
    version.version
}
async fn seed(config: &EngineConfig) {
    seed_document(
        config,
        cate_model::Batch {
            operations: vec![cate_model::Operation::CreatePanel {
                id: cate_model::PanelId::new("saved").unwrap(),
                panel: cate_model::Panel {
                    kind: cate_model::PanelKind::Editor,
                    title: "saved".into(),
                    canvas: None,
                    worktree: None,
                    fields: std::collections::BTreeMap::from([(
                        "data".into(),
                        serde_json::json!("x".repeat(500_000)),
                    )]),
                },
                target: cate_model::PlacementTarget::Window {
                    window: cate_model::WindowId::main(),
                    stack: cate_model::DockId::new("main").unwrap(),
                },
            }],
            discard: Default::default(),
        },
    )
    .await;
}

async fn seed_document(config: &EngineConfig, batch: cate_model::Batch) {
    struct Guard;
    impl cate_engine::DocumentGuard for Guard {
        fn check(&self, _: cate_model::Change<'_>) -> Result<(), cate_model::DocumentError> {
            Ok(())
        }
    }
    let owner = config
        .acquire_local_endpoint()
        .unwrap()
        .start_document(std::sync::Arc::new(Guard))
        .await
        .unwrap();
    let snapshot = owner.handle.snapshot().await.unwrap();
    owner
        .handle
        .apply(cate_protocol::DocumentMutation {
            epoch: snapshot.epoch.clone(),
            base_sequence: 0,
            key: cate_protocol::OperationKey {
                client: cate_model::ClientId::new("seed").unwrap(),
                counter: 1,
            },
            batch,
        })
        .await
        .unwrap();
    owner.handle.shutdown().await.unwrap();
    owner.task.await.unwrap().unwrap();
    drop(owner.handle);
    drop(owner.endpoint);
}
#[test]
fn real_stdio_pipes_forward_admission_and_remote_close_with_stdin_still_open() {
    run(async {
        let (_fixture, config) = fixture();
        seed(&config).await;
        let mut engine = OwnedProcess::default();
        let first = connect_or_start_local(
            &config,
            Path::new(env!("CARGO_BIN_EXE_cate-engine")),
            &mut engine.0,
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        let child_pid =
            rustix::process::Pid::from_raw(engine.0.as_ref().unwrap().id().try_into().unwrap())
                .unwrap();
        assert_eq!(rustix::process::getsid(Some(child_pid)).unwrap(), child_pid);
        assert_eq!(
            rustix::process::getpgid(Some(child_pid)).unwrap(),
            child_pid
        );
        let keepalive = NegotiatedConnection::connect_client(
            first,
            VersionInfo::default(),
            declaration(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let (mut keep_read, mut keep_write) = keepalive.into_parts();
        keep_write
            .enqueue(&Frame::Control(Message::Request {
                id: 1,
                method: cate_protocol::api::VERSION.into(),
                params: serde_json::Value::Null,
            }))
            .unwrap();
        keep_write.flush().await.unwrap();
        assert!(matches!(
            keep_read.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                reply: Reply::Ok(_),
                ..
            }))
        ));
        let mut process = bridge(&config);
        let (mut read, mut write) = process.pipes();
        assert_eq!(hello(&mut read, &mut write).await, VersionInfo::default());
        write
            .enqueue(&Frame::Control(Message::Request {
                id: 1,
                method: rpc::SUBSCRIBE.into(),
                params: serde_json::json!({"subscription":1}),
            }))
            .unwrap();
        write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(value),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("expected subscription response");
        };
        let cate_protocol::DocumentRpcResult::<cate_protocol::DocumentSubscribed>::Bulk(handle) =
            serde_json::from_value(value).unwrap()
        else {
            panic!("expected snapshot handle");
        };
        let mut download = bridge(&config);
        let (mut bulk_read, mut bulk_write) = download.pipes();
        bulk_write
            .enqueue(&Frame::Control(Message::Hello {
                version: HelloInfo {
                    version: VersionInfo::default(),
                    client: Some(declaration()),
                    bulk: Some(Box::new(handle.clone())),

                    caller: None,
                    tunnel: None,
                },
            }))
            .unwrap();
        bulk_write.flush().await.unwrap();
        assert!(matches!(
            bulk_read.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Hello { .. }))
        ));
        let bytes = cate_transport::BulkChannel::from_parts(bulk_read, bulk_write)
            .unwrap()
            .receive(
                Vec::new(),
                handle.descriptor,
                cate_transport::BulkTransferLimits {
                    max_bytes: rpc::MAX_DOCUMENT_BULK_BYTES,
                    idle_timeout: Duration::from_secs(3),
                },
                std::future::pending(),
            )
            .await
            .unwrap();
        let document: cate_protocol::DocumentSubscribed = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(document.snapshot.sequence, 1);
        assert_eq!(document.snapshot.document.panels[&cate_model::PanelId::new("saved").unwrap()].fields["data"].as_str().unwrap().len(),500_000);
        assert!(download.exited(Duration::from_secs(3)).await.success());
        drop(keep_read);
        drop(keep_write);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(
            engine.0.as_mut().unwrap().try_wait().unwrap().is_none(),
            "an admitted client retains its runtime"
        );
        // Invalid RPC direction closes the real server stream. Keep the child's
        // stdin pipe open to prove a blocked stdin worker cannot hang exit.
        write
            .enqueue(&Frame::Control(Message::Cancel { id: 1 }))
            .unwrap();
        write.flush().await.unwrap();
        write.enqueue(&Frame::Binary(vec![1, 2, 3].into())).unwrap();
        write.flush().await.unwrap();
        let closed = read.next_frame().await;
        assert!(matches!(closed, Ok(None) | Err(_)));
        process.exited(Duration::from_secs(3)).await;
        drop(write);
        drop(read);
        assert!(engine.exited(Duration::from_secs(4)).await.success());
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn machine_installer_streams_a_signed_build_and_bridge_launches_it_only_when_needed() {
    exercise_machine_installer(false);
}

#[test]
#[ignore = "gap: machine-install-live-byte-progress"]
fn machine_install_reports_partial_bytes_before_the_verified_ready_status() {
    exercise_machine_installer(true);
}

fn exercise_machine_installer(expect_partial_progress: bool) {
    use cate_protocol::RpcMethod;
    use cate_transport::machine::{MachineTarget, SshTarget};
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    fn machine_command(
        verb: &str,
        config: &EngineConfig,
        root: &Path,
        build: &str,
        key: &str,
    ) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cate-engine"));
        command
            .arg(verb)
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(&config.data.root)
            .arg("--install-root")
            .arg(root)
            .arg("--build")
            .arg(build)
            .arg("--release-key")
            .arg(key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn installer(mut command: Command) -> (OwnedProcess, File, BufReader<File>) {
        let mut child = command.spawn().unwrap();
        let input: OwnedFd = child.stdin.take().unwrap().into();
        let output: OwnedFd = child.stdout.take().unwrap().into();
        (
            OwnedProcess(Some(child)),
            File::from_std(input.into()),
            BufReader::new(File::from_std(output.into())),
        )
    }

    async fn header(input: &mut File, manifest: &[u8], signature: &[u8]) {
        input
            .write_all(&u32::try_from(manifest.len()).unwrap().to_be_bytes())
            .await
            .unwrap();
        input.write_all(manifest).await.unwrap();
        input.write_all(signature).await.unwrap();
        input.flush().await.unwrap();
    }

    async fn status(output: &mut BufReader<File>) -> serde_json::Value {
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).await.unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    run(async {
        let (fixture, config) = fixture();
        let source = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_UPDATE_SOURCE_ENGINE").expect("use cargo xtask test"),
        );
        let root = fixture.root().join("machine engine ' installs");
        let expected = VersionInfo {
            product: std::env::var("CATE_TEST_UPDATE_SOURCE_VERSION").unwrap(),
            build: Some(Box::new(cate_protocol::BuildInfo {
                id: Some("cate-test-update-source".into()),
                ..Default::default()
            })),
            ..VersionInfo::default()
        };
        let build = expected.build.as_ref().unwrap();
        let (binary_size, digest) =
            cate_foundation::sha256_reader(fs::File::open(&source).unwrap()).unwrap();
        let manifest = EngineReleaseManifest {
            format: 1,
            build: build.id.clone().unwrap(),
            version: expected.product.clone(),
            compatibility: expected.compatibility,
            target: build.target.clone(),
            binary_size,
            binary_sha256: cate_foundation::sha256_hex_digest(digest),
        };
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let signature = key
            .sign(&engine_release_signing_message(&bytes).unwrap())
            .unwrap();
        let hex: String = key
            .public_key()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let release = VerifiedEngineRelease::verify(
            &bytes,
            &signature,
            key.public_key(),
            &manifest.build,
            &manifest.target,
        )
        .unwrap();
        let command = || machine_command("install-engine", &config, &root, &manifest.build, &hex);

        if expect_partial_progress {
            let (mut child, mut input, mut output) = installer(command());
            header(&mut input, &bytes, &signature).await;
            assert_eq!(status(&mut output).await["status"], "upload");
            let mut binary = File::open(&source).await.unwrap();
            let mut chunk = [0; 64 * 1024];
            assert!(manifest.binary_size > chunk.len() as u64);
            binary.read_exact(&mut chunk).await.unwrap();
            input.write_all(&chunk).await.unwrap();
            input.flush().await.unwrap();
            let has_observation = match timeout(Duration::from_millis(300), output.fill_buf()).await
            {
                Ok(Ok(slice)) => {
                    assert!(
                        !slice.is_empty(),
                        "the installer exited during an incomplete upload"
                    );
                    true
                }
                Ok(Err(error)) => panic!("read the partial installer observation: {error}"),
                Err(_) => false,
            };
            let observed = if has_observation {
                Some(status(&mut output).await)
            } else {
                None
            };
            assert!(!root.join(&manifest.build).exists());
            let remaining = tokio::io::copy(&mut binary, &mut input).await.unwrap();
            assert_eq!(remaining + chunk.len() as u64, manifest.binary_size);
            drop(input);
            let ready = status(&mut output).await;
            assert_eq!(
                serde_json::from_value::<cate_protocol::MachineInstallStatus>(ready).unwrap(),
                cate_protocol::MachineInstallStatus::Ready { version: expected }
            );
            assert!(child.exited(Duration::from_secs(5)).await.success());
            assert!(root.join(&manifest.build).is_dir());
            println!(
                "verified install transferred {} of {} signed bytes during its first step; partial observation={observed:?}; exact Ready followed the remainder",
                chunk.len(),
                manifest.binary_size
            );
            assert_eq!(
                observed
                    .as_ref()
                    .and_then(|value| value["received"].as_u64()),
                Some(chunk.len() as u64),
                "received byte counts should be observable while a machine installation is still active"
            );
            return;
        }

        let (mut child, mut input, _output) = installer(command());
        header(&mut input, &bytes, &[0; 64]).await;
        drop(input);
        assert!(!child.exited(Duration::from_secs(5)).await.success());
        assert!(!root.exists());

        let (mut child, mut input, mut output) = installer(command());
        header(&mut input, &bytes, &signature).await;
        assert_eq!(status(&mut output).await["status"], "upload");
        input.write_all(b"truncated").await.unwrap();
        drop(input);
        assert!(!child.exited(Duration::from_secs(5)).await.success());
        assert!(!root.join(&manifest.build).exists());

        let truncated = fixture.root().join("truncated-engine");
        fs::write(&truncated, b"truncated").unwrap();
        assert_eq!(
            cate_desktop::install_machine_engine(
                &mut tokio::process::Command::from(command()),
                &release,
                &truncated,
                Instant::now() + Duration::from_secs(10),
            )
            .await
            .unwrap_err()
            .kind(),
            io::ErrorKind::Other,
        );
        assert!(!root.join(&manifest.build).exists());
        assert!(fs::read_dir(&root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".engine-stage-")
        }));

        assert_eq!(
            cate_desktop::install_machine_engine(
                &mut tokio::process::Command::from(command()),
                &release,
                &source,
                Instant::now() + Duration::from_secs(10),
            )
            .await
            .unwrap(),
            cate_desktop::MachineInstallOutcome::Uploaded,
        );
        assert!(!config.runtime.directory().exists());

        assert_eq!(
            cate_desktop::install_machine_engine(
                &mut tokio::process::Command::from(command()),
                &release,
                &fixture.root().join("source-no-longer-available"),
                Instant::now() + Duration::from_secs(10),
            )
            .await
            .unwrap(),
            cate_desktop::MachineInstallOutcome::Reused,
        );

        let bridge = |build| {
            OwnedProcess(Some(
                machine_command("bridge", &config, &root, build, &hex)
                    .arg("--idle-timeout-seconds")
                    .arg("1")
                    .spawn()
                    .unwrap(),
            ))
        };
        let mut first = bridge(&manifest.build);
        let (mut first_read, mut first_write) = first.pipes();
        assert_eq!(hello(&mut first_read, &mut first_write).await, expected);
        assert_eq!(release.retire(&root).unwrap(), EngineRetirement::InUse);
        let mut second = bridge("missing-different-build");
        let (mut second_read, mut second_write) = second.pipes();
        assert_eq!(hello(&mut second_read, &mut second_write).await, expected);
        drop((first_write, second_write));
        assert!(first.exited(Duration::from_secs(5)).await.success());
        assert!(second.exited(Duration::from_secs(5)).await.success());
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let script = fixture.root().join("machine ssh launcher");
        fs::write(
            &script,
            r#"#!/bin/sh
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
case "$4" in *"'install-engine'"*) printf '%s\n' install >>"$0.calls";; esac
exec /bin/sh -c "$4"
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let calls = fixture.root().join("machine ssh launcher.calls");
        let selected_root = fixture.root().join("orchestrated 'install");
        let mut launcher = cate_desktop::MachineWorkspaceLauncher {
            target: MachineTarget::Ssh(SshTarget {
                destination: "fixture".into(),
                port: None,
                identity_file: None,
                jump: None,
            }),
            launcher: script,
            bootstrap: env!("CARGO_BIN_EXE_cate-engine").into(),
            askpass: None,
            workspace: config.runtime.workspace().to_str().unwrap().into(),
            data_root: config.data.root.to_str().unwrap().into(),
            install_root: selected_root.to_str().unwrap().into(),
            idle_timeout_seconds: std::num::NonZeroU16::new(1).unwrap(),
        };
        let incomplete = selected_root.join(&manifest.build);
        prepare_private_directory(&incomplete).unwrap();
        assert!(
            launcher
                .open(
                    &release,
                    key.public_key(),
                    &source,
                    declaration(),
                    Instant::now() + Duration::from_secs(5)
                )
                .await
                .is_err()
        );
        assert!(!calls.exists());
        fs::remove_dir(&incomplete).unwrap();

        let connected = launcher
            .open(
                &release,
                key.public_key(),
                &source,
                declaration(),
                Instant::now() + Duration::from_secs(12),
            )
            .await
            .unwrap();
        assert_eq!(connected.peer_version(), &expected);
        let (mut child, connection) = connected.into_parts();
        let (mut read, mut write) = connection.into_parts();
        write
            .enqueue(&Frame::Control(rpc::Snapshot::request(1, &()).unwrap()))
            .unwrap();
        write.flush().await.unwrap();
        assert!(matches!(
            read.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(_)
            }))
        ));
        assert_eq!(fs::read_to_string(&calls).unwrap(), "install\n");

        let unused_root = fixture.root().join("missing-on-reuse");
        launcher.install_root = unused_root.to_str().unwrap().into();
        let existing = launcher
            .open(
                &release,
                key.public_key(),
                &fixture.root().join("absent-binary"),
                declaration(),
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(existing.peer_version(), &expected);
        assert_eq!(fs::read_to_string(&calls).unwrap(), "install\n");
        assert!(!unused_root.exists());
        drop((existing, read, write));
        assert!(
            timeout(Duration::from_secs(5), child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    });
}

fn signed_fixture_release(
    source: &Path,
    version: VersionInfo,
    key: &SigningKey,
) -> VerifiedEngineRelease {
    let build = version.build.unwrap();
    let (binary_size, digest) =
        cate_foundation::sha256_reader(fs::File::open(source).unwrap()).unwrap();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: build.id.expect("use cargo xtask test"),
        version: version.product,
        compatibility: version.compatibility,
        target: build.target,
        binary_size,
        binary_sha256: cate_foundation::sha256_hex_digest(digest),
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    VerifiedEngineRelease::verify(
        &bytes,
        &signature,
        key.public_key(),
        &manifest.build,
        &manifest.target,
    )
    .unwrap()
}

fn fixture_machine_launcher(
    fixture: &TestRun,
    config: &EngineConfig,
    source: &Path,
) -> cate_desktop::MachineWorkspaceLauncher {
    use cate_transport::machine::{MachineTarget, SshTarget};
    use std::os::unix::fs::PermissionsExt;
    let script = fixture.root().join("machine ssh launcher");
    fs::write(
        &script,
        r#"#!/bin/sh
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
case "$4" in
    *"'--existing-only'"*) printf '%s\n' attach >>"$0.calls";;
    *"'install-engine'"*) printf '%s\n' install >>"$0.calls";;
    *) printf '%s\n' startup >>"$0.calls";;
esac
exec /bin/sh -c "$4"
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    cate_desktop::MachineWorkspaceLauncher {
        target: MachineTarget::Ssh(SshTarget {
            destination: "fixture".into(),
            port: None,
            identity_file: None,
            jump: None,
        }),
        launcher: script,
        bootstrap: source.to_str().unwrap().into(),
        askpass: None,
        workspace: config.runtime.workspace().to_str().unwrap().into(),
        data_root: config.data.root.to_str().unwrap().into(),
        install_root: fixture.root().join("install").to_str().unwrap().into(),
        idle_timeout_seconds: std::num::NonZeroU16::new(2).unwrap(),
    }
}

#[test]
fn machine_workspace_session_transfers_bulk_and_reconnects_to_the_live_runtime() {
    use cate_client::ReconnectState;
    use cate_desktop::{DocumentTransportProgress, LocalReconnectProgress};
    use cate_model::{
        Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget,
    };

    run(async {
        let (fixture, config) = fixture();
        let stack = DockId::new("main").unwrap();
        let operations = (0..90)
            .map(|index| Operation::CreatePanel {
                id: PanelId::new(format!("seed-{index}")).unwrap(),
                panel: Panel {
                    kind: PanelKind::Surface,
                    title: "\u{1}".repeat(1024),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: if index == 0 {
                    PlacementTarget::Window {
                        window: cate_model::WindowId::main(),
                        stack: stack.clone(),
                    }
                } else {
                    PlacementTarget::Tab {
                        stack: stack.clone(),
                        index,
                    }
                },
            })
            .collect();
        seed_document(
            &config,
            Batch {
                operations,
                discard: Default::default(),
            },
        )
        .await;
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(source, VersionInfo::default(), &key);
        let launcher = fixture_machine_launcher(&fixture, &config, source);
        let calls = fixture.root().join("machine ssh launcher.calls");
        let client = cate_desktop::LocalDocumentSession::open_recoverable(
            ClientId::new("machine-session").unwrap(),
            config.runtime.runtime_id().to_owned(),
            fixture.root().join("journal"),
        )
        .await
        .unwrap();
        let mut driver = launcher
            .open_session(
                client,
                &release,
                key.public_key(),
                source,
                declaration(),
                Instant::now() + Duration::from_secs(12),
            )
            .await
            .unwrap();
        let mut downloaded = false;
        while !matches!(driver.state(), ReconnectState::Live { .. }) {
            let progress = driver.step().await.unwrap();
            assert_ne!(
                progress,
                LocalReconnectProgress::ConnectionFailed,
                "{:?}",
                driver.failure()
            );
            downloaded |= progress
                == LocalReconnectProgress::Document(DocumentTransportProgress::BulkCompleted);
        }
        assert!(downloaded);
        let confirmed = driver.session().core().projection().unwrap().confirmed();
        let epoch = confirmed.epoch.clone();
        assert_eq!(confirmed.sequence, 1);

        let panel = PanelId::new("surface").unwrap();
        let create = Operation::CreatePanel {
            id: panel.clone(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "bridge edit".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::Tab {
                stack: DockId::new("main").unwrap(),
                index: 1,
            },
        };
        let mut batch = Batch {
            operations: vec![
                create,
                Operation::SetTitle {
                    id: panel.clone(),
                    title: String::new(),
                },
            ],
            discard: Default::default(),
        };
        let full = Operation::SetTitle {
            id: panel,
            title: "\u{1}".repeat(1024),
        };
        let max_batch = cate_protocol::MAX_CONTROL_BYTES - 1;
        let overhead = serde_json::to_vec(&batch).unwrap().len();
        let each = serde_json::to_vec(&full).unwrap().len() + 1;
        let repeats = (max_batch - overhead) / each;
        if let Operation::SetTitle { title, .. } = &mut batch.operations[1] {
            *title = "\u{1}".repeat(((max_batch - overhead) % each / 6).min(1024));
        }
        batch.operations.extend(std::iter::repeat_n(full, repeats));
        driver.submit(batch).unwrap();
        let mut uploaded = false;
        loop {
            let projection = driver.session().core().projection().unwrap();
            if projection.confirmed().durable_through == 2 && projection.pending().count() == 0 {
                break;
            }
            for edit in projection.pending() {
                assert!(edit.issue.is_none(), "{:?}", edit.issue);
            }
            let progress = timeout(Duration::from_secs(6), driver.step())
                .await
                .expect("machine upload progress deadline")
                .unwrap();
            assert_ne!(
                progress,
                LocalReconnectProgress::ConnectionFailed,
                "{:?}",
                driver.failure()
            );
            uploaded |= progress
                == LocalReconnectProgress::Document(DocumentTransportProgress::UploadCompleted);
        }
        assert!(uploaded);

        driver.retry().unwrap();
        assert_eq!(
            driver.step().await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        assert_eq!(
            driver.step().await.unwrap(),
            LocalReconnectProgress::TransportConnected
        );
        while !matches!(driver.state(), ReconnectState::Live { .. }) {
            assert_ne!(
                driver.step().await.unwrap(),
                LocalReconnectProgress::ConnectionFailed,
                "{:?}",
                driver.failure()
            );
        }
        let confirmed = driver.session().core().projection().unwrap().confirmed();
        assert_eq!(confirmed.sequence, 2);
        assert_eq!(confirmed.epoch, epoch);
        let started = fs::read_to_string(&calls).unwrap();
        assert_eq!(started.lines().filter(|line| *line == "startup").count(), 2);
        assert_eq!(started.lines().filter(|line| *line == "install").count(), 1);
        assert!(started.lines().filter(|line| *line == "attach").count() >= 3);

        driver.stop();
        driver.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        driver.retry().unwrap();
        assert_eq!(
            driver.step().await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        assert_eq!(
            driver.step().await.unwrap(),
            LocalReconnectProgress::ConnectionFailed
        );
        assert!(!config.runtime.socket().exists());
        assert_eq!(fs::read_to_string(&calls).unwrap(), started + "attach\n");
    });
}

#[test]
fn machine_workspace_updates_only_after_staging_and_confirms_a_fresh_epoch() {
    use cate_client::ReconnectState;
    use cate_desktop::{IdleUpdateProgress as Progress, IdleUpdateResult as Outcome};
    use cate_model::{
        Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    };

    async fn live(driver: &mut cate_desktop::LocalReconnectSession) {
        while !matches!(driver.state(), ReconnectState::Live { .. }) {
            assert_ne!(
                driver.step().await.unwrap(),
                cate_desktop::LocalReconnectProgress::ConnectionFailed,
                "{:?}",
                driver.failure()
            );
        }
    }

    run(async {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let older = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_UPDATE_SOURCE_ENGINE").expect("use cargo xtask test"),
        );
        let previous_version = VersionInfo {
            product: std::env::var("CATE_TEST_UPDATE_SOURCE_VERSION").unwrap(),
            build: Some(Box::new(cate_protocol::BuildInfo {
                id: Some("cate-test-update-source".into()),
                ..Default::default()
            })),
            ..VersionInfo::default()
        };
        let requested_version = VersionInfo::default();
        let (key, _) = SigningKey::generate().unwrap();
        let previous = signed_fixture_release(&older, previous_version.clone(), &key);
        let requested = signed_fixture_release(source, requested_version.clone(), &key);
        let launcher = fixture_machine_launcher(&fixture, &config, source);
        let calls = fixture.root().join("machine ssh launcher.calls");
        let open_storage = |id| {
            cate_desktop::LocalDocumentSession::open_recoverable(
                ClientId::new(id).unwrap(),
                config.runtime.runtime_id().to_owned(),
                fixture.root().join(id),
            )
        };
        let deadline = || Instant::now() + Duration::from_secs(12);
        let mut client = Box::new(
            Box::pin(launcher.open_session(
                open_storage("update-client").await.unwrap(),
                &previous,
                key.public_key(),
                &older,
                declaration(),
                deadline(),
            ))
            .await
            .unwrap(),
        );
        live(&mut client).await;
        assert_eq!(client.session().peer_version(), Some(&previous_version));
        let panel = PanelId::new("machine-update").unwrap();
        client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Surface,
                        title: "before restart".into(),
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
        let epoch = loop {
            let projection = client.session().core().projection().unwrap();
            if projection.confirmed().durable_through == 1 && projection.pending().count() == 0 {
                break projection.confirmed().epoch.clone();
            }
            assert_ne!(
                client.step().await.unwrap(),
                cate_desktop::LocalReconnectProgress::ConnectionFailed
            );
        };

        let mut observer = Box::new(
            Box::pin(launcher.open_session(
                open_storage("update-observer").await.unwrap(),
                &previous,
                key.public_key(),
                &older,
                ClientDeclaration {
                    public_key: vec![20],
                    ..declaration()
                },
                deadline(),
            ))
            .await
            .unwrap(),
        );
        live(&mut observer).await;
        let before = fs::read_to_string(&calls).unwrap();
        let mut phases = Vec::new();
        assert_eq!(
            Box::pin(launcher.update_idle(
                &mut client,
                &requested,
                key.public_key(),
                source,
                deadline(),
                |p| phases.push(p)
            ))
            .await
            .unwrap(),
            Outcome::Shared
        );
        assert_eq!(phases, [Progress::Checking]);
        assert_eq!(fs::read_to_string(&calls).unwrap(), before);
        assert_eq!(client.session().peer_version(), Some(&previous_version));
        observer.stop();
        observer.persist().await.unwrap();
        drop(observer);

        // A killed bridge releases admission asynchronously on the host side.
        timeout(Duration::from_secs(3), async {
            loop {
                phases.clear();
                match Box::pin(launcher.update_idle(
                    &mut client,
                    &requested,
                    key.public_key(),
                    &fixture.root().join("missing-artifact"),
                    deadline(),
                    |p| phases.push(p),
                ))
                .await
                {
                    Ok(Outcome::Shared) => tokio::time::sleep(Duration::from_millis(20)).await,
                    Err(_) => break,
                    other => panic!("expected an upload failure, got {other:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(phases, [Progress::Checking, Progress::Verifying]);
        assert_eq!(client.session().peer_version(), Some(&previous_version));
        assert_eq!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );

        phases.clear();
        assert_eq!(
            Box::pin(launcher.update_idle(
                &mut client,
                &requested,
                key.public_key(),
                source,
                deadline(),
                |p| phases.push(p)
            ))
            .await
            .unwrap(),
            Outcome::Updated
        );
        assert_eq!(
            phases,
            [
                Progress::Checking,
                Progress::Verifying,
                Progress::Stopping,
                Progress::Launching,
                Progress::Synchronizing
            ]
        );
        let document = client.session().core().projection().unwrap().confirmed();
        assert_ne!(document.epoch, epoch);
        assert_eq!(document.document.panels[&panel].title, "before restart");
        assert_eq!(client.session().peer_version(), Some(&requested_version));

        let after = fs::read_to_string(&calls).unwrap();
        assert_eq!(
            Box::pin(launcher.update_idle(
                &mut client,
                &previous,
                key.public_key(),
                &older,
                deadline(),
                |_| {}
            ))
            .await
            .unwrap(),
            Outcome::NewerRuntime
        );
        assert_eq!(fs::read_to_string(&calls).unwrap(), after);
        client.stop();
        client.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    });
}

#[test]
fn selected_machine_workspace_automatically_updates_an_older_idle_engine() {
    selected_machine_update(false);
}

#[test]
fn selected_machine_workspace_requires_fresh_approval_to_restart_a_busy_engine() {
    selected_machine_update(true);
}

fn selected_machine_update(busy: bool) {
    use cate_client::{EditorCommand, EditorValue, ReconnectState, TrustState};
    use cate_desktop::{
        IdleUpdateProgress as Stage, IdleUpdateResult as Outcome, LocalReconnectSession,
        MachineEngineSelection, MachineSelectedWorkspace, SelectedWorkspaceProgress,
    };
    use cate_protocol::file_rpc::{FilePath, text};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    async fn live(client: &mut LocalReconnectSession) {
        while !matches!(client.state(), ReconnectState::Live { .. }) {
            if client.session().core().state() == cate_client::DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                client.decide_trust(true).unwrap();
            }
            assert_ne!(
                client.step().await.unwrap(),
                cate_desktop::LocalReconnectProgress::ConnectionFailed
            );
        }
    }

    async fn edit(client: &mut LocalReconnectSession, command: EditorCommand) -> EditorValue {
        client
            .submit_editor(cate_desktop::FilesView::new(1), command)
            .unwrap();
        loop {
            if let Some(result) = client.take_editor_result(cate_desktop::FilesView::new(1)) {
                return result.outcome.unwrap();
            }
            assert_ne!(
                client.step().await.unwrap(),
                cate_desktop::LocalReconnectProgress::ConnectionFailed
            );
        }
    }

    async fn update(workspace: &mut MachineSelectedWorkspace, stages: &mut Vec<Stage>) -> Outcome {
        loop {
            match workspace.step().await.unwrap() {
                SelectedWorkspaceProgress::Connection(_) => {}
                SelectedWorkspaceProgress::HistoryRecorded(_) => {
                    panic!("standalone machine workspace unexpectedly recorded local history")
                }
                SelectedWorkspaceProgress::Updating(stage) => stages.push(stage),
                SelectedWorkspaceProgress::UpdateFinished(result) => {
                    return result.unwrap().unwrap();
                }
            }
        }
    }

    run(Box::pin(async move {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let older = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_UPDATE_SOURCE_ENGINE").expect("use cargo xtask test"),
        );
        let previous_version = VersionInfo {
            product: std::env::var("CATE_TEST_UPDATE_SOURCE_VERSION").unwrap(),
            build: Some(Box::new(cate_protocol::BuildInfo {
                id: Some("cate-test-update-source".into()),
                ..Default::default()
            })),
            ..VersionInfo::default()
        };
        let (key, _) = SigningKey::generate().unwrap();
        let previous = signed_fixture_release(&older, previous_version.clone(), &key);
        let requested = signed_fixture_release(source, VersionInfo::default(), &key);
        let open_storage = |id| {
            cate_desktop::LocalDocumentSession::open_recoverable(
                cate_model::ClientId::new(id).unwrap(),
                config.runtime.runtime_id().to_owned(),
                fixture.root().join(id),
            )
        };
        let lookups = Arc::new(AtomicUsize::new(0));
        let mut client = open_storage("machine-selected").await.unwrap();
        client.enable_trust().unwrap();
        let mut workspace = Box::new(
            Box::pin(
                fixture_machine_launcher(&fixture, &config, source).open_selected(
                    client,
                    {
                        let lookups = Arc::clone(&lookups);
                        move || {
                            let selection = if lookups.fetch_add(1, Ordering::Relaxed) == 0 {
                                MachineEngineSelection {
                                    release: previous.clone(),
                                    binary: older.clone(),
                                }
                            } else {
                                MachineEngineSelection {
                                    release: requested.clone(),
                                    binary: source.to_owned(),
                                }
                            };
                            std::future::ready(Ok(selection))
                        }
                    },
                    *key.public_key(),
                    declaration(),
                    Instant::now() + Duration::from_secs(12),
                ),
            )
            .await
            .unwrap(),
        );
        assert_eq!(lookups.load(Ordering::Relaxed), 1);
        let client = workspace.client_mut().unwrap();
        live(client).await;
        assert_eq!(client.session().peer_version(), Some(&previous_version));
        let epoch = client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch
            .clone();

        let draft = config.runtime.workspace().join("draft.txt");
        let open = || {
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("draft.txt".into()),
            })
        };
        let mut stages = Vec::new();
        if busy {
            fs::write(&draft, "base").unwrap();
            let EditorValue::Head(opened) = edit(client, open()).await else {
                panic!("expected text buffer")
            };
            let EditorValue::Head(edited) = edit(
                client,
                EditorCommand::Edit(text::Edit {
                    buffer: opened.buffer,
                    edit: cate_model::TextEdit {
                        expected: opened.version,
                        start: 4,
                        delete_bytes: 0,
                        insert: " draft".into(),
                    },
                }),
            )
            .await
            else {
                panic!("expected edited buffer")
            };
            assert!(edited.dirty);
            assert_eq!(update(&mut workspace, &mut stages).await, Outcome::Busy);
            assert_eq!(stages, [Stage::Checking]);
            let declined = workspace.busy_update_prompt().unwrap().clone();
            assert_eq!(declined.target(), &VersionInfo::default());
            workspace.decide_busy_update(&declined, false).unwrap();
            assert!(workspace.busy_update_prompt().is_none());
            assert_eq!(
                workspace.client().unwrap().session().peer_version(),
                Some(&previous_version)
            );
            workspace.client_mut().unwrap().retry().unwrap();
            stages.clear();
            assert_eq!(update(&mut workspace, &mut stages).await, Outcome::Busy);
            let approved = workspace.busy_update_prompt().unwrap().clone();
            assert!(workspace.decide_busy_update(&declined, true).is_err());
            workspace.decide_busy_update(&approved, true).unwrap();
            assert!(workspace.decide_busy_update(&approved, true).is_err());
        }
        stages.clear();
        assert_eq!(update(&mut workspace, &mut stages).await, Outcome::Updated);
        assert_eq!(
            stages,
            [
                Stage::Checking,
                Stage::Verifying,
                Stage::Stopping,
                Stage::Launching,
                Stage::Synchronizing
            ]
        );
        let client = workspace.client_mut().unwrap();
        assert_eq!(
            client.session().peer_version(),
            Some(&VersionInfo::default())
        );
        assert_ne!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );
        if busy {
            live(client).await;
            let EditorValue::Head(reopened) = edit(client, open()).await else {
                panic!("expected recovered draft")
            };
            assert!(reopened.dirty);
            let EditorValue::Capture(capture) = edit(
                client,
                EditorCommand::Capture(text::Buffer {
                    buffer: reopened.buffer,
                }),
            )
            .await
            else {
                panic!("expected recovered draft contents");
            };
            assert_eq!(capture.text, "base draft");
            assert_eq!(fs::read_to_string(&draft).unwrap(), "base");
            let EditorValue::Head(clean) = edit(
                client,
                EditorCommand::Edit(text::Edit {
                    buffer: reopened.buffer,
                    edit: cate_model::TextEdit {
                        expected: reopened.version,
                        start: 4,
                        delete_bytes: 6,
                        insert: String::new(),
                    },
                }),
            )
            .await
            else {
                panic!("expected clean fixture buffer");
            };
            assert!(!clean.dirty);
            assert!(matches!(
                edit(
                    client,
                    EditorCommand::Close(text::Close {
                        buffer: clean.buffer,
                        expected: clean.version,
                    })
                )
                .await,
                EditorValue::Closed
            ));
        }
        assert_eq!(lookups.load(Ordering::Relaxed), if busy { 3 } else { 2 });
        let mut warm = Box::pin(
            fixture_machine_launcher(&fixture, &config, source).open_selected(
                open_storage("machine-warm").await.unwrap(),
                || -> std::future::Ready<io::Result<MachineEngineSelection>> {
                    panic!("a compatible current machine runtime needs no engine selection")
                },
                *key.public_key(),
                ClientDeclaration {
                    public_key: vec![20],
                    ..declaration()
                },
                Instant::now() + Duration::from_secs(5),
            ),
        )
        .await
        .unwrap();
        let reattached = warm.client_mut().unwrap();
        live(reattached).await;
        assert_eq!(
            reattached.session().peer_version(),
            Some(&VersionInfo::default())
        );
        reattached.refresh_terminal_sessions().unwrap();
        assert!(matches!(
            warm.step().await.unwrap(),
            SelectedWorkspaceProgress::Connection(_)
        ));
        warm.client_mut().unwrap().stop();
        client.stop();
        client.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }));
}

#[test]
fn selected_machine_workspace_repairs_an_idle_incompatible_engine_after_shared_refusal() {
    selected_machine_repair(false);
}

#[test]
fn selected_machine_workspace_requires_fresh_approval_to_repair_a_busy_incompatible_engine() {
    selected_machine_repair(true);
}

fn selected_machine_repair(busy: bool) {
    use cate_client::{ConnectionFailure, DocumentConnectionState, ReconnectState, TrustState};
    use cate_desktop::{
        IdleUpdateProgress as Stage, IdleUpdateResult as Outcome, MachineEngineSelection,
        MachineSelectedWorkspace, SelectedWorkspaceProgress,
    };
    use cate_protocol::{
        RpcMethod,
        file_rpc::{self, FilePath, text},
        runtime_rpc,
    };

    async fn call<M: RpcMethod>(
        read: &mut FrameReader<impl tokio::io::AsyncRead + Unpin>,
        write: &mut FrameWriter<impl tokio::io::AsyncWrite + Unpin>,
        id: u64,
        params: &M::Params,
    ) -> M::Output {
        write
            .enqueue(&Frame::Control(M::request(id, params).unwrap()))
            .unwrap();
        write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: actual,
            reply: Reply::Ok(value),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("expected success for {}", M::SPEC.name)
        };
        assert_eq!(actual, id);
        M::decode_output(value).unwrap()
    }

    async fn advance(workspace: &mut MachineSelectedWorkspace, stages: &mut Vec<Stage>) -> Outcome {
        loop {
            match workspace.step().await.unwrap() {
                SelectedWorkspaceProgress::Connection(_) => {}
                SelectedWorkspaceProgress::HistoryRecorded(_) => {
                    panic!("standalone machine workspace unexpectedly recorded local history")
                }
                SelectedWorkspaceProgress::Updating(stage) => stages.push(stage),
                SelectedWorkspaceProgress::UpdateFinished(outcome) => {
                    return outcome.unwrap().unwrap();
                }
            }
        }
    }

    run(Box::pin(async move {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let older = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_REPAIR_SOURCE_ENGINE").expect("use cargo xtask test"),
        );
        let previous_version = VersionInfo {
            product: std::env::var("CATE_TEST_UPDATE_SOURCE_VERSION").unwrap(),
            compatibility: cate_protocol::COMPATIBILITY_VERSION - 1,
            build: Some(Box::new(cate_protocol::BuildInfo {
                id: Some("cate-test-repair-source".into()),
                ..Default::default()
            })),
            ..VersionInfo::default()
        };
        let (key, _) = SigningKey::generate().unwrap();
        let previous = signed_fixture_release(&older, previous_version.clone(), &key);
        let selected = signed_fixture_release(source, VersionInfo::default(), &key);
        let mut launcher = fixture_machine_launcher(&fixture, &config, source);
        launcher.idle_timeout_seconds = std::num::NonZeroU16::new(15).unwrap();
        let deadline = || Instant::now() + Duration::from_secs(12);
        let boot = Box::pin(launcher.open(
            &previous,
            key.public_key(),
            &older,
            declaration(),
            deadline(),
        ))
        .await
        .unwrap();
        assert_eq!(boot.peer_version(), &previous_version);
        drop(boot);
        let observer = NegotiatedConnection::connect_client(
            cate_transport::connect_local(&config.runtime.socket())
                .await
                .unwrap(),
            previous_version.clone(),
            ClientDeclaration {
                public_key: vec![20],
                ..declaration()
            },
            deadline(),
        )
        .await
        .unwrap();
        let (mut read, mut write) = observer.into_parts();
        let epoch = call::<runtime_rpc::UpdateReadiness>(&mut read, &mut write, 1, &())
            .await
            .epoch;
        let draft = config.runtime.workspace().join("repair.txt");
        let open = text::Open {
            path: FilePath::Utf8("repair.txt".into()),
        };
        let edited = if busy {
            fs::write(&draft, "base").unwrap();
            let head = call::<file_rpc::OpenText>(&mut read, &mut write, 2, &open).await;
            let edited = call::<file_rpc::EditText>(
                &mut read,
                &mut write,
                3,
                &text::Edit {
                    buffer: head.buffer,
                    edit: cate_model::TextEdit {
                        expected: head.version,
                        start: 4,
                        delete_bytes: 0,
                        insert: " draft".into(),
                    },
                },
            )
            .await;
            assert!(edited.dirty);
            Some(edited)
        } else {
            None
        };

        launcher.idle_timeout_seconds = std::num::NonZeroU16::new(2).unwrap();
        let mut client = cate_desktop::LocalDocumentSession::open_recoverable(
            cate_model::ClientId::new("machine-repair").unwrap(),
            config.runtime.runtime_id().to_owned(),
            fixture.root().join("client"),
        )
        .await
        .unwrap();
        client.enable_trust().unwrap();
        let mut workspace = Box::new(
            Box::pin(launcher.open_selected(
                client,
                move || {
                    std::future::ready(Ok(MachineEngineSelection {
                        release: selected.clone(),
                        binary: source.to_owned(),
                    }))
                },
                *key.public_key(),
                declaration(),
                deadline(),
            ))
            .await
            .unwrap(),
        );
        let blocked = ReconnectState::Blocked {
            reason: ConnectionFailure::Incompatible,
        };
        assert_eq!(workspace.client().unwrap().state(), blocked);
        assert!(
            workspace
                .client()
                .unwrap()
                .session()
                .core()
                .projection()
                .is_none()
        );
        let mut stages = Vec::new();
        assert_eq!(advance(&mut workspace, &mut stages).await, Outcome::Shared);
        assert_eq!(stages, [Stage::Checking]);
        assert_eq!(workspace.client().unwrap().state(), blocked);
        assert!(workspace.busy_update_prompt().is_none());
        assert!(!fixture.root().join("install/cate-test-fixture").exists());
        drop((read, write));
        workspace.client_mut().unwrap().retry().unwrap();

        if busy {
            stages.clear();
            assert_eq!(advance(&mut workspace, &mut stages).await, Outcome::Busy);
            assert_eq!(stages, [Stage::Checking]);
            assert_eq!(workspace.client().unwrap().state(), blocked);
            let first = workspace.busy_update_prompt().unwrap().clone();
            assert_eq!(first.target(), &VersionInfo::default());
            workspace.decide_busy_update(&first, false).unwrap();
            assert!(workspace.busy_update_prompt().is_none());
            assert!(!fixture.root().join("install/cate-test-fixture").exists());
            workspace.client_mut().unwrap().retry().unwrap();
            stages.clear();
            assert_eq!(advance(&mut workspace, &mut stages).await, Outcome::Busy);
            let approved = workspace.busy_update_prompt().unwrap().clone();
            assert!(workspace.decide_busy_update(&first, true).is_err());
            workspace.decide_busy_update(&approved, true).unwrap();
            assert!(workspace.decide_busy_update(&approved, true).is_err());
        }
        stages.clear();
        assert_eq!(advance(&mut workspace, &mut stages).await, Outcome::Updated);
        assert_eq!(
            stages,
            [
                Stage::Checking,
                Stage::Verifying,
                Stage::Stopping,
                Stage::Launching,
                Stage::Synchronizing
            ]
        );
        let client = workspace.client_mut().unwrap();
        assert_eq!(
            client.session().peer_version(),
            Some(&VersionInfo::default())
        );
        assert_ne!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .epoch,
            epoch
        );
        assert_eq!(
            client.session().core().state(),
            DocumentConnectionState::Live
        );
        assert_eq!(
            client.session().trust().unwrap().state(),
            TrustState::AwaitingDecision
        );
        assert!(!client.session().workspace_ready());

        if let Some(edited) = edited {
            let observer = NegotiatedConnection::connect_client(
                cate_transport::connect_local(&config.runtime.socket())
                    .await
                    .unwrap(),
                VersionInfo::default(),
                declaration(),
                deadline(),
            )
            .await
            .unwrap();
            let (mut read, mut write) = observer.into_parts();
            let restored = call::<file_rpc::TextHead>(
                &mut read,
                &mut write,
                1,
                &text::Buffer {
                    buffer: edited.buffer,
                },
            )
            .await;
            assert!(restored.dirty);
            assert_eq!(restored.version, edited.version);
            assert_eq!(fs::read_to_string(&draft).unwrap(), "base");
            let clean = call::<file_rpc::EditText>(
                &mut read,
                &mut write,
                2,
                &text::Edit {
                    buffer: restored.buffer,
                    edit: cate_model::TextEdit {
                        expected: restored.version,
                        start: 4,
                        delete_bytes: 6,
                        insert: String::new(),
                    },
                },
            )
            .await;
            assert!(!clean.dirty);
            assert!(
                call::<file_rpc::CloseText>(
                    &mut read,
                    &mut write,
                    3,
                    &text::Close {
                        buffer: clean.buffer,
                        expected: clean.version
                    }
                )
                .await
            );
        }
        client.stop();
        client.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }));
}

#[test]
fn machine_folder_browser_lists_and_creates_literal_paths_before_engine_startup() {
    use cate_desktop::MachineFolderBrowser;
    use cate_protocol::machine_folders::MAX_FOLDERS;
    use std::os::unix::fs::symlink;

    run(async {
        let (fixture, config) = fixture();
        let launcher = fixture_machine_launcher(
            &fixture,
            &config,
            Path::new(env!("CARGO_BIN_EXE_cate-engine")),
        );
        let browser = MachineFolderBrowser {
            target: launcher.target,
            launcher: launcher.launcher,
            bootstrap: launcher.bootstrap,
            askpass: None,
        };
        let root = config.runtime.workspace();
        let literal = "a ' ; $(false)\nfolder";
        fs::create_dir(root.join(literal)).unwrap();
        fs::create_dir(root.join(".hidden")).unwrap();
        fs::write(root.join("file"), b"file").unwrap();
        symlink(root.join(literal), root.join("link")).unwrap();
        symlink(root.join("missing"), root.join("dangling")).unwrap();
        let deadline = || Instant::now() + Duration::from_secs(5);
        let path = root.to_str().unwrap();
        let listing = browser.list(Some(path), deadline()).await.unwrap();
        assert_eq!(listing.path, path);
        assert_eq!(listing.folders, [literal, "link", ".hidden"]);
        assert!(!listing.incomplete);

        let nested = root.join("projects").join("-it's new\nproject");
        let full = nested.to_str().unwrap();
        assert_eq!(browser.create(full, deadline()).await.unwrap(), full);
        assert_eq!(browser.create(full, deadline()).await.unwrap(), full);
        let listing = browser.list(Some(full), deadline()).await.unwrap();
        assert_eq!(listing.path, full);
        assert!(listing.folders.is_empty());
        let link = root.join("link");
        assert_eq!(
            browser.list(link.to_str(), deadline()).await.unwrap().path,
            root.join(literal).to_str().unwrap()
        );
        assert_eq!(
            browser
                .list(root.join("missing").to_str(), deadline())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            browser
                .list(root.join("file").to_str(), deadline())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotADirectory
        );
        assert_eq!(
            browser
                .create(root.join("file").to_str().unwrap(), deadline())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotADirectory
        );

        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            fs::create_dir(root.join(std::ffi::OsStr::from_bytes(b"unselectable-\xff"))).unwrap();
            assert!(
                browser
                    .list(Some(path), deadline())
                    .await
                    .unwrap()
                    .incomplete
            );
        }
        for index in (0..MAX_FOLDERS + 3).rev() {
            fs::create_dir(nested.join(format!("folder-{index:04}"))).unwrap();
        }
        let capped = browser.list(Some(full), deadline()).await.unwrap();
        assert!(capped.incomplete);
        assert_eq!(capped.folders.len(), MAX_FOLDERS);
        assert_eq!(capped.folders[0], "folder-0000");
        assert_eq!(
            capped.folders[MAX_FOLDERS - 1],
            format!("folder-{:04}", MAX_FOLDERS - 1)
        );
        assert!(!config.runtime.directory().exists());
        assert!(!Path::new(&launcher.install_root).exists());
    });
}

#[test]
fn machine_folder_browser_rejects_invalid_output_and_bounds_command_lifetime() {
    use cate_desktop::MachineFolderBrowser;
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = fixture();
        let launcher = fixture_machine_launcher(
            &fixture,
            &config,
            Path::new(env!("CARGO_BIN_EXE_cate-engine")),
        );
        let browser = MachineFolderBrowser {
            target: launcher.target,
            launcher: launcher.launcher,
            bootstrap: launcher.bootstrap,
            askpass: None,
        };
        for (command, expected) in [
            (
                r#"printf '%s' '{"status":"listed","path":"/safe","folders":["../other"],"incomplete":false}'"#,
                io::ErrorKind::InvalidData,
            ),
            (
                r#"printf '%s' '{"status":"listed","path":"/safe","folders":[],"incomplete":false}'; exit 9"#,
                io::ErrorKind::Other,
            ),
            (
                "exec /usr/bin/head -c 2097153 /dev/zero",
                io::ErrorKind::InvalidData,
            ),
        ] {
            fs::write(&browser.launcher, format!("#!/bin/sh\n{command}\n")).unwrap();
            fs::set_permissions(&browser.launcher, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                browser
                    .list(Some("/safe"), Instant::now() + Duration::from_secs(3))
                    .await
                    .unwrap_err()
                    .kind(),
                expected
            );
        }
        for path in ["/safe/../other", "//safe", "/safe/./nested", "/safe/"] {
            fs::write(
                &browser.launcher,
                format!(
                    "#!/bin/sh\nprintf '%s' '{{\"status\":\"listed\",\"path\":\"{path}\",\"folders\":[],\"incomplete\":false}}'\n"
                ),
            )
            .unwrap();
            assert_eq!(
                browser
                    .list(Some("/safe"), Instant::now() + Duration::from_secs(3))
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData,
                "{path}"
            );
            fs::write(
                &browser.launcher,
                format!(
                    "#!/bin/sh\nprintf '%s' '{{\"status\":\"created\",\"path\":\"{path}\"}}'\n"
                ),
            )
            .unwrap();
            assert_eq!(
                browser
                    .create("/safe", Instant::now() + Duration::from_secs(3))
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData,
                "{path}"
            );
        }
        fs::write(&browser.launcher, "#!/bin/sh\nexec /bin/sleep 20\n").unwrap();
        assert_eq!(
            browser
                .list(Some("/safe"), Instant::now() + Duration::from_millis(100))
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
    });
}

#[test]
fn machine_install_stages_signed_bytes_in_a_private_directory_and_removes_it() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    run(async {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(source, VersionInfo::default(), &key);
        let launcher = fixture_machine_launcher(&fixture, &config, source);
        let root = Path::new(&launcher.install_root);
        let key_hex: String = key
            .public_key()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let command = || {
            let mut command = tokio::process::Command::new(source);
            command
                .arg("install-engine")
                .arg(&launcher.workspace)
                .arg("--data-root")
                .arg(&launcher.data_root)
                .arg("--install-root")
                .arg(root)
                .arg("--build")
                .arg(&release.manifest().build)
                .arg("--release-key")
                .arg(&key_hex)
                .kill_on_drop(true);
            command
        };
        let mut interrupted = command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = interrupted.stdin.take().unwrap();
        let mut output = BufReader::new(interrupted.stdout.take().unwrap());
        let (manifest, signature) = release.signed_bytes();
        input
            .write_u32(u32::try_from(manifest.len()).unwrap())
            .await
            .unwrap();
        input.write_all(manifest).await.unwrap();
        input.write_all(signature).await.unwrap();
        let mut response = String::new();
        output.read_line(&mut response).await.unwrap();
        assert_eq!(
            serde_json::from_str::<cate_protocol::MachineInstallStatus>(&response).unwrap(),
            cate_protocol::MachineInstallStatus::Upload
        );
        input
            .write_all(b"short interrupted transport")
            .await
            .unwrap();
        let staged = || {
            fs::read_dir(root)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".engine-stage-")
                })
        };
        let scratch = timeout(Duration::from_secs(2), async {
            loop {
                if let Some(path) = staged() {
                    break path;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("signed receiver did not stage the incomplete binary");
        assert_eq!(scratch.parent(), Some(root));
        assert_eq!(
            fs::metadata(&scratch).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(!root.join(&release.manifest().build).exists());
        drop(input);
        assert!(!interrupted.wait().await.unwrap().success());
        assert!(!scratch.exists());
        assert!(staged().is_none());
        assert_eq!(
            cate_desktop::install_machine_engine(
                &mut command(),
                &release,
                source,
                Instant::now() + Duration::from_secs(12),
            )
            .await
            .unwrap(),
            cate_desktop::MachineInstallOutcome::Uploaded
        );
        assert!(root.join(&release.manifest().build).is_dir());
        assert!(
            staged().is_none(),
            "successful publication must retire the scratch name"
        );
    });
}

#[test]
fn dropping_a_machine_folder_request_reaps_its_owned_command() {
    use cate_desktop::MachineFolderBrowser;

    run(async {
        let (fixture, config) = fixture();
        let launcher = fixture_machine_launcher(
            &fixture,
            &config,
            Path::new(env!("CARGO_BIN_EXE_cate-engine")),
        );
        fs::write(
            &launcher.launcher,
            "#!/bin/sh\nprintf '%s' \"$$\" > \"$0.pid\"\nexec /bin/sleep 20\n",
        )
        .unwrap();
        let pid_file = launcher.launcher.with_extension("pid");
        let browser = MachineFolderBrowser {
            target: launcher.target,
            launcher: launcher.launcher,
            bootstrap: launcher.bootstrap,
            askpass: None,
        };
        let request = tokio::spawn(async move {
            browser
                .list(None, Instant::now() + Duration::from_secs(10))
                .await
        });
        let pid = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(value) = fs::read_to_string(&pid_file)
                    && let Ok(pid) = value.parse::<u32>()
                {
                    break pid.to_string();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("private machine command did not record its pid");
        let alive = || {
            Command::new("/bin/kill")
                .args(["-0", &pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        assert!(
            alive(),
            "machine command exited before explicit cancellation"
        );
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        timeout(Duration::from_secs(3), async {
            while alive() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cancelled machine command was not reaped");
    });
}

#[test]
fn machine_folder_auth_refusal_exposes_a_readable_login_error() {
    use cate_desktop::MachineFolderBrowser;

    run(async {
        let (fixture, config) = fixture();
        let launcher = fixture_machine_launcher(
            &fixture,
            &config,
            Path::new(env!("CARGO_BIN_EXE_cate-engine")),
        );
        fs::write(
            &launcher.launcher,
            "#!/bin/sh\nprintf '%s\\n' 'fixture: Permission denied (publickey).' >&2\nexit 255\n",
        )
        .unwrap();
        let browser = MachineFolderBrowser {
            target: launcher.target,
            launcher: launcher.launcher,
            bootstrap: launcher.bootstrap,
            askpass: None,
        };
        let error = browser
            .list(None, Instant::now() + Duration::from_secs(3))
            .await
            .unwrap_err();
        let message = error.to_string();
        assert!(
            !message.contains("Permission denied (publickey)"),
            "raw diagnostic escaped: {message}"
        );
        assert!(
            message.contains("refused the login"),
            "expected readable SSH login refusal, got: {message}"
        );
    });
}

#[test]
fn machine_bridge_delivers_the_first_snapshot_after_an_ssh_login_banner() {
    use cate_protocol::RpcMethod;

    run(async {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let launcher = fixture_machine_launcher(&fixture, &config, source);
        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(source, VersionInfo::default(), &key);
        let connect = || async {
            launcher
                .open(
                    &release,
                    key.public_key(),
                    source,
                    declaration(),
                    Instant::now() + Duration::from_secs(6),
                )
                .await
        };
        let control = connect().await.expect("banner-free signed machine control");
        assert_eq!(control.peer_version(), &VersionInfo::default());
        let script = fs::read_to_string(&launcher.launcher).unwrap();
        assert!(script.contains("exec /bin/sh -c"));
        fs::write(
            &launcher.launcher,
            script.replace(
                "exec /bin/sh -c",
                "printf 'Welcome to fixture\\n'\nexec /bin/sh -c",
            ),
        )
        .unwrap();
        let observed = connect().await;
        drop(control);
        let bridge = observed
            .unwrap_or_else(|error| panic!("login banner prevented typed readiness: {error}"));
        let (_child, connection) = bridge.into_parts();
        let (mut read, mut write) = connection.into_parts();
        write
            .enqueue(&Frame::Control(rpc::Snapshot::request(1, &()).unwrap()))
            .unwrap();
        write.flush().await.unwrap();
        assert!(matches!(
            read.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                id: 1,
                reply: Reply::Ok(_),
            }))
        ));
    });
}

#[test]
fn picker_remembers_only_answering_ssh_machines_and_synchronized_folders() {
    use cate_client::ReconnectState;
    use cate_desktop::{DeviceSshMachines, MachineEngineSelection, MachineFolderBrowser};
    use cate_transport::machine::MachineTarget;
    use std::os::unix::fs::{PermissionsExt, symlink};

    run(Box::pin(async {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let mut launcher = fixture_machine_launcher(&fixture, &config, source);
        let home = fixture.root().join("machine home");
        fs::create_dir(&home).unwrap();
        symlink(source, fixture.root().join("fixture engine")).unwrap();
        let bootstrap = fixture.root().join("machine bootstrap");
        fs::write(
            &bootstrap,
            r#"#!/bin/sh
base="${0%/*}"
if [ "$#" -eq 1 ] && [ "$1" = machine-folder ]; then
    exec "$base/fixture engine" machine-folder -- "$base/machine home"
fi
exec "$base/fixture engine" "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&bootstrap, fs::Permissions::from_mode(0o700)).unwrap();
        launcher.bootstrap = bootstrap.to_str().unwrap().into();
        let browser = MachineFolderBrowser {
            target: launcher.target.clone(),
            launcher: launcher.launcher.clone(),
            bootstrap: launcher.bootstrap.clone(),
            askpass: None,
        };
        let MachineTarget::Ssh(target) = &browser.target else {
            panic!("expected SSH fixture")
        };
        let device = fixture.root().join("device");
        let machines = DeviceSshMachines::open(device.clone()).await.unwrap();
        let deadline = || Instant::now() + Duration::from_secs(12);
        let path = config.runtime.workspace().to_str().unwrap();
        assert_eq!(
            machines
                .browse(
                    &browser,
                    fixture.root().join("missing").to_str(),
                    deadline()
                )
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        assert!(machines.list().await.unwrap().is_empty());
        assert_eq!(
            machines
                .browse(&browser, Some(path), deadline())
                .await
                .unwrap()
                .path,
            path
        );
        let entries = machines.list().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(&entries[0].target, target);
        assert_eq!(entries[0].last_folder, None);

        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(source, VersionInfo::default(), &key);
        let session = cate_desktop::LocalDocumentSession::open_recoverable(
            cate_model::ClientId::new("remember-fixture").unwrap(),
            config.runtime.runtime_id().to_owned(),
            fixture.root().join("journal"),
        )
        .await
        .unwrap();
        let mut opened = Box::new(
            Box::pin(launcher.open_selected(
                session,
                move || {
                    std::future::ready(Ok(MachineEngineSelection {
                        release: release.clone(),
                        binary: source.to_owned(),
                    }))
                },
                *key.public_key(),
                declaration(),
                deadline(),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(
            opened
                .remember_opened_folder(&machines)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        while !matches!(
            opened.client().unwrap().state(),
            ReconnectState::Live { .. }
        ) {
            opened.step().await.unwrap();
        }
        assert!(opened.remember_opened_folder(&machines).await.unwrap());
        assert!(!opened.remember_opened_folder(&machines).await.unwrap());
        let reopened = DeviceSshMachines::open(device.clone()).await.unwrap();
        assert_eq!(
            reopened.list().await.unwrap()[0].last_folder.as_deref(),
            Some(path)
        );
        assert_eq!(
            reopened
                .browse(&browser, None, deadline())
                .await
                .unwrap()
                .path,
            path
        );

        let client = opened.client_mut().unwrap();
        client.stop();
        client.persist().await.unwrap();
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        fs::rename(path, fixture.root().join("moved workspace")).unwrap();
        assert_eq!(
            reopened
                .browse(&browser, None, deadline())
                .await
                .unwrap()
                .path,
            home.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(
            reopened.list().await.unwrap()[0].last_folder.as_deref(),
            Some(path)
        );

        let wsl_launcher = fixture.root().join("wsl launcher");
        fs::write(&wsl_launcher, "#!/bin/sh\n[ \"$1\" = --distribution ] && [ \"$2\" = Debian ] && [ \"$3\" = --exec ] || exit 2\nshift 3\nexec \"$@\"\n").unwrap();
        fs::set_permissions(&wsl_launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let wsl = MachineFolderBrowser {
            target: MachineTarget::Wsl {
                distribution: "Debian".into(),
            },
            launcher: wsl_launcher,
            bootstrap: browser.bootstrap.clone(),
            askpass: None,
        };
        reopened.browse(&wsl, None, deadline()).await.unwrap();
        assert_eq!(reopened.list().await.unwrap().len(), 1);
        assert!(reopened.forget(target).await.unwrap());
        assert!(!reopened.forget(target).await.unwrap());
        assert!(machines.list().await.unwrap().is_empty());

        let state = device.join("ssh-machines.json");
        fs::write(&state, b"corrupt").unwrap();
        assert!(reopened.forget(target).await.is_err());
        assert_eq!(fs::read(&state).unwrap(), b"corrupt");
    }));
}

#[test]
fn first_machine_setup_publishes_a_signed_bootstrap_and_opens_the_workspace() {
    use cate_desktop::{MachineBootstrap, MachineFolderBrowser, MachineInstallOutcome};
    use std::os::unix::fs::PermissionsExt;

    run(Box::pin(async {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let mut launcher = fixture_machine_launcher(&fixture, &config, source);
        let script = &launcher.launcher;
        fs::write(
            script,
            r#"#!/bin/sh
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
exec env HOME="${0%/*}" /bin/sh -c "$4"
"#,
        )
        .unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o700)).unwrap();
        let bootstrap = MachineBootstrap {
            target: launcher.target.clone(),
            launcher: script.clone(),
            askpass: None,
        };
        let deadline = || Instant::now() + Duration::from_secs(15);
        let info = bootstrap.probe(deadline()).await.unwrap();
        let expected = VersionInfo::default();
        assert_eq!(
            info.target,
            Some(expected.build.as_ref().unwrap().target.clone())
        );
        assert_eq!(info.home, fixture.root().to_str().unwrap());
        assert!(!config.runtime.directory().exists());

        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(source, expected.clone(), &key);
        let root = fixture.root().join("install ' path");
        let root_str = root.to_str().unwrap();
        let unavailable = fixture.root().join("missing source");
        let (untrusted, _) = SigningKey::generate().unwrap();
        assert!(
            bootstrap
                .install(
                    root_str,
                    &release,
                    untrusted.public_key(),
                    source,
                    deadline()
                )
                .await
                .is_err()
        );
        assert!(!root.exists());
        assert!(
            bootstrap
                .install(
                    root_str,
                    &release,
                    key.public_key(),
                    &unavailable,
                    deadline()
                )
                .await
                .is_err()
        );
        assert!(fs::read_dir(&root).unwrap().next().is_none());

        let mismatch = signed_fixture_release(
            source,
            VersionInfo {
                product: "1.0.0".into(),
                ..expected.clone()
            },
            &key,
        );
        assert!(
            bootstrap
                .install(root_str, &mismatch, key.public_key(), source, deadline())
                .await
                .is_err()
        );
        assert!(fs::read_dir(&root).unwrap().next().is_none());

        let (path, outcome) = bootstrap
            .install(root_str, &release, key.public_key(), source, deadline())
            .await
            .unwrap();
        assert_eq!(outcome, MachineInstallOutcome::Uploaded);
        assert!(Path::new(&path).is_file());
        let retained = bootstrap
            .install(
                root_str,
                &release,
                key.public_key(),
                &unavailable,
                deadline(),
            )
            .await
            .unwrap();
        assert_eq!(retained, (path.clone(), MachineInstallOutcome::Reused));
        assert!(!config.runtime.directory().exists());

        let browser = MachineFolderBrowser {
            target: bootstrap.target.clone(),
            launcher: bootstrap.launcher.clone(),
            bootstrap: path.clone(),
            askpass: None,
        };
        let folder = browser
            .list(config.runtime.workspace().to_str(), deadline())
            .await
            .unwrap()
            .path;
        launcher.bootstrap = path;
        launcher.workspace = folder;
        launcher.install_root = root_str.into();
        let bridge = launcher
            .open(
                &release,
                key.public_key(),
                &unavailable,
                declaration(),
                deadline(),
            )
            .await
            .unwrap();
        assert_eq!(bridge.peer_version(), &expected);
        drop(bridge);
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(fs::read_dir(&root).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".bootstrap.")
        }));
    }));
}

#[test]
fn first_machine_setup_fetches_signed_assets_and_defers_reused_binary_download() {
    use cate_desktop::{
        DesktopDevice, DesktopDeviceConfig, DesktopWorkspace, DesktopWorkspaceConnection,
        DesktopWorkspaces, DeviceSshMachines, DocumentTransportError, EngineReleaseAssets,
        EngineReleaseSource, LocalReconnectProgress, MachineBootstrap, MachineInstallOutcome,
        PreparedWorkspace, SelectedWorkspaceProgress,
    };
    use cate_protocol::runtime_rpc::{Readiness, UpdateOutcome};
    use std::os::unix::fs::PermissionsExt;

    async fn stop_with_observer(
        desktop: &DesktopDevice,
        remote: &DesktopWorkspace,
        opened: &mut DesktopWorkspaceConnection,
        observer_config: DesktopDeviceConfig,
        prepared: PreparedWorkspace<'_>,
        socket: &Path,
    ) {
        let DesktopWorkspace::Remote { folder, .. } = remote else {
            panic!("expected a machine workspace");
        };
        let deadline = || Instant::now() + Duration::from_secs(15);
        let mut observing_device = Box::pin(DesktopDevice::open(observer_config))
            .await
            .unwrap();
        let mut observing = Box::new(
            Box::pin(observing_device.workspaces().open_machine(
                prepared.machine,
                folder,
                prepared.data_root,
                deadline(),
            ))
            .await
            .unwrap(),
        );
        let observer = observing.client_mut().unwrap();
        timeout(Duration::from_secs(5), async {
            while !matches!(observer.state(), cate_client::ReconnectState::Live { .. }) {
                Box::pin(observer.step()).await.unwrap();
            }
        })
        .await
        .unwrap();
        observer.retry().unwrap();

        let mut navigation = Box::pin(desktop.workspaces().navigation()).await.unwrap();
        let window = std::num::NonZeroU64::new(1).unwrap();
        navigation.open_window(window, Some(remote)).unwrap();
        let stopped = timeout(Duration::from_secs(5), async {
            loop {
                let prompt = Box::pin(opened.request_runtime_stop(&mut navigation, window))
                    .await
                    .unwrap();
                if prompt.readiness() != Readiness::Shared {
                    break prompt;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(stopped.readiness(), Readiness::Idle);
        assert_eq!(
            Box::pin(opened.answer_runtime_stop(stopped, true))
                .await
                .unwrap(),
            Some(UpdateOutcome::Committed)
        );
        let acknowledged = opened.client().unwrap().stopped_runtime().unwrap().clone();
        timeout(Duration::from_secs(5), async {
            while socket.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            Box::pin(observer.step()).await.unwrap(),
            LocalReconnectProgress::AttemptStarted
        );
        assert_eq!(
            Box::pin(observer.step()).await.unwrap(),
            LocalReconnectProgress::RuntimeStopped
        );
        assert_eq!(observer.stopped_runtime(), Some(&acknowledged));
        assert!(!observer.wake().unwrap());
        observer.persist().await.unwrap();
        drop(observing);
        assert!(
            Box::pin(observing_device.finish_exit())
                .await
                .unwrap()
                .is_empty()
        );
    }

    async fn start_in_window(
        workspaces: &DesktopWorkspaces,
        workspace: &DesktopWorkspace,
        preparation: PreparedWorkspace<'_>,
        stopped: cate_foundation::WorkspaceStopped,
        deadline: Instant,
    ) -> DesktopWorkspaceConnection {
        assert!(workspaces.history().restore(workspace).await.unwrap());
        let mut navigation = Box::pin(workspaces.navigation()).await.unwrap();
        let window = std::num::NonZeroU64::new(1).unwrap();
        navigation.open_window(window, Some(workspace)).unwrap();
        let start = navigation.begin_workspace_start(window, stopped).unwrap();
        assert_eq!(start.workspace(), workspace);
        let mut opening = Box::pin(start.start(workspaces, Some(preparation), deadline))
            .await
            .unwrap();
        loop {
            if let Some(prompt) = opening.trust_prompt() {
                opening.answer_trust(prompt, false).unwrap();
            }
            match Box::pin(opening.step(workspaces.host())).await.unwrap() {
                Some(SelectedWorkspaceProgress::HistoryRecorded(result)) => {
                    assert!(!result.unwrap());
                    return opening.take_connection().unwrap();
                }
                Some(SelectedWorkspaceProgress::Connection(_)) => {}
                event => panic!("unexpected machine Start event: {event:?}"),
            }
        }
    }

    run(Box::pin(async {
        let (fixture, config) = fixture();
        let engine = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let launcher = fixture_machine_launcher(&fixture, &config, engine);
        fs::write(
            &launcher.launcher,
            r#"#!/bin/sh
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture ] || exit 2
exec env HOME="${0%/*}" /bin/sh -c "$4"
"#,
        )
        .unwrap();
        let bootstrap = MachineBootstrap {
            target: launcher.target.clone(),
            launcher: launcher.launcher,
            askpass: None,
        };
        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(engine, VersionInfo::default(), &key);
        let (manifest, signature) = release.signed_bytes();
        let feed = fixture.root().join("release feed");
        fs::create_dir(&feed).unwrap();
        fs::write(feed.join("manifest"), manifest).unwrap();
        fs::write(feed.join("signature"), [0; 64]).unwrap();
        let curl = feed.join("curl");
        fs::write(
            &curl,
            r#"#!/bin/sh
[ "$1" = --disable ] || exit 2
for url do :; done
case "$url" in
    https://fixture.invalid/manifest|https://fixture.invalid/signature|https://fixture.invalid/binary) ;;
    *) exit 2 ;;
esac
asset=${url##*/}
printf '%s\n' "$asset" >>"$0.calls"
exec /bin/cat "${0%/*}/$asset"
"#,
        )
        .unwrap();
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
        let source = EngineReleaseSource {
            curl,
            staging_directory: fixture.root().join("downloads"),
            public_key: *key.public_key(),
        };
        let select = |target: &str| {
            assert_eq!(target, release.manifest().target);
            Ok(EngineReleaseAssets {
                build: release.manifest().build.clone(),
                manifest_url: "https://fixture.invalid/manifest".into(),
                signature_url: "https://fixture.invalid/signature".into(),
                binary_url: "https://fixture.invalid/binary".into(),
            })
        };
        let root = Path::new(&launcher.install_root);
        let install = || {
            bootstrap.install_from_release(
                &launcher.install_root,
                &source,
                select,
                Instant::now() + Duration::from_secs(15),
            )
        };
        let binary_requests = || {
            fs::read_to_string(feed.join("curl.calls"))
                .unwrap()
                .lines()
                .filter(|asset| *asset == "binary")
                .count()
        };
        assert!(install().await.is_err());
        assert!(!root.exists());
        assert_eq!(binary_requests(), 0);

        fs::write(feed.join("signature"), signature).unwrap();
        let feed_binary = feed.join("binary");
        fs::File::create(&feed_binary)
            .unwrap()
            .set_len(release.manifest().binary_size)
            .unwrap();
        assert!(install().await.is_err());
        assert_eq!(binary_requests(), 1);
        assert!(fs::read_dir(root).unwrap().next().is_none());
        assert!(
            fs::read_dir(&source.staging_directory)
                .unwrap()
                .next()
                .is_none()
        );

        fs::copy(engine, &feed_binary).unwrap();
        let (path, outcome) = install().await.unwrap();
        assert_eq!(outcome, MachineInstallOutcome::Uploaded);
        assert!(Path::new(&path).is_file());
        assert_eq!(binary_requests(), 2);
        assert!(
            fs::read_dir(&source.staging_directory)
                .unwrap()
                .next()
                .is_none()
        );

        fs::remove_file(feed_binary).unwrap();
        let deadline = || Instant::now() + Duration::from_secs(15);
        let (prepared, outcome) = bootstrap
            .prepare_from_release(
                launcher.install_root,
                std::sync::Arc::new(source),
                select,
                deadline(),
            )
            .await
            .unwrap();
        assert_eq!(outcome, MachineInstallOutcome::Reused);
        fs::remove_file(feed.join("manifest")).unwrap();
        fs::remove_file(feed.join("signature")).unwrap();
        let machines = DeviceSshMachines::open(fixture.root().join("device"))
            .await
            .unwrap();
        let project = config.runtime.workspace().to_str().unwrap();
        let folder = prepared
            .browse(&machines, Some(project), deadline())
            .await
            .unwrap();
        assert_eq!(folder.path, project);
        let created = fixture.root().join("new machine folder");
        assert_eq!(
            prepared
                .create_folder(created.to_str().unwrap(), deadline())
                .await
                .unwrap(),
            fs::canonicalize(&created).unwrap().to_str().unwrap()
        );
        assert_eq!(machines.list().await.unwrap()[0].last_folder, None);
        assert_eq!(binary_requests(), 2);
        assert!(!config.runtime.directory().exists());

        let local_data = fixture.root().join("desktop");
        let local_engines = fixture.root().join("desktop engines");
        prepare_private_directory(&local_engines).unwrap();
        let desktop_config = || DesktopDeviceConfig {
            data_root: local_data.clone(),
            engine_root: local_engines.clone(),
            release_key: *key.public_key(),
            client_name: "release-picker-fixture".into(),
            client_features: vec![],
            idle_grace: Duration::from_secs(1),
            feed: None,
            bundled_engine: None,
        };
        let mut desktop = DesktopDevice::open(desktop_config()).await.unwrap();
        let local = DesktopWorkspace::Local(config.runtime.workspace().to_owned());
        let remote = DesktopWorkspace::Remote {
            target: launcher.target,
            folder: folder.path,
        };
        let history_path = local_data.join("device/local-workspace-history.json");
        let legacy = serde_json::to_vec(&serde_json::json!({
            "format": 1, "history": { "recent": [project.as_bytes()], "sidebar": [project.as_bytes()] }
        })).unwrap();
        fs::write(&history_path, &legacy).unwrap();
        fs::set_permissions(&history_path, fs::Permissions::from_mode(0o600)).unwrap();
        let history = desktop.local().history();
        assert_eq!(
            history.list().await.unwrap().sidebar,
            std::slice::from_ref(&local)
        );
        assert_eq!(fs::read(&history_path).unwrap(), legacy);
        let alias = fixture.root().join("remote folder alias");
        std::os::unix::fs::symlink(project, &alias).unwrap();
        let machine_data_root = launcher.data_root;
        let mut opened = Box::pin(desktop.workspaces().open_machine(
            &prepared,
            alias.to_str().unwrap(),
            machine_data_root.clone(),
            deadline(),
        ))
        .await
        .unwrap();
        assert_eq!(
            history.list().await.unwrap().recent,
            std::slice::from_ref(&local)
        );
        loop {
            let client = opened.client_mut().unwrap();
            if client.session().core().state() == cate_client::DocumentConnectionState::Live
                && client
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == cate_client::TrustState::AwaitingDecision)
            {
                client.decide_trust(false).unwrap();
            }
            match opened.step().await.unwrap() {
                SelectedWorkspaceProgress::HistoryRecorded(result) => {
                    assert!(result.unwrap());
                    break;
                }
                SelectedWorkspaceProgress::Connection(_) => {}
                event => panic!("unexpected machine event before history: {event:?}"),
            }
        }
        let recorded = history.list().await.unwrap();
        assert_eq!(recorded.sidebar, [local.clone(), remote.clone()]);
        assert_eq!(recorded.recent, [remote.clone(), local.clone()]);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(history_path).unwrap()).unwrap()
                ["format"],
            2
        );
        assert_eq!(
            opened.client().unwrap().session().peer_version(),
            Some(&VersionInfo::default())
        );
        assert!(opened.remember_opened_folder(&machines).await.unwrap());
        assert_eq!(
            machines.list().await.unwrap()[0].last_folder.as_deref(),
            Some(project)
        );
        let nested = config.runtime.workspace().join("nested ' machine folder");
        fs::create_dir(&nested).unwrap();
        let nested_config = EngineConfig::new(&nested, &config.data.root).unwrap();
        let failure = Box::pin(desktop.workspaces().open_machine(
            &prepared,
            nested.to_str().unwrap(),
            machine_data_root.clone(),
            deadline(),
        ))
        .await;
        let Err(cate_desktop::DocumentTransportError::MachineWorkspaceOverlap(conflict)) = failure
        else {
            panic!("selected machine bridge did not return its active workspace");
        };
        assert_eq!(conflict.requested, nested.to_str().unwrap());
        assert_eq!(conflict.active, project);
        assert!(!nested_config.runtime.directory().exists());
        let removed = fixture.root().join("removed machine folder");
        let failure = Box::pin(desktop.workspaces().open_machine(
            &prepared,
            removed.to_str().unwrap(),
            machine_data_root.clone(),
            deadline(),
        ))
        .await
        .err()
        .expect("a missing machine folder opened");
        assert!(matches!(
            cate_desktop::ConnectionProblem::from_open_error(&failure),
            Some(cate_desktop::ConnectionProblem::FolderMissing { .. })
        ));
        assert_eq!(history.list().await.unwrap(), recorded);
        assert_eq!(binary_requests(), 2);
        let mut opened = DesktopWorkspaceConnection::Machine(Box::new(opened));
        Box::pin(stop_with_observer(
            &desktop,
            &remote,
            &mut opened,
            DesktopDeviceConfig {
                data_root: fixture.root().join("observer-desktop"),
                ..desktop_config()
            },
            PreparedWorkspace {
                machine: &prepared,
                data_root: machine_data_root.clone(),
            },
            &config.runtime.socket(),
        ))
        .await;
        drop(opened);
        assert!(desktop.finish_exit().await.unwrap().is_empty());
        let mut reopened = DesktopDevice::open(desktop_config()).await.unwrap();
        let workspaces = reopened.workspaces();
        let history = workspaces.history();
        assert!(
            history
                .reorder(&[remote.clone(), local.clone()])
                .await
                .unwrap()
        );
        assert!(history.close(&remote).await.unwrap());
        let missing = Box::pin(workspaces.open_saved(&remote, None, deadline())).await;
        assert!(
            matches!(missing, Err(cate_desktop::DocumentTransportError::Io(error)) if error.kind() == io::ErrorKind::InvalidInput)
        );
        let preparation = || {
            Some(PreparedWorkspace {
                machine: &prepared,
                data_root: machine_data_root.clone(),
            })
        };
        let ordinary = Box::pin(workspaces.open_saved(&remote, preparation(), deadline())).await;
        let Err(DocumentTransportError::WorkspaceStopped(stopped)) = ordinary else {
            panic!("saved machine workspace did not report its deliberate stop");
        };
        assert_eq!(
            cate_foundation::read_workspace_stop(&config.runtime).unwrap(),
            Some(stopped.clone())
        );
        let outdated = cate_foundation::WorkspaceStopped {
            epoch: cate_model::EpochId::new("outdated-machine-stop").unwrap(),
        };
        let start = |approval| {
            Box::pin(workspaces.start_stopped_machine(
                &prepared,
                project,
                machine_data_root.clone(),
                approval,
                deadline(),
            ))
        };
        assert!(start(&outdated).await.is_err());
        assert!(!config.runtime.socket().exists());
        assert_eq!(
            cate_foundation::read_workspace_stop(&config.runtime).unwrap(),
            Some(stopped.clone())
        );
        assert_eq!(
            history.list().await.unwrap().sidebar,
            std::slice::from_ref(&local)
        );
        let mut saved = Box::pin(start_in_window(
            workspaces,
            &remote,
            preparation().unwrap(),
            stopped.clone(),
            deadline(),
        ))
        .await;
        assert_eq!(
            saved.client().unwrap().session().peer_version(),
            Some(&VersionInfo::default())
        );
        let epoch = &saved
            .client()
            .unwrap()
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .epoch;
        assert_ne!(epoch, &stopped.epoch);
        assert_eq!(
            cate_foundation::read_workspace_stop(&config.runtime).unwrap(),
            None
        );
        assert_eq!(binary_requests(), 2);
        // What a refused folder beside it does: reach the running workspace,
        // ask what would end and stop it for everyone.
        let running = workspaces.running_here();
        let at = |folder| cate_desktop::RunningAt::Machine(preparation().unwrap(), folder);
        assert!(running.work(at(project)).await.unwrap().is_empty());
        assert!(running.work(at(nested.to_str().unwrap())).await.is_err());
        running.stop(at(project)).await.unwrap();
        timeout(Duration::from_secs(5), async {
            while cate_foundation::read_workspace_stop(&config.runtime)
                .unwrap()
                .is_none()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let client = saved.client_mut().unwrap();
        client.stop();
        client.persist().await.unwrap();
        drop(saved);
        assert_eq!(
            history.list().await.unwrap().sidebar,
            [local.clone(), remote.clone()]
        );
        assert!(history.forget(&remote).await.unwrap());
        assert_eq!(history.list().await.unwrap().recent, [local]);
        timeout(Duration::from_secs(5), async {
            while config.runtime.socket().exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(start(&stopped).await.is_err());
        assert!(!config.runtime.socket().exists());
        assert!(reopened.finish_exit().await.unwrap().is_empty());
    }));
}

#[test]
fn installed_bridge_and_detached_engine_hold_the_build_until_idle_exit() {
    run(async {
        let (fixture, config) = fixture();
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let root = fixture.root().join("engine installs");
        prepare_private_directory(&root).unwrap();
        let version = VersionInfo::default();
        let build = version.build.unwrap();
        let (binary_size, digest) =
            cate_foundation::sha256_reader(fs::File::open(source).unwrap()).unwrap();
        let manifest = EngineReleaseManifest {
            format: 1,
            build: build.id.expect("use cargo xtask test"),
            version: version.product,
            compatibility: version.compatibility,
            target: build.target,
            binary_size,
            binary_sha256: cate_foundation::sha256_hex_digest(digest),
        };
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let signature = key
            .sign(&engine_release_signing_message(&bytes).unwrap())
            .unwrap();
        let release = VerifiedEngineRelease::verify(
            &bytes,
            &signature,
            key.public_key(),
            &manifest.build,
            &manifest.target,
        )
        .unwrap();
        let installed = release
            .install(&root, fs::File::open(source).unwrap())
            .unwrap();
        let mismatched = Command::new(source)
            .arg("bridge")
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(&config.data.root)
            .arg("--install-root")
            .arg(&root)
            .output()
            .unwrap();
        assert!(!mismatched.status.success());
        assert!(mismatched.stdout.is_empty());
        assert!(!config.runtime.directory().exists());
        let executable = installed.verified_executable().unwrap();
        let mut process = OwnedProcess(Some(
            Command::new(executable)
                .arg("bridge")
                .arg(config.runtime.workspace())
                .arg("--data-root")
                .arg(&config.data.root)
                .arg("--install-root")
                .arg(&root)
                .arg("--idle-timeout-seconds")
                .arg("1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        ));
        let (mut read, mut write) = process.pipes();
        assert_eq!(hello(&mut read, &mut write).await, VersionInfo::default());
        let direct = NegotiatedConnection::connect_client(
            cate_transport::connect_local(&config.runtime.socket())
                .await
                .unwrap(),
            VersionInfo::default(),
            declaration(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        assert_eq!(release.retire(&root).unwrap(), EngineRetirement::InUse);
        drop(write);
        assert!(process.exited(Duration::from_secs(3)).await.success());
        assert_eq!(release.retire(&root).unwrap(), EngineRetirement::InUse);
        drop((read, direct));
        timeout(Duration::from_secs(5), async {
            loop {
                match release.retire(&root).unwrap() {
                    EngineRetirement::InUse => tokio::time::sleep(Duration::from_millis(10)).await,
                    EngineRetirement::Removed => break,
                    EngineRetirement::AlreadyAbsent => {
                        panic!("build disappeared before retirement")
                    }
                }
            }
        })
        .await
        .expect("idle engine must release its build");
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn concurrent_launchers_share_one_runtime_and_keep_exact_child_handles_for_cleanup() {
    run(async {
        let (_fixture, config) = fixture();
        let mut first = OwnedProcess::default();
        let mut second = OwnedProcess::default();
        let (left, right) = tokio::join!(
            connect_or_start_local(
                &config,
                Path::new(env!("CARGO_BIN_EXE_cate-engine")),
                &mut first.0,
                Duration::from_secs(1)
            ),
            connect_or_start_local(
                &config,
                Path::new(env!("CARGO_BIN_EXE_cate-engine")),
                &mut second.0,
                Duration::from_secs(1)
            ),
        );
        let left = NegotiatedConnection::connect_client(
            left.unwrap(),
            VersionInfo::default(),
            declaration(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        let right = NegotiatedConnection::connect_client(
            right.unwrap(),
            VersionInfo::default(),
            declaration(),
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .unwrap();
        // A third connection must reuse it and never create another candidate.
        let mut reused = None;
        let stream = connect_or_start_local(
            &config,
            Path::new("/not-used-for-existing-runtime"),
            &mut reused,
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(reused.is_none());
        drop(stream);
        drop(left);
        drop(right);
        for child in [&mut first, &mut second] {
            if child.0.is_some() {
                child.exited(Duration::from_secs(4)).await;
            }
        }
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn unsafe_endpoints_fail_without_starting_a_child_or_replacing_evidence() {
    run(async {
        use std::os::unix::fs::PermissionsExt;
        let (_fixture, config) = fixture();
        let endpoint = config.acquire_local_endpoint().unwrap();
        drop(endpoint);
        let socket = config.runtime.socket();
        fs::write(&socket, b"not a socket").unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let mut launched = None;
        let error = connect_or_start_local(
            &config,
            Path::new(env!("CARGO_BIN_EXE_cate-engine")),
            &mut launched,
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(launched.is_none());
        assert_eq!(fs::read(socket).unwrap(), b"not a socket");
    });
}

#[test]
fn stalled_stdout_pipe_fails_with_a_bound_and_releases_the_upstream_socket() {
    run(async {
        use tokio::io::AsyncWriteExt;
        let (_fixture, config) = fixture();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let mut process = bridge(&config);
        let probe = endpoint.accept().await.unwrap();
        drop(
            NegotiatedConnection::accept(
                probe,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap(),
        );
        let mut upstream = endpoint.accept().await.unwrap();
        let sending =
            tokio::spawn(async move { upstream.write_all(&vec![7; 4 * 1024 * 1024]).await });
        // Both stdio pipes remain owned and open, but no one drains stdout.
        assert!(!process.exited(Duration::from_secs(8)).await.success());
        assert!(sending.await.unwrap().is_err());
        drop(endpoint);
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn cancelled_startup_retains_the_actual_child_handle_in_the_callers_job_slot() {
    run(async {
        use std::os::unix::fs::PermissionsExt;
        let (fixture, config) = fixture();
        let executable = fixture.root().join("stalled-engine");
        fs::write(&executable, b"#!/bin/sh\nexec /bin/sleep 20\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut owned = OwnedProcess::default();
        assert!(
            timeout(
                Duration::from_millis(100),
                connect_or_start_local(&config, &executable, &mut owned.0, Duration::from_secs(1))
            )
            .await
            .is_err()
        );
        assert!(
            owned
                .0
                .as_mut()
                .expect("the launched job survives future cancellation")
                .try_wait()
                .unwrap()
                .is_none()
        );
        assert!(!config.runtime.socket().exists());
        // This isolated fixture owns and reaps its exact OS child in Drop.
    });
}

#[test]
fn a_bound_socket_does_not_hide_failed_security_restoration() {
    run(async {
        use std::os::unix::fs::PermissionsExt;
        let (_fixture, config) = fixture();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let security = config.runtime.directory().join("devices.json");
        fs::write(&security, b"invalid security evidence").unwrap();
        fs::set_permissions(&security, fs::Permissions::from_mode(0o600)).unwrap();
        drop(endpoint);
        let mut owned = OwnedProcess::default();
        assert!(
            connect_or_start_local(
                &config,
                Path::new(env!("CARGO_BIN_EXE_cate-engine")),
                &mut owned.0,
                Duration::from_secs(1)
            )
            .await
            .is_err()
        );
        assert!(!owned.exited(Duration::from_secs(3)).await.success());
        assert_eq!(fs::read(security).unwrap(), b"invalid security evidence");
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn stalled_upstream_bounds_stdin_backpressure_and_process_exit() {
    run(async {
        let (_fixture, config) = fixture();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let mut process = bridge(&config);
        let (_read, mut write) = process.pipes();
        let probe = endpoint.accept().await.unwrap();
        drop(
            NegotiatedConnection::accept(
                probe,
                VersionInfo::default(),
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap(),
        );
        let upstream = endpoint.accept().await.unwrap();
        let writing = tokio::spawn(async move {
            write
                .enqueue(&Frame::Binary(vec![8; 4 * 1024 * 1024].into()))
                .unwrap();
            write.flush().await
        });
        // The actual upstream socket stays open but never consumes input.
        assert!(!process.exited(Duration::from_secs(8)).await.success());
        assert!(writing.await.unwrap().is_err());
        drop(upstream);
        drop(endpoint);
        assert!(!config.runtime.socket().exists());
    });
}
