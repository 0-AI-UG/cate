use super::*;
use cate_protocol::{file_rpc::FilePath, repository_rpc::ChangeArea, trust_rpc::TrustChange};
use cate_test_support::TestRun;
use notify::{RecommendedWatcher, Watcher, WatcherKind};
use std::{fs, path::PathBuf, sync::mpsc};
use tokio::{sync::oneshot, time::timeout};

struct Checkout {
    runtime: crate::LocalRuntime,
    _fixture: TestRun,
    directory: PathBuf,
}

impl Checkout {
    async fn start() -> Self {
        let (fixture, root) = crate::repository::tests::fixture();
        let git = crate::repository::tests::git;
        git(&root, &["init", "-b", "main"]);
        let directory = if RecommendedWatcher::kind() == WatcherKind::Fsevent {
            root.join("src")
        } else {
            root.clone()
        };
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("tracked.txt"), "initial content\n").unwrap();
        fs::write(root.join(".gitignore"), "ignored-*\n").unwrap();
        git(&root, &["add", "--", "."]);
        git(&root, &["commit", "-m", "initial"]);
        let runtime = crate::EngineConfig::new(&root, &fixture.root().join("d"))
            .unwrap()
            .start_local_terminals()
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
        Self {
            runtime,
            _fixture: fixture,
            directory,
        }
    }

    fn monitor(&self) -> RepositoryMonitor {
        RepositoryMonitor::new(self.runtime.endpoint().epoch().clone())
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.directory.join(name), content).unwrap();
    }

    async fn stop(self) {
        self.runtime.serve(async {}).await.unwrap();
    }
}

async fn checked(monitor: &RepositoryMonitor) -> Checked {
    let cache = monitor.cache.lock().await;
    assert!(cache.native.is_some(), "native checkout watcher is active");
    cache.checked.clone().expect("checked repository snapshot")
}

async fn snapshot(monitor: &RepositoryMonitor, trust: &TrustHandle) -> RepositoryWatchResult {
    monitor
        .watch(trust, RepositoryWatch { after: None })
        .await
        .unwrap()
}

async fn refresh_after_native_hint(
    monitor: &RepositoryMonitor,
    trust: &TrustHandle,
    hint: &mut watch::Receiver<u64>,
) -> Checked {
    timeout(Duration::from_secs(5), hint.changed())
        .await
        .expect("real filesystem change must reach the native watcher")
        .unwrap();
    let before = checked(monitor).await;
    sleep_until(before.event_refresh_at).await;
    snapshot(monitor, trust).await;
    checked(monitor).await
}

#[tokio::test]
#[ignore = "gap: repository-status-adaptive-backoff"]
async fn idle_repository_watch_keeps_one_shared_snapshot_and_backs_off() {
    let checkout = Checkout::start().await;
    let trust = checkout.runtime.trust();
    let monitor = checkout.monitor();
    let (a, b) = tokio::join!(snapshot(&monitor, &trust), snapshot(&monitor, &trust));
    assert_eq!(a, b);
    let initial = checked(&monitor).await;
    let first = initial.observed.unwrap();
    assert!(first.status.changes.is_empty());
    let request = RepositoryWatch {
        after: Some(first.revision.clone()),
    };
    assert_eq!(
        monitor.watch(&trust, request).await.unwrap(),
        RepositoryWatchResult::Unchanged {
            revision: first.revision.clone(),
        }
    );
    let quiet = checked(&monitor).await;
    assert!(Arc::ptr_eq(&first, &quiet.observed.unwrap()));
    assert!(quiet.refresh_at > initial.refresh_at);

    let first_window = initial.refresh_at - initial.event_refresh_at;
    let quiet_window = quiet.refresh_at - quiet.event_refresh_at;
    checkout.stop().await;
    assert!(
        quiet_window > first_window,
        "an unchanged checkout should lengthen the idle sampling interval: initial {first_window:?}, later {quiet_window:?}"
    );
}

#[tokio::test]
async fn a_watched_checkout_is_read_again_after_a_change_and_else_rarely() {
    let checkout = Checkout::start().await;
    let trust = checkout.runtime.trust();
    let monitor = checkout.monitor();
    let RepositoryWatchResult::Changed { revision, .. } = snapshot(&monitor, &trust).await else {
        panic!("initial status must be published");
    };
    let first = checked(&monitor).await;
    if events::reports_every_change() {
        assert!(first.refresh_at - first.event_refresh_at > Duration::from_secs(4));
    }
    checkout.write("tracked.txt", "edited\n");
    // Sooner than the slow look would find it.
    let request = RepositoryWatch {
        after: Some(revision),
    };
    timeout(Duration::from_secs(3), async {
        while !matches!(
            monitor.watch(&trust, request.clone()).await.unwrap(),
            RepositoryWatchResult::Changed { .. }
        ) {}
    })
    .await
    .expect("the change has the checkout read again");
    checkout.stop().await;
}

