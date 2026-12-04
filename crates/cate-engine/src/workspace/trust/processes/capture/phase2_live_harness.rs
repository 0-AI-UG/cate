use super::{CaptureFailure, CaptureOptions, MAX_CAPTURE_BYTES};
use crate::{
    EngineConfig, TrustError, TrustHandle, TrustOwner, TrustedProcess, TrustedProcessError,
    TrustedProcessId, TrustedProcessSpec,
};
use cate_protocol::trust_rpc::TrustChange;
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

#[tokio::test]
async fn capture_timeout_retires_the_owned_grandchild_holding_stdout() {
    timeout(Duration::from_secs(6), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (owner, _) = open_private_tui_owner(&fixture).await;
        let trust = owner.handle();
        let unrelated = start_unrelated_terminal(&trust).await;
        let ready = fixture.root().join("owned-output-holder");
        let (completed, mut completion) = oneshot::channel();
        let script = r#"
/bin/sleep 8 &
helper=$!
printf 'GRANDCHILD:%s\n' "$helper"
printf '%s\n' "$helper" > "$CAPTURE_READY"
wait "$helper"
"#;
        let resource = trust
            .start_capture_owned(
                TrustedProcessSpec {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), script.into()],
                    environment: BTreeMap::from([(
                        "CAPTURE_READY".into(),
                        ready.as_os_str().to_owned(),
                    )]),
                },
                CaptureOptions {
                    timeout: Duration::from_millis(1500),
                    limit: MAX_CAPTURE_BYTES,
                    complete: Box::new(move |value| {
                        let _ = completed.send(value);
                    }),
                },
                super::super::TerminalLaunchScope {
                    open: Arc::new(AtomicBool::new(true)),
                    caller: None,
                    authorized_by: None,
                    worktree: None,
                },
                |result| result,
            )
            .await
            .unwrap()
            .unwrap();
        let grandchild: u32 = loop {
            if let Some(pid) = fs::read_to_string(&ready)
                .ok()
                .and_then(|line| line.trim().parse().ok())
            {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        };
        assert!(
            is_live(grandchild),
            "private grandchild exited before the native capture timeout"
        );

        let outcome = loop {
            match trust.reap_processes().await {
                Ok(()) | Err(TrustError::Capacity) => {}
                Err(error) => panic!("native capture pump failed: {error}"),
            }
            match completion.try_recv() {
                Ok(outcome) => break outcome,
                Err(oneshot::error::TryRecvError::Empty) => sleep(Duration::from_millis(10)).await,
                Err(oneshot::error::TryRecvError::Closed) => {
                    panic!("native capture dropped its completion callback")
                }
            }
        };
        assert_eq!(outcome.failure, Some(CaptureFailure::TimedOut));
        assert_eq!(
            outcome.bytes,
            format!("GRANDCHILD:{grandchild}\n").as_bytes()
        );
        assert!(outcome.status.exit.is_some());
        timeout(Duration::from_secs(2), async {
            while is_live(grandchild) {
                sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("native capture timeout left its stdout-holding grandchild live");
        drop(resource);
        assert_unrelated_terminal_is_live(&trust, &unrelated).await;
        owner.shutdown().await.unwrap();
    })
    .await
    .expect("native capture timed out without a bounded cleanup receipt");
}

fn is_live(pid: u32) -> bool {
    let output = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .unwrap();
    let state = std::str::from_utf8(&output.stdout).unwrap().trim();
    output.status.success() && !state.is_empty() && !state.starts_with('Z')
}

#[tokio::test]
async fn stopping_a_native_tui_after_completion_retires_its_process_group() {
    assert!(tui_completion_retired_the_helper(false).await);
}

#[tokio::test]
#[ignore = "gap: native-tui-detached-descendant-cleanup"]
async fn stopping_a_native_tui_after_completion_retires_a_detached_descendant() {
    assert!(
        tui_completion_retired_the_helper(true).await,
        "the native PTY stopped its own leader while its detached descendant remained live"
    );
}

#[test]
#[ignore = "subprocess for a disposable native TUI"]
fn owned_tui_helper() {
    use std::io::{IsTerminal, Write};

    let workspace = Path::new(".");
    let mode = std::env::var("CATE_TEST_PTY_HELPER_MODE").unwrap();
    assert!(std::io::stdout().is_terminal());
    if mode == "detached" {
        rustix::process::setsid().expect("own a separate private process session");
    }
    fs::write(workspace.join("helper-pid"), std::process::id().to_string()).unwrap();
    println!("tui-completion-seen");
    std::io::stdout().flush().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !workspace.join("release-helper").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

async fn tui_completion_retired_the_helper(detached: bool) -> bool {
    timeout(Duration::from_secs(6), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (owner, workspace) = open_private_tui_owner(&fixture).await;
        let trust = owner.handle();
        let unrelated = start_unrelated_terminal(&trust).await;
        let executable = std::env::current_exe().unwrap();
        let (_, module) = module_path!().split_once("::").unwrap();
        let script = r#""$CATE_TEST_PTY_HELPER" --ignored --exact "$CATE_TEST_PTY_HELPER_NAME" --nocapture & wait "$!""#;
        let terminal = trust.start_pty(
            TrustedProcessSpec {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                environment: BTreeMap::from([
                    ("CATE_TEST_PTY_HELPER".into(), executable.into_os_string()),
                    ("CATE_TEST_PTY_HELPER_NAME".into(), format!("{module}::owned_tui_helper").into()),
                    ("CATE_TEST_PTY_HELPER_MODE".into(), if detached { "detached" } else { "same-group" }.into()),
                ]),
            },
            NATIVE_TUI_SIZE,
        ).await.unwrap();
        let mut output = Vec::new();
        let marker = b"tui-completion-seen";
        while !output.windows(marker.len()).any(|bytes| bytes == marker) {
            output.extend(read_tui_output(&trust, terminal.id()).await);
            assert!(output.len() < MAX_CAPTURE_BYTES);
        }
        let helper: u32 = fs::read_to_string(workspace.join("helper-pid")).unwrap().parse().unwrap();
        assert!(is_live(helper));
        let leader = rustix::process::Pid::from_raw(i32::try_from(terminal.pid()).unwrap()).unwrap();
        let helper_pid = rustix::process::Pid::from_raw(i32::try_from(helper).unwrap()).unwrap();
        let helper_session = rustix::process::getsid(Some(helper_pid)).unwrap();
        assert_eq!(helper_session, if detached { helper_pid } else { leader });
        assert_eq!(rustix::process::getpgid(Some(helper_pid)).unwrap(), if detached { helper_pid } else { leader });

        let stopped = trust.stop_process(terminal.id()).await.unwrap();
        assert!(stopped.exit.is_some());
        let retired = timeout(Duration::from_millis(750), wait_for_helper_exit(helper)).await.is_ok();
        fs::write(workspace.join("release-helper"), b"").unwrap();
        timeout(Duration::from_secs(1), wait_for_helper_exit(helper)).await.unwrap();
        drop(terminal);
        assert_unrelated_terminal_is_live(&trust, &unrelated).await;
        owner.shutdown().await.unwrap();
        retired
    }).await.expect("isolated native TUI completion deadline")
}

async fn wait_for_helper_exit(pid: u32) {
    while is_live(pid) {
        sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn native_tui_streams_more_than_four_mib_in_bounded_reads() {
    timeout(Duration::from_secs(28), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (owner, _) = open_private_tui_owner(&fixture).await;
        let trust = owner.handle();
        let requested = 5 * 1024 * 1024;
        let script = format!(
            r#"/usr/bin/head -c {requested} /dev/zero | /usr/bin/tr '\000' x; IFS= read -r keep"#
        );
        let terminal = trust
            .start_pty(
                TrustedProcessSpec {
                    program: "/bin/sh".into(),
                    args: vec!["-c".into(), script.into()],
                    environment: BTreeMap::new(),
                },
                NATIVE_TUI_SIZE,
            )
            .await
            .unwrap();
        let mut received = 0;
        let drained = timeout(Duration::from_secs(20), async {
            while received < requested {
                let bytes = read_tui_output(&trust, terminal.id()).await;
                assert!(bytes.iter().all(|byte| *byte == b'x'));
                received += bytes.len();
            }
        })
        .await;
        assert!(
            drained.is_ok(),
            "drained {received} of {requested} bytes before the deadline"
        );
        assert_eq!(received, requested);
        assert!(
            trust
                .process_status(terminal.id())
                .await
                .unwrap()
                .exit
                .is_none()
        );
        assert!(
            trust
                .stop_process(terminal.id())
                .await
                .unwrap()
                .exit
                .is_some()
        );
        drop(terminal);
        owner.shutdown().await.unwrap();
    })
    .await
    .expect("isolated native TUI output deadline");
}

async fn read_tui_output(trust: &TrustHandle, terminal: TrustedProcessId) -> Vec<u8> {
    loop {
        match trust.read_pty(terminal).await {
            Ok(bytes) => {
                assert!(!bytes.is_empty(), "the private TUI reached EOF");
                assert!(bytes.len() <= crate::MAX_PTY_IO_BYTES);
                return bytes;
            }
            Err(TrustedProcessError::Io(error))
                if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(TrustedProcessError::Trust(TrustError::Capacity)) => {}
            Err(error) => panic!("the private TUI read failed: {error}"),
        }
        sleep(Duration::from_millis(5)).await;
    }
}

const NATIVE_TUI_SIZE: cate_foundation::NativePtySize = cate_foundation::NativePtySize {
    rows: 24,
    cols: 80,
    pixel_width: 0,
    pixel_height: 0,
};

async fn start_unrelated_terminal(trust: &TrustHandle) -> TrustedProcess {
    let terminal = trust
        .start_pty(
            TrustedProcessSpec {
                program: "/bin/sleep".into(),
                args: vec!["8".into()],
                environment: BTreeMap::new(),
            },
            NATIVE_TUI_SIZE,
        )
        .await
        .unwrap();
    assert_unrelated_terminal_is_live(trust, &terminal).await;
    terminal
}

async fn assert_unrelated_terminal_is_live(trust: &TrustHandle, terminal: &TrustedProcess) {
    let status = trust.process_status(terminal.id()).await.unwrap();
    assert!(status.exit.is_none());
    assert!(
        is_live(terminal.pid()),
        "cleanup killed the unrelated terminal"
    );
}

async fn open_private_tui_owner(fixture: &TestRun) -> (TrustOwner, PathBuf) {
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let owner = Arc::new(config.acquire_local_endpoint().unwrap())
        .open_trust(crate::workspace::SettingsView::defaults())
        .await
        .unwrap();
    let trust = owner.handle();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    (owner, workspace)
}
