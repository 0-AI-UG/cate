#![cfg(unix)]

use cate_desktop::{DeviceEnginePins, InstalledEngineVerifier};
use cate_foundation::{
    EngineReleaseManifest, FileLockMode, InstalledEngine, PrivateFileLock, SigningKey,
    VerifiedEngineRelease, engine_release_signing_message, prepare_private_directory,
    sha256_hex_digest, sha256_reader,
};
use cate_test_support::TestRun;
use std::{
    fs,
    io::{self, Cursor, Read, Seek},
    path::Path,
};

const TARGET: &str = "fixture-target";
const CURRENT: &str = "selected";

fn install(root: &Path, key: &SigningKey, build: &str) {
    install_binary(root, key, build, TARGET, Cursor::new(b"fixture engine"));
}

fn install_binary(
    root: &Path,
    key: &SigningKey,
    build: &str,
    target: &str,
    mut binary: impl Read + Seek,
) -> InstalledEngine {
    let (binary_size, digest) = sha256_reader(&mut binary).unwrap();
    binary.rewind().unwrap();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: build.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        compatibility: cate_protocol::COMPATIBILITY_VERSION,
        target: target.into(),
        binary_size,
        binary_sha256: sha256_hex_digest(digest),
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    VerifiedEngineRelease::verify(&bytes, &signature, key.public_key(), build, target)
        .unwrap()
        .install(root, binary)
        .unwrap()
}

#[tokio::test]
async fn verified_current_build_survives_reopen_and_controls_pruning() {
    let fixture = TestRun::new().unwrap();
    let device = fixture.root().join("device");
    let root = fixture.root().join("engines");
    prepare_private_directory(&root).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
    let build = cate_protocol::BuildInfo::default();
    let id = build.id.expect("use cargo xtask test");
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("use cargo xtask test");
    let installed = install_binary(
        &root,
        &key,
        &id,
        &build.target,
        fs::File::open(engine).unwrap(),
    );
    for name in ["pinned", "unused"] {
        install_binary(
            &root,
            &key,
            name,
            &build.target,
            Cursor::new(b"fixture engine"),
        );
    }
    let owner = DeviceEnginePins::initialize(device.clone(), root.clone(), build.target.clone())
        .await
        .unwrap();
    assert_eq!(owner.current().await.unwrap(), None);
    assert!(owner.prune_selected(*key.public_key()).await.is_err());
    assert!(root.join("unused/cate-engine").is_file());
    owner.set_pinned("pinned".into(), true).await.unwrap();
    let verifier = InstalledEngineVerifier::new();
    assert!(owner.select_current(&verifier, &installed).await.unwrap());
    assert!(!owner.select_current(&verifier, &installed).await.unwrap());
    let cli = std::env::var_os("CATE_TEST_CLI").expect("use cargo xtask test");
    let wrong_role = install_binary(
        &root,
        &key,
        "wrong-role",
        &build.target,
        fs::File::open(cli).unwrap(),
    );
    let error = owner
        .select_current(&verifier, &wrong_role)
        .await
        .unwrap_err();
    assert!(matches!(
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<cate_desktop::DocumentTransportError>()),
        Some(cate_desktop::DocumentTransportError::EngineMetadata(
            cate_protocol::EngineMetadataError::WrongArtifact
        ))
    ));
    assert_eq!(owner.current().await.unwrap().as_deref(), Some(id.as_str()));
    drop(owner);

    let reopened = DeviceEnginePins::open(device, root.clone(), build.target)
        .await
        .unwrap();
    assert_eq!(
        reopened.current().await.unwrap().as_deref(),
        Some(id.as_str())
    );
    assert!(
        reopened
            .prune("unused".into(), *key.public_key())
            .await
            .is_err()
    );
    let report = reopened.prune_selected(*key.public_key()).await.unwrap();
    assert_eq!(report.removed, ["unused", "wrong-role"]);
    assert!(installed.verified_executable().is_ok());
    assert!(root.join("pinned/cate-engine").is_file());
}

