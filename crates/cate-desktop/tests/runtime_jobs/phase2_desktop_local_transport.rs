use super::{Jobs, fixture};
use cate_client::DocumentConnectionState;
use cate_desktop::{
    DocumentTransportError, LocalReconnectSession, LocalRuntimeJobs, RuntimeJob,
    open_local_workspace,
};
use cate_foundation::paths::WorkspacePaths;
use cate_model::EpochId;
use cate_protocol::ClientDeclaration;
use cate_test_support::TestRun;
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{sleep, timeout};

fn delayed_launcher(fixture: &TestRun, engine: Option<PathBuf>) -> PathBuf {
    let root = fixture.root().canonicalize().unwrap();
    let wrapper = root.join("delayed-launcher");
    let outcome = if let Some(engine) = engine {
        symlink(engine.canonicalize().unwrap(), root.join("fixture-engine")).unwrap();
        "exec /usr/bin/env -i \"$dir/fixture-engine\" \"$@\"\n"
    } else {
        "exit 17\n"
    };
    fs::write(&wrapper, format!("#!/bin/sh\nset -eu\ndir=${{0%/*}}\n: > \"$dir/launch.$$\"\nwhile [ ! -f \"$dir/release\" ]; do /bin/sleep 0.01; done\n{outcome}")).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    wrapper
}

fn launch_count(fixture: &TestRun) -> usize {
    fs::read_dir(fixture.root())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("launch.")
        })
        .count()
}

async fn hold_then_release(fixture: &TestRun, paths: &WorkspacePaths) -> usize {
    timeout(Duration::from_secs(3), async {
        while launch_count(fixture) == 0 {
            sleep(Duration::from_millis(5)).await;
        }
        // Leave the executable blocked while the already-started sibling dials
        // complete their private recovery and socket readiness checks.
        sleep(Duration::from_millis(350)).await;
    })
    .await
    .unwrap();
    assert!(!paths.socket().exists());
    let started = launch_count(fixture);
    fs::write(fixture.root().join("release"), b"release\n").unwrap();
    started
}

async fn dial(
    fixture: &TestRun,
    paths: &WorkspacePaths,
    wrapper: &Path,
    job: &mut RuntimeJob,
    client: u8,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    open_local_workspace(
        paths,
        wrapper,
        fixture.root().join(format!("recovery-{client}")),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![client],
            name: format!("private client {client}"),
            features: vec![],
        },
        job,
        Duration::from_secs(2),
    )
    .await
}

async fn live_epoch(client: &mut LocalReconnectSession) -> EpochId {
    timeout(Duration::from_secs(5), async {
        loop {
            let core = client.session().core();
            if core.state() == DocumentConnectionState::Live {
                return core.projection().unwrap().confirmed().epoch.clone();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap()
}

async fn successful_overlap() -> (usize, usize) {
    let (fixture, paths) = fixture();
    let wrapper = delayed_launcher(&fixture, Some(super::executable()));
    let jobs = Jobs(LocalRuntimeJobs::new());
    let mut first_job = jobs.0.reserve(&paths).unwrap();
    let mut second_job = jobs.0.reserve(&paths).unwrap();
    let (first, second, before_release) = tokio::join!(
        dial(&fixture, &paths, &wrapper, &mut first_job, 1),
        dial(&fixture, &paths, &wrapper, &mut second_job, 2),
        hold_then_release(&fixture, &paths)
    );
    let (mut first, mut second) = (first.unwrap(), second.unwrap());
    let (left, right) = tokio::join!(live_epoch(&mut first), live_epoch(&mut second));
    assert_eq!(left, right);
    assert!(paths.socket().exists());

    let before_reuse = launch_count(&fixture);
    let mut third_job = jobs.0.reserve(&paths).unwrap();
    let mut later = dial(&fixture, &paths, &wrapper, &mut third_job, 3)
        .await
        .unwrap();
    assert_eq!(live_epoch(&mut later).await, left);
    assert_eq!(third_job.pid().unwrap(), None);
    let total = launch_count(&fixture);
    assert_eq!(total, before_reuse);
    eprintln!(
        "overlapping dials shared one runtime epoch, candidates before release={before_release}, total={total}"
    );
    (before_release, total)
}

#[tokio::test]
async fn concurrent_desktop_dials_share_the_authoritative_runtime_and_later_dials_do_not_spawn() {
    timeout(Duration::from_secs(18), successful_overlap())
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "gap: desktop-local-dials-spawn-concurrent-start-candidates"]
async fn a_second_desktop_dial_waits_for_the_existing_local_start_without_spawning() {
    let (before_release, total) = timeout(Duration::from_secs(18), successful_overlap())
        .await
        .unwrap();
    assert_eq!(
        (before_release, total),
        (1, 1),
        "the overlapping dial should wait for the first candidate and reuse it"
    );
}

#[tokio::test]
#[ignore = "gap: desktop-local-dial-failure-does-not-share-one-start-attempt"]
async fn all_waiting_desktop_dials_fail_from_the_same_single_local_start() {
    timeout(Duration::from_secs(18), async {
        let (fixture, paths) = fixture();
        let wrapper = delayed_launcher(&fixture, None);
        let jobs = Jobs(LocalRuntimeJobs::new());
        let mut a = jobs.0.reserve(&paths).unwrap();
        let mut b = jobs.0.reserve(&paths).unwrap();
        let mut c = jobs.0.reserve(&paths).unwrap();
        let (first, second, third, before_release) = tokio::join!(
            dial(&fixture, &paths, &wrapper, &mut a, 1),
            dial(&fixture, &paths, &wrapper, &mut b, 2),
            dial(&fixture, &paths, &wrapper, &mut c, 3),
            hold_then_release(&fixture, &paths)
        );
        for result in [first, second, third] {
            let Err(DocumentTransportError::Io(error)) = result else { panic!("a dial did not return the expected I/O failure: {:?}", result.err()); };
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert_eq!(error.to_string(), "engine exited and no runtime became available");
        }
        assert!(!paths.socket().exists());
        let total = launch_count(&fixture);
        eprintln!("three desktop dials reported engine exit, candidates before release={before_release}, total={total}");
        assert_eq!((before_release, total), (1, 1), "waiting dials should report one shared startup failure and never start another candidate");
    }).await.unwrap();
}
