#![cfg(unix)]

use cate_foundation::{
    EngineInstallError, EngineReleaseManifest, SigningKey, VerifiedEngineRelease,
    engine_release_signing_message, prepare_private_directory, prune_engine_installations,
    sha256_hex,
};
use cate_test_support::TestRun;
use std::{
    fs,
    io::{self, Write},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TARGET: &str = "native-prune-fixture";
const BINARY: &[u8] = b"private signed runtime bytes";
const STAGING_BUILD: &str = "unpublished";
const CHILD_ENV: &str = "CATE_TEST_INTERRUPTED_INSTALL_ROOT";

fn release(build: &str, signer: &SigningKey) -> VerifiedEngineRelease {
    let manifest = serde_json::to_vec(&EngineReleaseManifest {
        format: 1,
        build: build.into(),
        version: "2.1.0".into(),
        compatibility: 1,
        target: TARGET.into(),
        binary_size: BINARY.len() as u64,
        binary_sha256: sha256_hex(BINARY),
    })
    .unwrap();
    let signature = signer
        .sign(&engine_release_signing_message(&manifest).unwrap())
        .unwrap();
    VerifiedEngineRelease::verify(&manifest, &signature, signer.public_key(), build, TARGET)
        .unwrap()
}

struct FixtureChild(Child);

impl Drop for FixtureChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
#[ignore = "child fixture invoked by the interrupted native install regression"]
fn pause_native_install_after_its_partial_input() {
    let fixture = fs::canonicalize(std::env::var_os(CHILD_ENV).unwrap()).unwrap();
    assert_eq!(
        fixture.parent(),
        Some(fs::canonicalize("/tmp").unwrap().as_path())
    );
    assert!(
        fixture
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("cate-")
    );

    let manifest = fs::read(fixture.join("fixture-manifest.json")).unwrap();
    let signature = fs::read(fixture.join("fixture-manifest.sig")).unwrap();
    let key = fs::read(fixture.join("fixture-key.pub")).unwrap();
    let release =
        VerifiedEngineRelease::verify(&manifest, &signature, &key, STAGING_BUILD, TARGET).unwrap();
    // The parent keeps stdin open after a short authenticated transfer and
    // verifies the real staging directory before terminating this child.
    release
        .install(&fixture.join("engines"), io::stdin().lock())
        .unwrap();
}

#[test]
fn pruning_keeps_pinned_current_and_starting_builds_until_their_lease_releases() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let (signer, _) = SigningKey::generate().unwrap();
    for build in ["selected", "pinned", "unused"] {
        release(build, &signer).install(root, BINARY).unwrap();
    }
    let starting = release("starting", &signer).install(root, BINARY).unwrap();
    let lease = starting.acquire_use().unwrap();

    let prune = || {
        prune_engine_installations(
            root,
            signer.public_key(),
            TARGET,
            "selected",
            &["pinned".into()],
        )
        .unwrap()
    };
    let first = prune();
    assert_eq!(first.removed, ["unused"]);
    assert_eq!(first.in_use, ["starting"]);
    assert!(first.unverified.is_empty());
    assert!(first.failed.is_empty());
    assert!(!root.join("unused").exists());
    assert_eq!(fs::read(lease.executable()).unwrap(), BINARY);

    drop(lease);
    assert_eq!(prune().removed, ["starting"]);
    assert!(!root.join("starting").exists());
    for build in ["pinned", "selected"] {
        assert_eq!(
            fs::read(root.join(build).join("cate-engine")).unwrap(),
            BINARY
        );
    }
}

#[test]
#[ignore = "gap: engine-prune-leaves-real-abandoned-install-stage"]
fn pruning_reclaims_only_abandoned_owned_install_staging() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("engines");
    prepare_private_directory(&root).unwrap();
    let (signer, _) = SigningKey::generate().unwrap();
    for build in ["selected", "pinned", "unused"] {
        release(build, &signer).install(&root, BINARY).unwrap();
    }
    let live = release("leased", &signer).install(&root, BINARY).unwrap();
    let _lease = live.acquire_use().unwrap();
    let legacy = root.join("2.0.4");
    prepare_private_directory(&legacy).unwrap();
    fs::write(legacy.join("unverified"), b"keep this evidence").unwrap();

    let unpublished = release(STAGING_BUILD, &signer);
    let (manifest, signature) = unpublished.signed_bytes();
    fs::write(fixture.root().join("fixture-manifest.json"), manifest).unwrap();
    fs::write(fixture.root().join("fixture-manifest.sig"), signature).unwrap();
    fs::write(fixture.root().join("fixture-key.pub"), signer.public_key()).unwrap();
    let mut child = FixtureChild(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "pause_native_install_after_its_partial_input",
                "--exact",
                "--ignored",
            ])
            .env_clear()
            .env(CHILD_ENV, fixture.root())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let partial = &BINARY[..7];
    child.0.stdin.as_mut().unwrap().write_all(partial).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let stage = loop {
        if let Some(path) = fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".engine-stage-")
            })
            .map(|entry| entry.path())
            .find(|path| fs::read(path.join("cate-engine")).is_ok_and(|bytes| bytes == partial))
        {
            break path;
        }
        assert!(Instant::now() < deadline && child.0.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(10));
    };
    let prune = || {
        prune_engine_installations(
            &root,
            signer.public_key(),
            TARGET,
            "selected",
            &["pinned".into()],
        )
    };
    assert!(
        matches!(prune(), Err(EngineInstallError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock)
    );
    assert_eq!(fs::read(stage.join("cate-engine")).unwrap(), partial);

    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    assert_eq!(fs::read(stage.join("cate-engine")).unwrap(), partial);
    let report = prune().unwrap();
    assert_eq!(report.removed, ["unused"]);
    assert_eq!(report.in_use, ["leased"]);
    assert_eq!(report.unverified, ["2.0.4"]);
    assert!(report.failed.is_empty());
    assert!(!root.join(STAGING_BUILD).exists());
    for build in ["selected", "pinned", "leased"] {
        assert_eq!(
            fs::read(root.join(build).join("cate-engine")).unwrap(),
            BINARY
        );
    }
    assert_eq!(
        fs::read(legacy.join("unverified")).unwrap(),
        b"keep this evidence"
    );
    assert!(
        !stage.exists(),
        "native prune retired the unused signed build but retained the abandoned install stage"
    );
}