#[tokio::test]
async fn persisted_pins_survive_reopen_and_govern_pruning() {
    let fixture = TestRun::new().unwrap();
    let device = fixture.root().join("device");
    let root = fixture.root().join("engines");
    prepare_private_directory(&root).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
    for build in [CURRENT, "pinned", "unused"] {
        install(&root, &key, build);
    }
    assert!(
        DeviceEnginePins::open(device.clone(), root.clone(), TARGET.into())
            .await
            .is_err()
    );
    assert!(!device.exists());
    let pins = DeviceEnginePins::initialize(device.clone(), root.clone(), TARGET.into())
        .await
        .unwrap();
    assert!(pins.set_pinned("pinned".into(), true).await.unwrap());
    assert!(!pins.set_pinned("pinned".into(), true).await.unwrap());
    assert!(pins.set_pinned("../bad".into(), true).await.is_err());
    drop(pins);

    let pins = DeviceEnginePins::open(device, root.clone(), TARGET.into())
        .await
        .unwrap();
    assert_eq!(
        pins.pins().await.unwrap().into_iter().collect::<Vec<_>>(),
        ["pinned"]
    );
    let report = pins.prune(CURRENT.into(), *key.public_key()).await.unwrap();
    assert_eq!(report.removed, ["unused"]);
    assert!(root.join("pinned/cate-engine").is_file());
    assert!(pins.set_pinned("pinned".into(), false).await.unwrap());
    let report = pins.prune(CURRENT.into(), *key.public_key()).await.unwrap();
    assert_eq!(report.removed, ["pinned"]);
    assert!(root.join(CURRENT).join("cate-engine").is_file());
}

#[tokio::test]
async fn pins_whose_creation_was_cut_off_are_created_at_the_next_start() {
    let fixture = TestRun::new().unwrap();
    let device = fixture.root().join("device");
    let root = fixture.root().join("engines");
    prepare_private_directory(&root).unwrap();
    prepare_private_directory(&device).unwrap();
    // A process killed after taking its lock leaves exactly this behind.
    drop(PrivateFileLock::try_acquire_for_setup(&device.join("engine-pins.lock")).unwrap());
    DeviceEnginePins::initialize(device.clone(), root.clone(), TARGET.into())
        .await
        .unwrap();
    let state = device.join("engine-pins.json");
    fs::remove_file(&state).unwrap();
    assert!(
        DeviceEnginePins::initialize(device, root, TARGET.into())
            .await
            .is_err()
    );
    assert!(!state.exists());
}

