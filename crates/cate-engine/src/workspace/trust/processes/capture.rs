use super::TrustedProcessStatus;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::{
    io::{self, PipeReader, Read},
    process::Stdio,
    time::{Duration, Instant},
};

pub(crate) const MAX_CAPTURE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_CAPTURE_TIME: Duration = Duration::from_secs(8);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureFailure {
    TimedOut,
    OutputLimit,
    Io,
    Stopped,
}
/// Private process output never implements Debug.
pub(crate) struct CaptureOutput {
    pub status: TrustedProcessStatus,
    pub bytes: Vec<u8>,
    pub failure: Option<CaptureFailure>,
}
pub(crate) struct CaptureOptions {
    pub limit: usize,
    pub timeout: Duration,
    pub complete: Box<dyn FnOnce(CaptureOutput) + Send>,
}
impl CaptureOptions {
    pub fn valid(&self) -> bool {
        self.limit > 0
            && self.limit <= MAX_CAPTURE_BYTES
            && !self.timeout.is_zero()
            && self.timeout <= MAX_CAPTURE_TIME
    }
}
pub(super) struct Capture {
    stdout: Option<PipeReader>,
    bytes: Vec<u8>,
    limit: usize,
    deadline: Instant,
    failure: Option<CaptureFailure>,
    complete: Option<Box<dyn FnOnce(CaptureOutput) + Send>>,
}
impl Capture {
    pub fn prepare(options: CaptureOptions) -> io::Result<(Self, Stdio)> {
        let (stdout, writer) = std::io::pipe()?;
        fcntl_setfl(&stdout, fcntl_getfl(&stdout)? | OFlags::NONBLOCK)?;
        Ok((
            Self {
                stdout: Some(stdout),
                bytes: vec![],
                limit: options.limit,
                deadline: Instant::now() + options.timeout,
                failure: None,
                complete: Some(options.complete),
            },
            Stdio::from(writer),
        ))
    }
    pub fn closed(&self) -> bool {
        self.stdout.is_none()
    }
    fn fail(&mut self, failure: CaptureFailure) {
        self.failure.get_or_insert(failure);
        self.stdout = None;
    }
    pub fn pump(&mut self) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            self.fail(CaptureFailure::TimedOut);
            return Err(io::ErrorKind::TimedOut.into());
        }
        for _ in 0..4 {
            let Some(stdout) = &mut self.stdout else {
                return Ok(());
            };
            let mut bytes = [0; 16 * 1024];
            match stdout.read(&mut bytes) {
                Ok(0) => {
                    self.stdout = None;
                    return Ok(());
                }
                Ok(n) => {
                    if self.bytes.len() + n > self.limit {
                        self.fail(CaptureFailure::OutputLimit);
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    self.bytes.extend_from_slice(&bytes[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.fail(CaptureFailure::Io);
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    pub fn stop(&mut self) {
        self.fail(CaptureFailure::Stopped);
    }
    pub fn finish(&mut self, status: TrustedProcessStatus) {
        if let Some(complete) = self.complete.take() {
            complete(CaptureOutput {
                status,
                bytes: std::mem::take(&mut self.bytes),
                failure: self.failure,
            });
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod phase2_live_harness;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineConfig, TrustedProcessSpec};
    use std::{
        collections::BTreeMap,
        path::Path,
        sync::{Arc, Mutex, atomic::AtomicBool},
    };
    #[test]
    fn native_capture_completion_and_adoption_survive_canceled_observation() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(15), async {
                    let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    std::fs::create_dir(&root).unwrap();
                    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                        .open_trust(crate::workspace::SettingsView::defaults())
                        .await
                        .unwrap();
                    let trust = owner.handle();
                    trust
                        .change(cate_protocol::trust_rpc::TrustChange {
                            expected: trust.current().cursor,
                            trusted: true,
                        })
                        .await
                        .unwrap();
                    let output = Arc::new(Mutex::new(None));
                    let completed = output.clone();
                    let lease = Arc::new(Mutex::new(None));
                    let adopted = lease.clone();
                    let (entered, entry) = std::sync::mpsc::channel();
                    let (release, released) = std::sync::mpsc::channel();
                    let worker = trust.clone();
                    let observer = tokio::spawn(async move {
                        worker
                            .start_capture_owned(
                                TrustedProcessSpec {
                                    program: "/bin/sh".into(),
                                    args: vec!["-c".into(), r"printf 'fixture\000'".into()],
                                    environment: BTreeMap::new(),
                                },
                                CaptureOptions {
                                    limit: MAX_CAPTURE_BYTES,
                                    timeout: MAX_CAPTURE_TIME,
                                    complete: Box::new(move |value| {
                                        *completed.lock().unwrap() = Some(value)
                                    }),
                                },
                                super::super::TerminalLaunchScope {
                                    open: Arc::new(AtomicBool::new(true)),
                                    caller: None,
                                    authorized_by: None,
                                    worktree: None,
                                },
                                move |result| {
                                    entered.send(()).unwrap();
                                    released.recv_timeout(Duration::from_secs(10)).unwrap();
                                    *adopted.lock().unwrap() = Some(result.unwrap());
                                },
                            )
                            .await
                    });
                    tokio::task::spawn_blocking(move || {
                        entry.recv_timeout(Duration::from_secs(10)).unwrap()
                    })
                    .await
                    .unwrap();
                    observer.abort();
                    assert!(observer.await.unwrap_err().is_cancelled());
                    release.send(()).unwrap();
                    loop {
                        match trust.reap_processes().await {
                            Ok(()) | Err(crate::TrustError::Capacity) => {}
                            Err(error) => panic!("capture pump: {error}"),
                        }
                        if output.lock().unwrap().is_some() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    let output = output.lock().unwrap().take().unwrap();
                    assert!(output.failure.is_none());
                    assert!(output.status.exit.unwrap().success());
                    assert_eq!(output.bytes, b"fixture\0");
                    lease.lock().unwrap().take();
                    trust.reap_processes().await.unwrap();
                    assert_eq!(trust.tracked_processes().unwrap(), 0);
                    owner.shutdown().await.unwrap();
                })
                .await
                .unwrap();
            });
    }
    #[test]
    fn captured_execution_rechecks_initiating_caller_on_actual_native_worker() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                let settings = crate::workspace::MachineSettings::open(
                    endpoint.paths().directory(),
                    endpoint.epoch().clone(),
                )
                .await
                .unwrap();
                let owner = endpoint.open_trust(settings.view()).await.unwrap();
                let trust = owner.handle();
                trust
                    .change(cate_protocol::trust_rpc::TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                let mut policy = settings.view().cli_policy();
                policy.enabled = true;
                settings.set_cli_policy(&policy).await;
                let called = Arc::new(AtomicBool::new(false));
                let complete = called.clone();
                let result = trust
                    .start_capture_owned(
                        TrustedProcessSpec {
                            program: "/bin/sh".into(),
                            args: vec!["-c".into(), "printf private".into()],
                            environment: BTreeMap::new(),
                        },
                        CaptureOptions {
                            limit: MAX_CAPTURE_BYTES,
                            timeout: MAX_CAPTURE_TIME,
                            complete: Box::new(move |_| {
                                complete.store(true, std::sync::atomic::Ordering::Release);
                            }),
                        },
                        super::super::TerminalLaunchScope {
                            open: Arc::new(AtomicBool::new(true)),
                            caller: None,
                            authorized_by: Some(
                                cate_protocol::CallerToken::new(&"0".repeat(32), [9; 32]).unwrap(),
                            ),
                            worktree: None,
                        },
                        |r| r,
                    )
                    .await
                    .unwrap();
                assert!(matches!(result, Err(crate::TrustedProcessError::Unknown)));
                assert!(!called.load(std::sync::atomic::Ordering::Acquire));
                assert_eq!(trust.tracked_processes().unwrap(), 0);
                owner.shutdown().await.unwrap();
            });
    }
    #[test]
    fn captured_exit_keeps_activity_until_the_last_output_writer_closes() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let fixture=cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root=fixture.root().join("p");std::fs::create_dir(&root).unwrap();
                let config=EngineConfig::new(&root,&fixture.root().join("d")).unwrap();
                let owner=Arc::new(config.acquire_local_endpoint().unwrap()).open_trust(crate::workspace::SettingsView::defaults()).await.unwrap();let trust=owner.handle();
                trust.change(cate_protocol::trust_rpc::TrustChange{expected:trust.current().cursor,trusted:true}).await.unwrap();
                let release=fixture.root().join("release-output");let output=Arc::new(Mutex::new(None));let completed=output.clone();
                // A bounded background writer retains stdout after the direct child exits.
                let script=r#"(n=0; while [ ! -f "$RELEASE_CAPTURE" ] && [ "$n" -lt 200 ]; do /bin/sleep 0.01; n=$((n+1)); done; printf late) & exit 0"#;
                let resource=trust.start_capture_owned(TrustedProcessSpec{program:"/bin/sh".into(),args:vec!["-c".into(),script.into()],environment:BTreeMap::from([("RELEASE_CAPTURE".into(),release.as_os_str().to_owned())])},
                    CaptureOptions{limit:MAX_CAPTURE_BYTES,timeout:MAX_CAPTURE_TIME,complete:Box::new(move|value|*completed.lock().unwrap()=Some(value))},
                    super::super::TerminalLaunchScope {
                        open: Arc::new(AtomicBool::new(true)),
                        caller: None,
                        authorized_by: None,
                        worktree: None,
                    }, |result| result).await.unwrap().unwrap();
                loop {
                    match trust.reap_processes().await {Ok(())|Err(crate::TrustError::Capacity)=>{},Err(error)=>panic!("capture pump: {error}")}
                    if trust.cached_process_status(resource.id()).is_ok_and(|s|s.is_some_and(|s|s.exit.is_some())){break;}
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                assert!(output.lock().unwrap().is_none());assert_eq!(*trust.process_activity().borrow(),1);
                std::fs::write(&release,b"release").unwrap();
                loop {
                    match trust.reap_processes().await {Ok(())|Err(crate::TrustError::Capacity)=>{},Err(error)=>panic!("capture pump: {error}")}
                    if output.lock().unwrap().is_some(){break;}
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let output=output.lock().unwrap().take().unwrap();assert!(output.failure.is_none());assert_eq!(output.bytes,b"late");assert!(output.status.exit.unwrap().success());
                assert_eq!(*trust.process_activity().borrow(),0);drop(resource);owner.shutdown().await.unwrap();
            }).await.unwrap();
        });
    }
    #[test]
    fn capture_before_native_admission_restores_its_head_when_worker_is_busy() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(15), async {
                    let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    std::fs::create_dir(&root).unwrap();
                    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let runtime = config
                        .start_local_terminals_with_shell(crate::TerminalShellProfile {
                            preferred: Some(crate::ShellCandidate {
                                program: "/bin/sh".into(),
                                args: vec![],
                            }),
                            fallbacks: vec![],
                            home: fixture.root().to_owned(),
                            terminal_type: "xterm-256color".into(),
                            environment: BTreeMap::new(),
                        })
                        .await
                        .unwrap();
                    let trust = runtime.trust();
                    trust
                        .change(cate_protocol::trust_rpc::TrustChange {
                            expected: trust.current().cursor,
                            trusted: true,
                        })
                        .await
                        .unwrap();
                    let (entered, entry) = std::sync::mpsc::channel();
                    let (release, released) = std::sync::mpsc::channel();
                    let worker = trust.clone();
                    let blocking = tokio::spawn(async move {
                        worker
                            .process_work(move |_, _| {
                                entered.send(()).unwrap();
                                released.recv_timeout(Duration::from_secs(10)).unwrap();
                            })
                            .await
                    });
                    tokio::task::spawn_blocking(move || {
                        entry.recv_timeout(Duration::from_secs(10)).unwrap()
                    })
                    .await
                    .unwrap();
                    let sessions = runtime.terminal_sessions().unwrap();
                    let request = crate::LoginCaptureRequest {
                        epoch: runtime.endpoint().epoch().clone(),
                        operation: 1,
                        environment_program: "/usr/bin/env".into(),
                        timeout: MAX_CAPTURE_TIME,
                    };
                    let line = trust.fill_worker_line();
                    assert!(matches!(
                        sessions.capture_login_environment(request.clone()).await,
                        Err(crate::TerminalSessionError::Busy)
                    ));
                    assert!(sessions.login_capture_status().unwrap().is_none());
                    drop(line);
                    release.send(()).unwrap();
                    blocking.await.unwrap().unwrap();
                    trust
                        .change(cate_protocol::trust_rpc::TrustChange {
                            expected: trust.current().cursor,
                            trusted: false,
                        })
                        .await
                        .unwrap();
                    let retried = sessions.capture_login_environment(request).await.unwrap();
                    assert_eq!(retried.operation, 1);
                    assert_eq!(
                        retried.outcome,
                        crate::LoginCaptureOutcome::Failed {
                            reason: crate::LoginCaptureFailure::Untrusted
                        }
                    );
                    assert_eq!(trust.tracked_processes().unwrap(), 0);
                })
                .await
                .unwrap();
            });
    }

    /// Other work on the trust worker, such as a file listing, does not make a
    /// Git request fail with a shell that is not ready.
    #[test]
    fn waiting_for_the_login_shell_outlasts_a_busy_worker() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                std::fs::create_dir(&root).unwrap();
                let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let mut runtime = config
                    .start_local_terminals_with_shell(crate::TerminalShellProfile {
                        preferred: Some(crate::ShellCandidate {
                            program: "/bin/sh".into(),
                            args: vec![],
                        }),
                        fallbacks: vec![],
                        home: fixture.root().to_owned(),
                        terminal_type: "xterm-256color".into(),
                        environment: BTreeMap::new(),
                    })
                    .await
                    .unwrap();
                runtime.enable_agent_discovery(None).unwrap();
                let sessions = runtime.terminal_sessions().unwrap();
                sessions
                    .configure_startup_login("/usr/bin/env".into(), MAX_CAPTURE_TIME)
                    .unwrap();
                let trust = runtime.trust();
                trust
                    .change(cate_protocol::trust_rpc::TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                let (entered, entry) = std::sync::mpsc::channel();
                let (release, released) = std::sync::mpsc::channel();
                let worker = trust.clone();
                let blocking = tokio::spawn(async move {
                    worker
                        .process_work(move |_, _| {
                            entered.send(()).unwrap();
                            released.recv_timeout(Duration::from_secs(10)).unwrap();
                        })
                        .await
                });
                tokio::task::spawn_blocking(move || {
                    entry.recv_timeout(Duration::from_secs(10)).unwrap()
                })
                .await
                .unwrap();
                let mut waiting = std::pin::pin!(sessions.agent_providers_after_login());
                let early = tokio::time::timeout(Duration::from_millis(250), &mut waiting).await;
                assert!(early.is_err(), "gave up on a busy worker: {early:?}");
                release.send(()).unwrap();
                blocking.await.unwrap().unwrap();
                let pump = async {
                    loop {
                        let _ = trust.reap_processes().await;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                };
                tokio::select! {
                    providers = waiting => { providers.unwrap(); }
                    () = pump => unreachable!(),
                    () = tokio::time::sleep(Duration::from_secs(20)) => panic!("still waiting"),
                }
                let captured = sessions.login_capture_status().unwrap().unwrap();
                assert!(matches!(
                    captured.outcome,
                    crate::LoginCaptureOutcome::Captured { .. }
                ));
            });
    }
}
