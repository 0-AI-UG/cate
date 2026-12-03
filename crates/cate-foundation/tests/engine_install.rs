#![cfg(unix)]

use cate_foundation::{
    EngineInstallError, EngineReleaseManifest, EngineRetirement, FileLockMode,
    MAX_ENGINE_BINARY_BYTES, MAX_ENGINE_MANIFEST_BYTES, PrivateFileLock, SigningKey,
    VerifiedEngineRelease, engine_release_signing_message, prepare_private_directory,
};
use cate_test_support::TestRun;
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
};

const BINARY: &[u8] = b"signed fixture binary bytes";
fn manifest() -> EngineReleaseManifest {
    EngineReleaseManifest {
        format: 1,
        build: "build-123".into(),
        version: "2.1.0".into(),
        compatibility: 8,
        target: "fixture-target".into(),
        binary_size: BINARY.len() as u64,
        binary_sha256: cate_foundation::sha256_hex(BINARY),
    }
}
fn signed(bytes: &[u8], key: &SigningKey) -> [u8; 64] {
    key.sign(&engine_release_signing_message(bytes).unwrap())
        .unwrap()
}
fn release() -> VerifiedEngineRelease {
    signed_release(&manifest())
}
fn signed_release(manifest: &EngineReleaseManifest) -> VerifiedEngineRelease {
    let (key, _) = SigningKey::generate().unwrap();
    let bytes = serde_json::to_vec(manifest).unwrap();
    VerifiedEngineRelease::verify(
        &bytes,
        &signed(&bytes, &key),
        key.public_key(),
        &manifest.build,
        &manifest.target,
    )
    .unwrap()
}
fn fixture() -> TestRun {
    TestRun::new_in(Path::new("/tmp")).unwrap()
}

#[test]
fn pinned_key_selection_domain_and_exact_manifest_bytes_are_enforced() {
    let (key, _) = SigningKey::generate().unwrap();
    let (other, _) = SigningKey::generate().unwrap();
    let bytes = serde_json::to_vec(&manifest()).unwrap();
    let signature = signed(&bytes, &key);
    let verify = |bytes: &[u8], signature: &[u8], public: &[u8], build, target| {
        VerifiedEngineRelease::verify(bytes, signature, public, build, target)
    };
    assert!(
        verify(
            &bytes,
            &signature,
            key.public_key(),
            "build-123",
            "fixture-target"
        )
        .is_ok()
    );
    assert!(matches!(
        verify(
            &bytes,
            &signature,
            other.public_key(),
            "build-123",
            "fixture-target"
        ),
        Err(EngineInstallError::Signature)
    ));
    assert!(matches!(
        verify(
            &bytes,
            &signature,
            key.public_key(),
            "older-build",
            "fixture-target"
        ),
        Err(EngineInstallError::Selection)
    ));
    assert!(matches!(
        verify(
            &bytes,
            &signature,
            key.public_key(),
            "build-123",
            "other-target"
        ),
        Err(EngineInstallError::Selection)
    ));
    assert!(matches!(
        verify(
            &bytes,
            &key.sign(&bytes).unwrap(),
            key.public_key(),
            "build-123",
            "fixture-target"
        ),
        Err(EngineInstallError::Signature)
    ));
    let mut changed = bytes.clone();
    changed.push(b' ');
    assert!(matches!(
        verify(
            &changed,
            &signature,
            key.public_key(),
            "build-123",
            "fixture-target"
        ),
        Err(EngineInstallError::Signature)
    ));
    assert!(matches!(
        verify(
            &bytes,
            &signature[..63],
            key.public_key(),
            "build-123",
            "fixture-target"
        ),
        Err(EngineInstallError::Signature)
    ));
}