#[tokio::test]
async fn missing_corrupt_locked_or_rebound_pin_state_blocks_pruning() {
    let fixture = TestRun::new().unwrap();
    let device = fixture.root().join("device");
    let root = fixture.root().join("engines");
    prepare_private_directory(&root).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
    for build in [CURRENT, "keep"] {
        install(&root, &key, build);
    }
    let pins = DeviceEnginePins::initialize(device.clone(), root.clone(), TARGET.into())
        .await
        .unwrap();
    pins.set_pinned("keep".into(), true).await.unwrap();
    let lease =
        PrivateFileLock::try_existing(&device.join("engine-pins.lock"), FileLockMode::Exclusive)
            .unwrap();
    assert!(
        matches!(pins.prune(CURRENT.into(), *key.public_key()).await, Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    drop(lease);

    let state = device.join("engine-pins.json");
    let saved = fs::read(&state).unwrap();
    fs::write(&state, b"{corrupt").unwrap();
    assert!(pins.prune(CURRENT.into(), *key.public_key()).await.is_err());
    assert_eq!(fs::read(&state).unwrap(), b"{corrupt");
    fs::remove_file(&state).unwrap();
    assert!(pins.prune(CURRENT.into(), *key.public_key()).await.is_err());
    assert!(
        DeviceEnginePins::open(device.clone(), root.clone(), TARGET.into())
            .await
            .is_err()
    );
    assert!(
        DeviceEnginePins::initialize(device.clone(), root.clone(), TARGET.into())
            .await
            .is_err()
    );
    assert!(!state.exists());
    assert!(root.join("keep/cate-engine").is_file());

    fs::write(&state, saved).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&state, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&root, fixture.root().join("original")).unwrap();
    prepare_private_directory(&root).unwrap();
    for build in [CURRENT, "keep"] {
        install(&root, &key, build);
    }
    assert!(pins.prune(CURRENT.into(), *key.public_key()).await.is_err());
    assert!(
        DeviceEnginePins::open(device, root.clone(), TARGET.into())
            .await
            .is_err()
    );
    assert!(root.join("keep/cate-engine").is_file());
}

#[tokio::test]
async fn saved_device_selection_and_pins_govern_signed_archive_pruning() {
    use cate_desktop::{EngineArchiveAssets, EngineReleaseSource};
    use cate_foundation::{
        ENGINE_ARCHIVE_FILE, EngineArchiveCache, EngineArchiveManifest, StagedEngineArchive,
        engine_archive_header, engine_archive_signing_message, sha256_hex,
    };

    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use tokio::time::Instant;

    let fixture = TestRun::new().unwrap();
    let root = fixture.root().join("engines");
    let device = fixture.root().join("device");
    let packages = fixture.root().join("packages");
    let catalog = fixture.root().join("catalog");
    prepare_private_directory(&root).unwrap();

    let (key, _) = SigningKey::generate().unwrap();
    let native = cate_protocol::BuildInfo::default();
    let selected = native.id.as_deref().expect("use cargo xtask test");
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("use cargo xtask test");
    let current = install_binary(
        &root,
        &key,
        selected,
        &native.target,
        fs::File::open(engine).unwrap(),
    );

    const OLD: &str = "archive-old";
    let asset_path = "assets/skills/demo/SKILL.md";
    let license_path = "assets/licenses/demo.txt";
    let skill = b"# archive pruning fixture";
    let notice = b"MIT archive pruning fixture";
    for (name, data) in [
        (asset_path, skill.as_slice()),
        (license_path, notice.as_slice()),
    ] {
        let path = catalog.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    fs::write(catalog.join("assets/manifest.json"), serde_json::to_vec(&serde_json::json!({
        "schema": 2, "pending": [], "assets": [{
            "path": asset_path, "sha256": sha256_hex(skill), "source": "https://fixture.invalid/skill",
            "license": "MIT", "license_file": license_path, "license_sha256": sha256_hex(notice),
        }]
    })).unwrap()).unwrap();

    // This old package is an authenticated filesystem fixture. Pruning must
    // validate its bytes without launching either executable.
    let engine_bytes = b"archive engine fixture";
    let release = EngineReleaseManifest {
        format: 1,
        build: OLD.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        compatibility: cate_protocol::COMPATIBILITY_VERSION,
        target: native.target.clone(),
        binary_size: engine_bytes.len() as u64,
        binary_sha256: sha256_hex(engine_bytes),
    };
    let release_bytes = serde_json::to_vec(&release).unwrap();
    let release_sig = key
        .sign(&engine_release_signing_message(&release_bytes).unwrap())
        .unwrap();
    let package = fixture.root().join("archive feed");
    fs::create_dir(&package).unwrap();
    let compressed = package.join(ENGINE_ARCHIVE_FILE);
    {
        let encoder = flate2::GzBuilder::new().mtime(0).write(
            fs::File::create(&compressed).unwrap(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(encoder);
        for (name, mode, bytes) in [
            ("cate-engine", 0o755, engine_bytes.as_slice()),
            ("cate", 0o755, b"archive CLI fixture".as_slice()),
            ("BUILD", 0o644, b"archive-old\n".as_slice()),
            ("manifest.json", 0o644, &release_bytes),
            ("manifest.sig", 0o644, &release_sig),
            ("licenses/demo.txt", 0o644, notice.as_slice()),
            ("skills/demo/SKILL.md", 0o644, skill.as_slice()),
        ] {
            let header = engine_archive_header(name, bytes.len() as u64, mode).unwrap();
            tar.append(&header, bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    let (size, digest) = sha256_reader(fs::File::open(&compressed).unwrap()).unwrap();
    let manifest = serde_json::to_vec(&EngineArchiveManifest {
        format: 1,
        artifact: "cate-engine-archive".into(),
        build: OLD.into(),
        target: native.target.clone(),
        version: release.version,
        compatibility: release.compatibility,
        archive_size: size,
        archive_sha256: sha256_hex_digest(digest),
    })
    .unwrap();
    let signature = key
        .sign(&engine_archive_signing_message(&manifest).unwrap())
        .unwrap();
    fs::write(package.join("archive.json"), manifest).unwrap();
    let curl = package.join("curl-fixture");
    fs::write(&curl, r#"#!/bin/sh
set -eu
for arg do url=$arg; done
case "$url" in
    https://fixture.invalid/archive.json|https://fixture.invalid/archive.sig|https://fixture.invalid/cate-engine.tar.gz)
        printf '%s\n' "$url" >>"${0%/*}/requests"
        exec /bin/cat "${0%/*}/${url##*/}"
        ;;
    *) exit 2 ;;
esac
"#).unwrap();
    fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
    let archive = EngineArchiveAssets {
        build: OLD.into(),
        manifest_url: "https://fixture.invalid/archive.json".into(),
        signature_url: "https://fixture.invalid/archive.sig".into(),
        archive_url: "https://fixture.invalid/cate-engine.tar.gz".into(),
    };
    let cache = EngineArchiveCache::new(packages.clone(), Some(catalog.clone()));
    let source = EngineReleaseSource {
        curl,
        staging_directory: fixture.root().join("binary staging"),
        public_key: *key.public_key(),
    };
    let deadline = || Instant::now() + Duration::from_secs(10);
    let requests = package.join("requests");
    let signature_path = package.join("archive.sig");
    fs::write(&signature_path, [0; 64]).unwrap();
    let rejected = source
        .cache_archive(&archive, &native.target, &cache, deadline())
        .await
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("signature verification failed")
    );
    assert!(
        !fs::read_to_string(&requests)
            .unwrap()
            .contains(&archive.archive_url)
    );
    assert!(!packages.exists());

    fs::write(&signature_path, signature).unwrap();
    let compressed_bytes = fs::read(&compressed).unwrap();
    let mut corrupt = compressed_bytes.clone();
    corrupt[0] ^= 1;
    fs::write(&compressed, corrupt).unwrap();
    assert!(
        source
            .cache_archive(&archive, &native.target, &cache, deadline())
            .await
            .is_err()
    );
    assert_eq!(fs::read_dir(&packages).unwrap().count(), 0);

    fs::write(&compressed, compressed_bytes).unwrap();
    let (first, second) = tokio::join!(
        source.cache_archive(&archive, &native.target, &cache, deadline()),
        source.cache_archive(&archive, &native.target, &cache, deadline()),
    );
    let cached = first.unwrap();
    assert_eq!(second.unwrap(), cached);
    assert_eq!(cached, packages.join(format!("{OLD}-{}", native.target)));
    assert_eq!(fs::read_dir(&packages).unwrap().count(), 1);
    assert_eq!(
        fs::metadata(cached.join(ENGINE_ARCHIVE_FILE))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o400
    );
    let online_requests = fs::read_to_string(&requests).unwrap();
    for name in ["archive.json", "archive.sig", ENGINE_ARCHIVE_FILE] {
        fs::remove_file(package.join(name)).unwrap();
    }
    assert_eq!(
        source
            .cache_archive(&archive, &native.target, &cache, deadline())
            .await
            .unwrap(),
        cached
    );
    assert_eq!(fs::read_to_string(&requests).unwrap(), online_requests);
    assert!(
        StagedEngineArchive::open(
            &cached,
            Some(&catalog),
            &root,
            key.public_key(),
            OLD,
            &native.target
        )
        .unwrap()
        .install(&root)
        .unwrap()
    );

    let owner = DeviceEnginePins::initialize(device.clone(), root.clone(), native.target.clone())
        .await
        .unwrap();
    assert!(
        owner
            .prune_selected_with_archives(*key.public_key(), cache.clone())
            .await
            .is_err()
    );
    owner
        .select_current(&InstalledEngineVerifier::new(), &current)
        .await
        .unwrap();
    owner.set_pinned(OLD.into(), true).await.unwrap();
    let reopened = DeviceEnginePins::open(device.clone(), root.clone(), native.target.clone())
        .await
        .unwrap();
    assert!(
        reopened
            .prune_selected_with_archives(*key.public_key(), cache.clone())
            .await
            .unwrap()
            .removed
            .is_empty()
    );
    assert!(root.join(OLD).is_dir());
    reopened.set_pinned(OLD.into(), false).await.unwrap();

    let lock =
        PrivateFileLock::try_existing(&device.join("engine-pins.lock"), FileLockMode::Exclusive)
            .unwrap();
    let blocked = reopened
        .prune_selected_with_archives(*key.public_key(), cache.clone())
        .await
        .unwrap_err();
    assert_eq!(blocked.kind(), io::ErrorKind::WouldBlock);
    drop(lock);
    let leased = InstalledEngine::open(&root, key.public_key(), OLD, &native.target)
        .unwrap()
        .acquire_use()
        .unwrap();
    let report = reopened
        .prune_selected_with_archives(*key.public_key(), cache.clone())
        .await
        .unwrap();
    assert_eq!(report.in_use, [OLD]);
    drop(leased);

    for name in ["pinned", "leased"] {
        install_binary(&root, &key, name, &native.target, Cursor::new(b"fixture"));
    }
    reopened.set_pinned("pinned".into(), true).await.unwrap();
    let leased = InstalledEngine::open(&root, key.public_key(), "leased", &native.target)
        .unwrap()
        .acquire_use()
        .unwrap();
    tokio::time::pause();
    let interval = Duration::from_secs(60);
    let pruning = reopened
        .start_archive_pruning(*key.public_key(), cache.clone(), interval)
        .unwrap();
    assert!(matches!(
        reopened.clone().start_archive_pruning(*key.public_key(), cache.clone(), interval),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock
    ));
    tokio::time::advance(interval / 2).await;
    assert!(root.join(OLD).is_dir());
    tokio::time::advance(interval / 2 + Duration::from_secs(1)).await;
    let wait_until = std::time::Instant::now() + Duration::from_secs(10);
    while root.join(OLD).is_dir() {
        assert!(
            std::time::Instant::now() < wait_until,
            "scheduled pruning did not retire the inactive archive"
        );
        tokio::task::yield_now().await;
    }
    pruning.stop().await.unwrap();
    reopened
        .start_archive_pruning(*key.public_key(), cache, interval)
        .unwrap()
        .stop()
        .await
        .unwrap();
    assert!(!root.join(OLD).exists());
    assert!(root.join("pinned").is_dir());
    assert!(root.join("leased").is_dir());
    drop(leased);
    assert_eq!(reopened.current().await.unwrap().as_deref(), Some(selected));
    assert!(current.verified_executable().is_ok());
}
