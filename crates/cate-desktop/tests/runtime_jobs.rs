#![cfg(unix)]
// Native process ownership tests. The stalled executable is only a cancellation
// fixture; actual engine readiness/lifetime is covered by local_workspace.
use cate_desktop::{
    DocumentTransportError, LocalRuntimeJobs, MAX_LOCAL_RUNTIME_JOBS, RuntimeJobEvent,
    open_local_workspace,
};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_protocol::ClientDeclaration;
use cate_test_support::TestRun;
use cate_transport::LocalLaunchSlot;
use std::{
    future::Future,
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};
struct Children(Vec<std::process::Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
struct Jobs(LocalRuntimeJobs);
impl Drop for Jobs {
    fn drop(&mut self) {
        let _ = self.0.reap();
        if let Ok(children) = self.0.handoff() {
            for mut child in children {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(12), test)
                .await
                .expect("runtime job fixture deadline");
        });
}
fn fixture() -> (TestRun, WorkspacePaths) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    std::fs::create_dir(&project).unwrap();
    let paths = WorkspacePaths::new(
        &project,
        &DataPaths::new(&fixture.root().join("d")).unwrap(),
    )
    .unwrap();
    (fixture, paths)
}
fn executable() -> PathBuf {
    PathBuf::from(std::env::var_os("CATE_TEST_ENGINE").expect("use cargo xtask test"))
}
fn declaration() -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: vec![1],
        name: "job fixture".into(),
        features: vec![],
    }
}
#[test]
fn exited_candidates_are_reaped_once_and_cannot_be_respawned_in_the_same_startup_slot() {
    run(async {
        let (_fixture, paths) = fixture();
        let jobs = Jobs(LocalRuntimeJobs::new());
        let mut slot = jobs.0.reserve(&paths).unwrap();
        let id = slot.id();
        let mut command = Command::new(executable());
        command
            .arg("--invalid-runtime-job-fixture")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        slot.spawn_candidate(&mut command).unwrap();
        let pid = slot.pid().unwrap().unwrap();
        loop {
            let events = jobs.0.step().await.unwrap();
            if events.is_empty() {
                continue;
            }
            assert_eq!(events.len(), 1);
            let RuntimeJobEvent::Exited {
                job,
                pid: actual,
                status,
                endpoint,
            } = &events[0]
            else {
                panic!("native wait failed");
            };
            assert_eq!(*job, id);
            assert_eq!(*actual, pid);
            assert_eq!(endpoint, &paths.socket());
            assert!(!status.success());
            break;
        }
        assert!(slot.has_candidate().unwrap());
        assert!(slot.try_wait().unwrap().is_some());
        assert!(
            matches!(slot.spawn_candidate(&mut command), Err(error) if error.kind()==io::ErrorKind::AlreadyExists)
        );
        assert!(jobs.0.reap().unwrap().is_empty());
        let native_pid = rustix::process::Pid::from_raw(pid.try_into().unwrap()).unwrap();
        assert!(
            matches!(rustix::process::waitpid(Some(native_pid), rustix::process::WaitOptions::NOHANG), Err(error) if error==rustix::io::Errno::CHILD),
            "the OS child must actually have been reaped"
        );
        assert_eq!(
            jobs.0.tracked_jobs().unwrap(),
            1,
            "active startup still owns its cached candidate"
        );
        drop(slot);
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 0);
    });
}
#[test]
fn cancelled_startup_and_repeatedly_cancelled_reaper_waits_retain_the_actual_child() {
    run(async {
        let (fixture, paths) = fixture();
        let stalled = fixture.root().join("stalled-engine");
        std::fs::write(&stalled, b"#!/bin/sh\nexec /bin/sleep 3\n").unwrap();
        std::fs::set_permissions(&stalled, std::fs::Permissions::from_mode(0o700)).unwrap();
        let jobs = Jobs(LocalRuntimeJobs::new());
        let mut slot = jobs.0.reserve(&paths).unwrap();
        let id = slot.id();
        let mut boot = Box::pin(open_local_workspace(
            &paths,
            &stalled,
            fixture.root().join("recovery"),
            declaration(),
            &mut slot,
            Duration::from_secs(1),
        ));
        loop {
            tokio::select! {
                result = &mut boot => panic!("stalled fixture became ready: {:?}", result.err()),
                () = sleep(Duration::from_millis(5)) => if jobs.0.candidate_pid(id).unwrap().is_some() { break; },
            }
        }
        drop(boot);
        let pid = slot.pid().unwrap().unwrap();
        assert!(slot.try_wait().unwrap().is_none());
        drop(slot);
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 1);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            assert!(
                Instant::now() < deadline,
                "cancelled waits starved child reaping"
            );
            if let Ok(events) = timeout(Duration::from_millis(10), jobs.0.step()).await
                && let Some(event) = events.unwrap().into_iter().next()
            {
                let RuntimeJobEvent::Exited {
                    job,
                    pid: actual,
                    status,
                    ..
                } = event
                else {
                    panic!("native wait failed");
                };
                assert_eq!(job, id);
                assert_eq!(actual, pid);
                assert!(status.success());
                assert_eq!(jobs.0.tracked_jobs().unwrap(), 0);
                return;
            }
        }
    });
}
#[test]
fn capacity_endpoint_scope_and_shutdown_admission_fail_before_work_starts() {
    run(async {
        let (fixture, paths) = fixture();
        let mut jobs = Jobs(LocalRuntimeJobs::new());
        let slots: Vec<_> = (0..MAX_LOCAL_RUNTIME_JOBS)
            .map(|_| jobs.0.reserve(&paths).unwrap())
            .collect();
        assert_eq!(jobs.0.tracked_jobs().unwrap(), MAX_LOCAL_RUNTIME_JOBS);
        assert!(
            matches!(jobs.0.reserve(&paths), Err(error) if error.kind()==io::ErrorKind::WouldBlock)
        );
        drop(slots);
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 0);
        let other_project = fixture.root().join("other");
        std::fs::create_dir(&other_project).unwrap();
        let other =
            WorkspacePaths::new(&other_project, &DataPaths::new(paths.data_root()).unwrap())
                .unwrap();
        let mut slot = jobs.0.reserve(&paths).unwrap();
        let recovery = fixture.root().join("recovery");
        assert!(
            matches!(open_local_workspace(&other, &executable(), recovery.clone(), declaration(), &mut slot, Duration::from_secs(1)).await, Err(DocumentTransportError::Io(error)) if error.kind()==io::ErrorKind::InvalidInput)
        );
        assert!(!recovery.exists());
        assert_eq!(slot.pid().unwrap(), None);
        assert!(matches!(jobs.0.handoff(), Err(error) if error.kind()==io::ErrorKind::WouldBlock));
        assert!(
            matches!(slot.check_endpoint(&paths.socket()), Err(error) if error.kind()==io::ErrorKind::BrokenPipe)
        );
        assert!(
            matches!(jobs.0.reserve(&paths), Err(error) if error.kind()==io::ErrorKind::BrokenPipe)
        );
        drop(slot);
        assert!(jobs.0.handoff().unwrap().is_empty());
    });
}
#[test]
fn final_handoff_transfers_live_child_ownership_without_stopping_it() {
    run(async {
        let (_fixture, paths) = fixture();
        let mut jobs = Jobs(LocalRuntimeJobs::new());
        let mut slot = jobs.0.reserve(&paths).unwrap();
        let mut command = Command::new("/bin/sleep");
        command
            .arg("1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        slot.spawn_candidate(&mut command).unwrap();
        let pid = slot.pid().unwrap().unwrap();
        drop(slot);
        let mut children = Children(jobs.0.handoff().unwrap());
        assert_eq!(children.0.len(), 1);
        let child = &mut children.0[0];
        assert_eq!(child.id(), pid);
        assert!(child.try_wait().unwrap().is_none());
        assert_eq!(jobs.0.tracked_jobs().unwrap(), 0);
        // This explicit handoff consumer keeps responsibility for the exact
        // process until exit. A real application can instead exit/reparent it.
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    });
}

#[path = "runtime_jobs/phase2_desktop_local_transport.rs"]
mod phase2_desktop_local_transport;
