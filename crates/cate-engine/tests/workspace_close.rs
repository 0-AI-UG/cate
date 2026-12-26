//! A workspace closes while its process lives on (Electron `workspaces.ts`).
#![cfg(unix)]

use cate_engine::{EngineConfig, LocalRuntime, TrustedProcess, TrustedProcessSpec};
use cate_protocol::trust_rpc::TrustChange;
use cate_test_support::TestRun;
use std::{collections::BTreeMap, path::Path, process::Command, time::Duration};
use tokio::{
    sync::oneshot,
    time::{Instant, sleep, timeout},
};

async fn open(fixture: &TestRun, name: &str) -> (EngineConfig, LocalRuntime, TrustedProcess) {
    let root = fixture.root().join(name);
    std::fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("data")).unwrap();
    let runtime = config.start_local_terminals().await.unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let process = trust
        .start_process(TrustedProcessSpec {
            program: "/bin/sleep".into(),
            args: vec!["600".into()],
            environment: BTreeMap::new(),
        })
        .await
        .unwrap();
    (config, runtime, process)
}

fn alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .output()
        .unwrap()
        .status
        .success()
}

#[tokio::test]
async fn closing_one_workspace_ends_its_processes_and_leaves_the_others_running() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (closed_config, closed, first) = open(&fixture, "one").await;
    let (_, other, second) = open(&fixture, "two").await;
    let first_pid = first.pid();
    let second_pid = second.pid();
    assert!(alive(first_pid) && alive(second_pid));

    let (stop, stopped) = oneshot::channel::<()>();
    let closing = tokio::spawn(closed.serve(async {
        let _ = stopped.await;
    }));
    let (stop_other, other_stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(other.serve(async {
        let _ = other_stopped.await;
    }));
    stop.send(()).unwrap();
    timeout(Duration::from_secs(10), closing)
        .await
        .expect("the workspace must close")
        .unwrap()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(first_pid) && Instant::now() < deadline {
        sleep(Duration::from_millis(20)).await;
    }
    assert!(!alive(first_pid), "a closed workspace keeps no process");
    assert!(alive(second_pid), "the other workspace goes on");
    assert!(!serving.is_finished());
    // Its folder is free again in this same process.
    drop(first);
    drop(closed_config.start_local_terminals().await.unwrap());

    stop_other.send(()).unwrap();
    serving.await.unwrap().unwrap();
}