#[tokio::test]
async fn stopped_status_probe_discards_a_real_observation_that_finishes_late() {
    let checkout = Checkout::start().await;
    let trust = checkout.runtime.trust();
    let monitor = checkout.monitor();
    let initial = snapshot(&monitor, &trust).await;
    let initial_checked = checked(&monitor).await;
    checkout.write("tracked.txt", "a newer revision\n");

    let interruption = status::Interruption::default();
    let cancelled = interruption.flag();
    let cursor = trust.current().cursor;
    let (observed, entered) = oneshot::channel();
    let (finish, release) = mpsc::channel();
    let worker = tokio::spawn(async move {
        trust
            .read_repository(move |root| {
                Sample::collect(None, cursor, 0, &cancelled, || {
                    let result = status::observe(root, None, &cancelled)?;
                    assert_eq!(result.status.changes.len(), 1);
                    assert_eq!(result.status.changes[0].area, ChangeArea::Working);
                    observed.send(()).unwrap();
                    release
                        .recv_timeout(Duration::from_secs(5))
                        .expect("test must release the completed private read");
                    Ok(result)
                })
            })
            .await
    });
    timeout(Duration::from_secs(5), entered)
        .await
        .expect("native status observation must finish before cancellation")
        .unwrap();
    drop(interruption);
    finish.send(()).unwrap();
    let Err(failure) = worker.await.unwrap() else {
        panic!("cancelled native sample must never reach publication");
    };
    assert_eq!(failure.code, RpcErrorCode::Cancelled);
    assert!(Arc::ptr_eq(
        initial_checked.observed.as_ref().unwrap(),
        checked(&monitor).await.observed.as_ref().unwrap(),
    ));

    let RepositoryWatchResult::Changed { revision, .. } = initial else {
        panic!("initial status must be published");
    };
    let latest = timeout(Duration::from_secs(5), async {
        let request = RepositoryWatch {
            after: Some(revision),
        };
        loop {
            let result = monitor
                .watch(&checkout.runtime.trust(), request.clone())
                .await
                .unwrap();
            if let RepositoryWatchResult::Changed { status, .. } = result {
                return status;
            }
        }
    })
    .await
    .expect("a new watch observes the edit normally");
    assert_eq!(latest.changes.len(), 1);
    checkout.stop().await;
}

#[tokio::test]
async fn native_checkout_burst_and_invalidation_refresh_one_shared_late_snapshot() {
    let checkout = Checkout::start().await;
    let trust = checkout.runtime.trust();
    let monitor = RepositoryMonitor {
        refresh_interval: Duration::from_secs(30),
        ..checkout.monitor()
    };
    let initial = snapshot(&monitor, &trust).await;
    let initial_checked = checked(&monitor).await;
    let mut hints = monitor.invalidation.subscribe();
    checkout.write("tracked.txt", "changed\n");
    checkout.write("tracked.txt", "changed again\n");
    let changed = refresh_after_native_hint(&monitor, &trust, &mut hints).await;
    let changed_status = snapshot(&monitor, &trust).await;
    assert_ne!(changed_status, initial);
    let observed = changed.observed.unwrap();
    assert_eq!(observed.status.changes.len(), 1);
    assert_eq!(observed.status.changes[0].area, ChangeArea::Working);
    assert!(
        changed.refresh_at > initial_checked.refresh_at,
        "native event should refresh even with the long periodic fallback"
    );

    monitor
        .invalidation
        .send_modify(|stamp| *stamp = stamp.wrapping_add(1));
    let kicked = refresh_after_native_hint(&monitor, &trust, &mut hints).await;
    assert!(kicked.refresh_at > changed.refresh_at);
    let late = snapshot(&monitor, &trust).await;
    let after_late = checked(&monitor).await;
    assert_eq!(late, changed_status);
    assert_eq!(after_late.refresh_at, kicked.refresh_at);
    assert!(Arc::ptr_eq(&observed, &after_late.observed.unwrap()));
    checkout.stop().await;
}

#[tokio::test]
#[ignore = "gap: repository-status-ignored-event-rescan"]
async fn native_checkout_skips_a_status_read_for_an_ignored_only_batch() {
    let checkout = Checkout::start().await;
    let trust = checkout.runtime.trust();
    let monitor = RepositoryMonitor {
        refresh_interval: Duration::from_secs(30),
        ..checkout.monitor()
    };
    snapshot(&monitor, &trust).await;
    let initial = checked(&monitor).await;
    let mut hints = monitor.invalidation.subscribe();

    checkout.write("ignored-first.js", "build output one");
    checkout.write("ignored-second.js", "build output two");
    let ignored = refresh_after_native_hint(&monitor, &trust, &mut hints).await;
    assert!(Arc::ptr_eq(
        initial.observed.as_ref().unwrap(),
        ignored.observed.as_ref().unwrap(),
    ));

    checkout.write("ignored-third.js", "build output three");
    checkout.write("tracked.txt", "edited source\n");
    let mixed = refresh_after_native_hint(&monitor, &trust, &mut hints).await;
    let status = &mixed.observed.as_ref().unwrap().status;
    assert_eq!(status.changes.len(), 1);
    let FilePath::Utf8(path) = &status.changes[0].path else {
        panic!("fixture's changed path is UTF-8");
    };
    assert!(path.ends_with("tracked.txt"));

    checkout.stop().await;
    assert_eq!(
        ignored.refresh_at, initial.refresh_at,
        "ignored-only filesystem events should leave the last repository scan deadline intact"
    );
}
