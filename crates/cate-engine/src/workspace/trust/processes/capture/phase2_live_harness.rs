use super::{CaptureFailure, CaptureOptions, MAX_CAPTURE_BYTES};
use crate::{EngineConfig, TrustError, TrustedProcessSpec};
use cate_protocol::trust_rpc::TrustChange;
use cate_test_support::TestRun;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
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
