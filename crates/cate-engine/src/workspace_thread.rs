//! One workspace's own thread and runtime. Whatever the workspace spawns runs
//! there, so a blocking call or a panic stays in it, and ending the thread ends
//! all of it.
use std::{future::Future, io, panic::AssertUnwindSafe};
use tokio::sync::oneshot;

/// The stack a main thread has, which the engine's futures were built on.
const STACK: usize = 8 * 1024 * 1024;

/// Run `workspace` as the whole life of one workspace. The receiver resolves
/// once everything it spawned has ended and its blocking work is done; an
/// error means it panicked.
pub(crate) fn run_on_own_thread<T, F, Fut>(
    workspace: F,
) -> io::Result<oneshot::Receiver<io::Result<T>>>
where
    T: Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = T>,
{
    let (ended, outcome) = oneshot::channel();
    std::thread::Builder::new()
        .name("cate-workspace".into())
        .stack_size(STACK)
        .spawn(move || {
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let result = runtime.block_on(workspace());
                // Dropping the runtime ends every task and waits for the
                // blocking work, so nothing of the workspace writes later.
                drop(runtime);
                Ok(result)
            }))
            .unwrap_or_else(|_| Err(io::Error::other("the workspace panicked")));
            let _ = ended.send(result);
        })?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineConfig, LocalRuntime, TrustedProcessSpec};
    use cate_protocol::trust_rpc::TrustChange;
    use cate_test_support::TestRun;
    use std::{
        collections::BTreeMap,
        path::Path,
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };

    /// A workspace on its own thread with one running program.
    struct Open {
        document: crate::DocumentHandle,
        pid: u32,
        ended: oneshot::Receiver<io::Result<()>>,
    }

    /// Open `name`, then run `then` inside the workspace.
    fn open<Then, Fut>(fixture: &TestRun, name: &str, then: Then) -> Open
    where
        Then: FnOnce(LocalRuntime) -> Fut + Send + 'static,
        Fut: Future<Output = ()>,
    {
        let root = fixture.root().join(name);
        std::fs::create_dir(&root).unwrap();
        let data = fixture.root().join("data");
        let (opened, open) = mpsc::channel();
        let ended = run_on_own_thread(move || async move {
            let config = EngineConfig::new(&root, &data).unwrap();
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
            opened
                .send((runtime.document_handle().clone(), process.pid()))
                .unwrap();
            then(runtime).await;
            // Dropping it earlier asks for its end.
            drop(process);
        })
        .unwrap();
        let (document, pid) = open.recv_timeout(Duration::from_secs(30)).unwrap();
        Open {
            document,
            pid,
            ended,
        }
    }

    fn alive(pid: u32) -> bool {
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    }

    async fn ends(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(pid) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive(pid), "a workspace that ended keeps no process");
    }

    struct Dropped(Arc<AtomicBool>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn closing_a_workspace_ends_all_it_spawned_and_waits_for_its_blocking_work() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let task_ended = Arc::new(AtomicBool::new(false));
        let written = Arc::new(AtomicBool::new(false));
        let (stop, stopped) = oneshot::channel::<()>();
        let (task, write) = (task_ended.clone(), written.clone());
        let workspace = open(&fixture, "one", move |runtime| async move {
            let held = Dropped(task);
            tokio::spawn(async move {
                let _held = held;
                std::future::pending::<()>().await;
            });
            // Blocking work under way as the workspace closes.
            let (started, running) = oneshot::channel();
            tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                write.store(true, Ordering::SeqCst);
            });
            running.await.unwrap();
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        stop.send(()).unwrap();
        workspace.ended.await.unwrap().unwrap();
        assert!(task_ended.load(Ordering::SeqCst), "a task outlived it");
        assert!(written.load(Ordering::SeqCst), "work outlived it");
        ends(workspace.pid).await;
    }

    #[tokio::test]
    async fn a_workspace_that_panics_closes_alone() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (fail, failed) = oneshot::channel::<()>();
        let panicking = open(&fixture, "one", |runtime| async move {
            runtime
                .serve(async {
                    failed.await.unwrap();
                    panic!("a workspace that goes wrong");
                })
                .await
                .unwrap();
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let other = open(&fixture, "two", |runtime| async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        fail.send(()).unwrap();
        assert!(panicking.ended.await.unwrap().is_err());
        ends(panicking.pid).await;
        assert!(alive(other.pid), "the other workspace goes on");
        other.document.snapshot().await.unwrap();
        stop.send(()).unwrap();
        other.ended.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_workspace_that_blocks_stalls_no_other() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (release, blocked) = mpsc::channel::<()>();
        let (entered, blocking) = oneshot::channel::<()>();
        let stuck = open(&fixture, "one", |runtime| async move {
            entered.send(()).unwrap();
            blocked.recv().unwrap();
            runtime.serve(std::future::ready(())).await.unwrap();
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let other = open(&fixture, "two", |runtime| async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        blocking.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), other.document.snapshot())
            .await
            .expect("the other workspace answers")
            .unwrap();
        release.send(()).unwrap();
        stop.send(()).unwrap();
        stuck.ended.await.unwrap().unwrap();
        other.ended.await.unwrap().unwrap();
    }
}