#[test]
fn even_signed_unsupported_unsafe_or_oversized_metadata_is_rejected() {
    let (key, _) = SigningKey::generate().unwrap();
    for change in 0..10 {
        let mut value = serde_json::to_value(manifest()).unwrap();
        match change {
            0 => value["format"] = 2.into(),
            1 => value["build"] = "../escape".into(),
            2 => value["build"] = ".".into(),
            3 => value["binarySize"] = 0.into(),
            4 => value["binarySize"] = (MAX_ENGINE_BINARY_BYTES + 1).into(),
            5 => value["binarySha256"] = "F".repeat(64).into(),
            6 => value["target"] = "".into(),
            7 => value["version"] = "x".repeat(81).into(),
            8 => value["compatibility"] = 0.into(),
            _ => value["unexpectedKey"] = "not accepted".into(),
        }
        let bytes = serde_json::to_vec(&value).unwrap();
        assert!(matches!(
            VerifiedEngineRelease::verify(
                &bytes,
                &signed(&bytes, &key),
                key.public_key(),
                "build-123",
                "fixture-target"
            ),
            Err(EngineInstallError::InvalidManifest)
        ));
    }
    let mut duplicate = serde_json::to_vec(&manifest()).unwrap();
    duplicate.pop();
    duplicate.extend_from_slice(b",\"format\":1}");
    assert!(matches!(
        VerifiedEngineRelease::verify(
            &duplicate,
            &signed(&duplicate, &key),
            key.public_key(),
            "build-123",
            "fixture-target"
        ),
        Err(EngineInstallError::InvalidManifest)
    ));
    assert!(matches!(
        engine_release_signing_message(&[]),
        Err(EngineInstallError::InvalidManifest)
    ));
    assert!(matches!(
        engine_release_signing_message(&vec![b' '; MAX_ENGINE_MANIFEST_BYTES + 1]),
        Err(EngineInstallError::InvalidManifest)
    ));
}

struct Observed<'a> {
    bytes: &'a [u8],
    final_path: &'a Path,
}
impl Read for Observed<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        assert!(
            !self.final_path.exists(),
            "partial builds must stay unpublished"
        );
        assert!(buffer.len() <= 64 * 1024);
        self.bytes.read(buffer)
    }
}
struct NeverRead;
impl Read for NeverRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("reuse consumed an unneeded source");
    }
}
#[test]
fn installation_publishes_a_complete_private_build_and_reuses_it_without_replacement() {
    let fixture = fixture();
    let root = fixture.root();
    let release = release();
    let build = root.join("build-123");
    let installed = release
        .install(
            root,
            Observed {
                bytes: BINARY,
                final_path: &build,
            },
        )
        .unwrap();
    let executable = installed.verified_executable().unwrap();
    assert_eq!(
        executable,
        build.canonicalize().unwrap().join("cate-engine")
    );
    assert_eq!(fs::read(&executable).unwrap(), BINARY);
    for (path, mode) in [
        (&build, 0o700),
        (&executable, 0o500),
        (&build.join("manifest.json"), 0o400),
        (&build.join("manifest.sig"), 0o400),
    ] {
        assert_eq!(
            fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777,
            mode
        );
    }
    let inode = fs::metadata(&executable).unwrap().ino();
    let reused = release.install(root, NeverRead).unwrap();
    assert_eq!(
        fs::metadata(reused.verified_executable().unwrap())
            .unwrap()
            .ino(),
        inode
    );
    assert_eq!(
        fs::read_dir(root).unwrap().count(),
        2,
        "only the lease and complete build remain"
    );
    let other_bytes = b"second signed build from the same release";
    let mut other = manifest();
    other.build = "build-456".into();
    other.binary_size = other_bytes.len() as u64;
    other.binary_sha256 = cate_foundation::sha256_hex(other_bytes);
    let second = signed_release(&other)
        .install(root, other_bytes.as_slice())
        .unwrap()
        .verified_executable()
        .unwrap();
    assert_eq!(
        second,
        root.canonicalize().unwrap().join("build-456/cate-engine")
    );
    other.build = "build-123".into();
    assert!(matches!(
        signed_release(&other).install(root, NeverRead),
        Err(EngineInstallError::Conflict)
    ));
    assert_eq!(fs::read(&executable).unwrap(), BINARY);
    assert_eq!(fs::metadata(executable).unwrap().ino(), inode);
    assert_eq!(fs::read(second).unwrap(), other_bytes);
}

