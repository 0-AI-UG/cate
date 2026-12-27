#![cfg(unix)]
// Subprocess lifecycle fixture, not an engine stand-in for boot readiness.
use cate_desktop::{InstalledEngineVerifier, LocalWorkspaceHost, MAX_ENGINE_VERIFICATIONS};
use cate_foundation::{
    EngineReleaseManifest, FileLockMode, InstalledEngine, PrivateFileLock, SigningKey,
    VerifiedEngineRelease, engine_release_signing_message, prepare_private_directory,
};
use cate_test_support::TestRun;
use std::{fs, path::Path, time::Duration};

#[test]
fn host_exit_waits_for_a_cancelled_startups_probe_before_returning_ownership() {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        tokio::time::timeout(Duration::from_secs(12), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let project = fixture.root().join("project"); fs::create_dir(&project).unwrap();
            let paths = cate_foundation::paths::WorkspacePaths::new(&project, &cate_foundation::paths::DataPaths::new(&fixture.root().join("data")).unwrap()).unwrap();
            let pid_file = fixture.root().join("probe.pid");
            let script = format!("#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 30\n", pid_file.to_str().unwrap().replace('\'', "'\\''"));
            let installed = install(&fixture.root().join("engine"), script.as_bytes());
            let mut host = LocalWorkspaceHost::new();
            let mut startup = host.reserve(&paths).unwrap();
            let mut opening = Box::pin(startup.open(&installed, fixture.root().join("recovery"), cate_protocol::ClientDeclaration { kind: Default::default(),
                public_key: vec![1], name: "cancelled startup".into(), features: vec![],
            }, Duration::from_secs(1)));
            loop {
                tokio::select! {
                    result = &mut opening => panic!("stalled probe returned early: {:?}", result.err()),
                    () = tokio::time::sleep(Duration::from_millis(10)) => if pid_file.exists() { break; },
                }
            }
            drop(opening); drop(startup);
            let use_lock = installed.installation_root().join(".use-verifier-fixture.lock");
            assert!(matches!(PrivateFileLock::try_existing(&use_lock, FileLockMode::Exclusive),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));
            assert_eq!(host.tracked_jobs().unwrap(), 0);
            assert!(tokio::time::timeout(Duration::from_millis(50), host.finish_exit()).await.is_err());
            assert!(matches!(host.try_finish_exit(), Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
            assert!(matches!(host.reserve(&paths), Err(error) if error.kind()==std::io::ErrorKind::BrokenPipe));
            assert!(host.finish_exit().await.unwrap().is_empty());
            assert!(PrivateFileLock::try_existing(&use_lock, FileLockMode::Exclusive).is_ok());
            assert!(!fixture.root().join("recovery").exists());
            let pid = fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
            let pid = rustix::process::Pid::from_raw(pid).unwrap();
            assert!(matches!(rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG), Err(error) if error==rustix::io::Errno::CHILD));
        }).await.expect("startup host must drain actual admitted work");
    });
}

fn install(root: &Path, script: &[u8]) -> InstalledEngine {
    prepare_private_directory(root).unwrap();
    let version = cate_protocol::VersionInfo::default();
    let build = version.build.unwrap();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: "verifier-fixture".into(),
        version: version.product,
        compatibility: version.compatibility,
        target: build.target,
        binary_size: script.len() as u64,
        binary_sha256: cate_foundation::sha256_hex(script),
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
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
    .install(root, script)
    .unwrap()
}
#[test]
fn cancelled_callers_keep_worker_budget_and_probe_ownership_until_actual_exit() {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        tokio::time::timeout(Duration::from_secs(12), async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let verifier = InstalledEngineVerifier::new();
            assert_eq!(verifier.available_slots(), MAX_ENGINE_VERIFICATIONS);
            let mut jobs = Vec::new(); let mut pids = Vec::new();
            for index in 0..MAX_ENGINE_VERIFICATIONS {
                let pid_file = fixture.root().join(format!("probe-{index}.pid"));
                let script = format!("#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 30\n", pid_file.to_str().unwrap().replace('\'', "'\\''"));
                let installed = install(&fixture.root().join(format!("install-{index}")), script.as_bytes());
                let verifier = verifier.clone();
                jobs.push(tokio::spawn(async move { verifier.verify(&installed).await }));
                pids.push(pid_file);
            }
            while pids.iter().any(|path| !path.exists()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(verifier.available_slots(), 0);
            for job in jobs { job.abort(); assert!(job.await.unwrap_err().is_cancelled()); }
            assert_eq!(verifier.available_slots(), 0, "abandoned waiters must not release native worker permits");
            let marker = fixture.root().join("must-not-execute");
            let script = format!("#!/bin/sh\nprintf started > '{}'\n", marker.to_str().unwrap().replace('\'', "'\\''"));
            let queued = install(&fixture.root().join("queued"), script.as_bytes());
            assert!(tokio::time::timeout(Duration::from_millis(100), verifier.verify(&queued)).await.is_err());
            assert!(!marker.exists());
            let mut waiting = Box::pin(verifier.verify(&queued));
            assert!(tokio::time::timeout(Duration::from_millis(50), &mut waiting).await.is_err());
            verifier.close().unwrap();
            let error = tokio::time::timeout(Duration::from_millis(200), waiting).await.unwrap().unwrap_err();
            assert!(matches!(error, cate_desktop::DocumentTransportError::Io(error) if error.kind()==std::io::ErrorKind::BrokenPipe));
            assert!(matches!(verifier.try_drain(), Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
            for _ in 0..3 {
                assert!(tokio::time::timeout(Duration::from_millis(10), verifier.drain()).await.is_err());
            }
            let other = verifier.clone();
            let (left, right) = tokio::join!(verifier.drain(), other.drain());
            left.unwrap(); right.unwrap();
            verifier.try_drain().unwrap();
            assert_eq!(verifier.available_slots(), MAX_ENGINE_VERIFICATIONS);
            assert!(matches!(verifier.verify(&queued).await, Err(cate_desktop::DocumentTransportError::Io(error)) if error.kind()==std::io::ErrorKind::BrokenPipe));
            assert!(!marker.exists(), "cancelled admission must never launch later");
            for path in pids {
                let pid = fs::read_to_string(path).unwrap().trim().parse().unwrap();
                let pid = rustix::process::Pid::from_raw(pid).unwrap();
                assert!(matches!(rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG), Err(error) if error==rustix::io::Errno::CHILD));
            }
        }).await.expect("bounded native verifier cleanup");
    });
}