#[test]
fn retirement_keeps_leased_unknown_and_conflicting_installations() {
    let fixture = fixture();
    let root = fixture.root();
    let release = release();
    let installed = release.install(root, BINARY).unwrap();
    let mut sibling = manifest();
    sibling.build = "keep-build".into();
    let sibling = signed_release(&sibling).install(root, BINARY).unwrap();
    let lease = installed.acquire_use().unwrap();
    assert_eq!(release.retire(root).unwrap(), EngineRetirement::InUse);
    let executable = lease.executable().to_owned();
    assert_eq!(fs::read(&executable).unwrap(), BINARY);
    drop(lease);

    let build = executable.parent().unwrap();
    let unknown = build.join("unknown");
    fs::write(&unknown, b"preserve").unwrap();
    assert!(matches!(
        release.retire(root),
        Err(EngineInstallError::Conflict)
    ));
    assert_eq!(fs::read(&unknown).unwrap(), b"preserve");
    assert_eq!(fs::read(&executable).unwrap(), BINARY);
    fs::remove_file(unknown).unwrap();
    assert!(matches!(
        signed_release(&manifest()).retire(root),
        Err(EngineInstallError::Conflict)
    ));
    assert_eq!(release.retire(root).unwrap(), EngineRetirement::Removed);
    assert_eq!(
        release.retire(root).unwrap(),
        EngineRetirement::AlreadyAbsent
    );
    assert!(!build.exists());
    assert_eq!(
        fs::read(sibling.verified_executable().unwrap()).unwrap(),
        BINARY
    );
    assert!(
        PrivateFileLock::try_existing(&root.join(".use-build-123.lock"), FileLockMode::Exclusive)
            .is_ok()
    );
}

#[test]
fn retirement_resumes_an_interrupted_cleanup_without_overwriting_an_install() {
    let fixture = fixture();
    let root = fixture.root();
    let release = release();
    release.install(root, BINARY).unwrap();
    let active = root.join("build-123");
    let retired = root.join(".engine-retired-build-123");
    // Simulate exit after the atomic rename and first unlink.
    fs::rename(&active, &retired).unwrap();
    fs::remove_file(retired.join("cate-engine")).unwrap();
    assert!(matches!(
        release.install(root, NeverRead),
        Err(EngineInstallError::Conflict)
    ));
    assert_eq!(release.retire(root).unwrap(), EngineRetirement::Removed);
    assert!(!active.exists());
    assert!(!retired.exists());
    assert!(release.install(root, BINARY).is_ok());
}

#[test]
fn truncated_extended_wrong_and_interrupted_sources_never_publish_a_build() {
    let fixture = fixture();
    let release = release();
    let mut extended = BINARY.to_vec();
    extended.push(1);
    for bytes in [
        &BINARY[..BINARY.len() - 1],
        extended.as_slice(),
        b"wrong".as_slice(),
    ] {
        assert!(matches!(
            release.install(fixture.root(), bytes),
            Err(EngineInstallError::Integrity)
        ));
        assert!(!fixture.root().join("build-123").exists());
        assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
    }
    struct Interrupted;
    impl Read for Interrupted {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("source failed"))
        }
    }
    assert!(matches!(
        release.install(fixture.root(), Interrupted),
        Err(EngineInstallError::Io(_))
    ));
    assert_eq!(fs::read_dir(fixture.root()).unwrap().count(), 1);
}

#[test]
fn tampered_or_incomplete_existing_builds_are_preserved_and_never_repaired() {
    let fixture = fixture();
    let release = release();
    let installed = release.install(fixture.root(), BINARY).unwrap();
    let executable = installed.verified_executable().unwrap();
    let original = fs::metadata(&executable).unwrap().ino();
    let mut changed = manifest();
    changed.version = "2.1.1".into();
    let bytes = serde_json::to_vec(&changed).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
    let conflict = VerifiedEngineRelease::verify(
        &bytes,
        &signed(&bytes, &key),
        key.public_key(),
        "build-123",
        "fixture-target",
    )
    .unwrap();
    let result = conflict.install(fixture.root(), NeverRead);
    assert!(
        matches!(result, Err(EngineInstallError::Conflict)),
        "unexpected conflicting-install result: {result:?}"
    );
    assert_eq!(installed.verified_executable().unwrap(), executable);
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let altered = vec![b'x'; BINARY.len()];
    fs::write(&executable, &altered).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(matches!(
        installed.verified_executable(),
        Err(EngineInstallError::Integrity)
    ));
    assert!(matches!(
        release.install(fixture.root(), NeverRead),
        Err(EngineInstallError::Integrity)
    ));
    assert_eq!(fs::metadata(&executable).unwrap().ino(), original);
    assert_eq!(fs::read(&executable).unwrap(), altered);
    fs::remove_file(executable.parent().unwrap().join("manifest.sig")).unwrap();
    assert!(release.install(fixture.root(), NeverRead).is_err());
    assert!(!executable.parent().unwrap().join("manifest.sig").exists());
}

#[test]
fn leases_symlinks_hardlinks_permissions_and_missing_roots_fail_closed() {
    let fixture = fixture();
    let root = fixture.root();
    let release = release();
    let lease =
        PrivateFileLock::try_acquire(&root.join("install.lock"), FileLockMode::Exclusive).unwrap();
    assert!(
        matches!(release.install(root, NeverRead), Err(EngineInstallError::Io(error)) if error.kind()==io::ErrorKind::WouldBlock)
    );
    drop(lease);
    let elsewhere = root.join("elsewhere");
    prepare_private_directory(&elsewhere).unwrap();
    symlink(&elsewhere, root.join("build-123")).unwrap();
    assert!(release.install(root, NeverRead).is_err());
    assert_eq!(fs::read_link(root.join("build-123")).unwrap(), elsewhere);
    fs::remove_file(root.join("build-123")).unwrap();
    let installed = release.install(root, BINARY).unwrap();
    let executable = installed.verified_executable().unwrap();
    fs::hard_link(&executable, root.join("extra-link")).unwrap();
    assert!(installed.verified_executable().is_err());
    fs::remove_file(root.join("extra-link")).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(installed.verified_executable().is_err());
    let outside = root.join("other-binary");
    fs::write(&outside, BINARY).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o500)).unwrap();
    fs::remove_file(&executable).unwrap();
    symlink(&outside, &executable).unwrap();
    assert!(installed.verified_executable().is_err());
    assert!(release.install(root, NeverRead).is_err());
    assert_eq!(fs::read_link(&executable).unwrap(), outside);
    assert_eq!(fs::read(&outside).unwrap(), BINARY);
    let alias = root.join("alias");
    symlink(root, &alias).unwrap();
    assert!(release.install(&alias, NeverRead).is_err());
    let missing = root.join("missing");
    assert!(release.install(&missing, NeverRead).is_err());
    assert!(!missing.exists());
}

// These signed shell programs exercise subprocess ownership/bounds only. The
// release gate separately probes the real Cargo-built engine in xtask tests.
#[test]
fn installed_version_probe_bounds_output_deadline_and_reaps_its_exact_child() {
    fn program(root: &Path, script: &[u8]) -> cate_foundation::InstalledEngine {
        prepare_private_directory(root).unwrap();
        let mut value = manifest();
        value.binary_size = script.len() as u64;
        value.binary_sha256 = cate_foundation::sha256_hex(script);
        let bytes = serde_json::to_vec(&value).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        VerifiedEngineRelease::verify(
            &bytes,
            &signed(&bytes, &key),
            key.public_key(),
            &value.build,
            &value.target,
        )
        .unwrap()
        .install(root, script)
        .unwrap()
    }
    let fixture = fixture();
    let valid = program(
        &fixture.root().join("valid"),
        b"#!/bin/sh\n[ \"$1\" = version ] && [ \"$2\" = --json ] || exit 9\nprintf metadata\n",
    );
    assert_eq!(valid.version_output().unwrap(), b"metadata");
    let failed = program(
        &fixture.root().join("failed"),
        b"#!/bin/sh\nprintf partial\nexit 7\n",
    );
    assert!(matches!(
        failed.version_output(),
        Err(EngineInstallError::Io(_))
    ));
    let oversized = program(
        &fixture.root().join("oversized"),
        b"#!/bin/sh\nwhile :; do printf '0123456789012345678901234567890123456789'; done\n",
    );
    assert!(
        matches!(oversized.version_output(), Err(EngineInstallError::Io(error)) if error.kind()==io::ErrorKind::InvalidData)
    );
    let pid_file = fixture.root().join("probe.pid");
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 30\n",
        pid_file.to_str().unwrap().replace('\'', "'\\''")
    );
    let stalled = program(&fixture.root().join("stalled"), script.as_bytes());
    let start = std::time::Instant::now();
    assert!(
        matches!(stalled.version_output(), Err(EngineInstallError::Io(error)) if error.kind()==io::ErrorKind::TimedOut)
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(8));
    let pid = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    assert!(
        matches!(rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG), Err(error) if error==rustix::io::Errno::CHILD)
    );
}
