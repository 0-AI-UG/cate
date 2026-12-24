#![cfg(unix)]
use cate_foundation::{
    EngineReleaseManifest, FileLockMode, PrivateFileLock, SigningKey,
    engine_release_signing_message, prepare_private_directory,
};
use cate_protocol::VersionInfo;
use cate_test_support::TestRun;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn engine() -> PathBuf {
    std::env::var_os("CATE_TEST_ENGINE")
        .expect("use cargo xtask test for the identified engine fixture")
        .into()
}
fn manifest() -> EngineReleaseManifest {
    let version = VersionInfo::default();
    let build = version.build.unwrap();
    let (length, digest) =
        cate_foundation::sha256_reader(fs::File::open(engine()).unwrap()).unwrap();
    EngineReleaseManifest {
        format: 1,
        build: build
            .id
            .expect("xtask test assigns an explicit fixture build identity"),
        version: version.product,
        compatibility: version.compatibility,
        target: build.target,
        binary_size: length,
        binary_sha256: cate_foundation::sha256_hex_digest(digest),
    }
}
fn verify(root: &Path, value: &EngineReleaseManifest, binary: &Path) -> std::process::Output {
    command(root, value, binary).output().unwrap()
}
fn command(root: &Path, value: &EngineReleaseManifest, binary: &Path) -> Command {
    let (key, _) = SigningKey::generate().unwrap();
    let bytes = serde_json::to_vec(value).unwrap();
    let manifest = root.join("release.json");
    let signature = root.join("release.sig");
    let public_key = root.join("release.pub");
    fs::write(&manifest, &bytes).unwrap();
    fs::write(
        &signature,
        key.sign(&engine_release_signing_message(&bytes).unwrap())
            .unwrap(),
    )
    .unwrap();
    fs::write(&public_key, key.public_key()).unwrap();
    let installation = root.join("installation");
    prepare_private_directory(&installation).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .arg("verify-engine-release")
        .arg("--binary")
        .arg(binary)
        .arg("--manifest")
        .arg(manifest)
        .arg("--signature")
        .arg(signature)
        .arg("--public-key")
        .arg(public_key)
        .arg("--install-root")
        .arg(installation)
        .arg("--build")
        .arg(&value.build)
        .arg("--target")
        .arg(&value.target);
    command
}

#[test]
fn retirement_command_verifies_release_and_retires_only_after_the_build_lease_is_released() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let value = manifest();
    let installed = verify(root, &value, &engine());
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );

    let installation = root.join("installation");
    let binary = installation.join(&value.build).join("cate-engine");
    let signature = root.join("release.sig");
    let retire = || {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("retire-engine-release")
            .arg("--manifest")
            .arg(root.join("release.json"))
            .arg("--signature")
            .arg(&signature)
            .arg("--public-key")
            .arg(root.join("release.pub"))
            .arg("--install-root")
            .arg(&installation)
            .arg("--build")
            .arg(&value.build)
            .arg("--target")
            .arg(&value.target)
            .output()
            .unwrap()
    };
    let signature_bytes = fs::read(&signature).unwrap();
    fs::write(&signature, [0; 64]).unwrap();
    let invalid = retire();
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("signature verification failed"));
    assert!(binary.is_file());
    fs::write(&signature, signature_bytes).unwrap();

    let outcome = || {
        let output = retire();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        value["outcome"].as_str().unwrap().to_owned()
    };
    let lease_path = installation.join(format!(".use-{}.lock", value.build));
    let lease = PrivateFileLock::try_existing(&lease_path, FileLockMode::Shared).unwrap();
    assert_eq!(outcome(), "inUse");
    assert!(binary.is_file());
    drop(lease);
    assert_eq!(outcome(), "removed");
    assert!(!binary.exists());
    assert!(lease_path.is_file());
    assert_eq!(outcome(), "alreadyAbsent");
}

#[test]
fn prune_command_keeps_current_pins_live_and_unverified_builds() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("installation");
    prepare_private_directory(&root).unwrap();
    let public_key = fixture.root().join("release-key.der");
    let (key, _) = SigningKey::generate().unwrap();
    let (other_key, _) = SigningKey::generate().unwrap();
    fs::write(&public_key, key.public_key()).unwrap();
    let binary = b"engine bytes";
    let install = |build: &str, key: &SigningKey| {
        let value = EngineReleaseManifest {
            format: 1,
            build: build.to_owned(),
            version: "2.1.0".into(),
            compatibility: 48,
            target: "fixture-target".into(),
            binary_size: binary.len() as u64,
            binary_sha256: cate_foundation::sha256_hex(binary),
        };
        let bytes = serde_json::to_vec(&value).unwrap();
        let signature = key
            .sign(&engine_release_signing_message(&bytes).unwrap())
            .unwrap();
        cate_foundation::VerifiedEngineRelease::verify(
            &bytes,
            &signature,
            key.public_key(),
            build,
            &value.target,
        )
        .unwrap()
        .install(&root, binary.as_slice())
        .unwrap()
    };
    for build in ["selected", "pinned", "unused"] {
        install(build, &key);
    }
    let live = install("running", &key);
    let lease = live.acquire_use().unwrap();
    install("foreign-key", &other_key);
    prepare_private_directory(&root.join(".engine-stage-unproven")).unwrap();

    let current = root.join("current");
    fs::write(&current, b"selected\n").unwrap();
    fs::set_permissions(&current, fs::Permissions::from_mode(0o600)).unwrap();
    let prune = |selection| {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("prune-engine-releases")
            .arg("--install-root")
            .arg(&root)
            .arg("--public-key")
            .arg(&public_key)
            .arg("--target")
            .arg("fixture-target")
            .arg("--current")
            .arg(selection)
            .arg("--pin")
            .arg("pinned")
            .arg("--pin")
            .arg("future-build")
            .output()
            .unwrap()
    };
    let disagreement = prune("running");
    assert!(!disagreement.status.success());
    assert!(disagreement.stdout.is_empty());
    assert!(root.join("unused/cate-engine").is_file());
    fs::remove_file(&current).unwrap();
    let untrusted_selection = prune("foreign-key");
    assert!(!untrusted_selection.status.success());
    assert!(untrusted_selection.stdout.is_empty());
    assert!(root.join("unused/cate-engine").is_file());
    fs::write(&current, b"selected\n").unwrap();
    fs::set_permissions(&current, fs::Permissions::from_mode(0o600)).unwrap();

    let report = || {
        let output = prune("selected");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    assert_eq!(
        report(),
        serde_json::json!({"removed": ["unused"], "inUse": ["running"], "unverified": ["foreign-key"], "failed": []}),
    );
    for build in ["selected", "pinned", "running", "foreign-key"] {
        assert!(root.join(build).join("cate-engine").is_file());
    }
    assert!(!root.join("unused").exists());
    assert!(root.join(".engine-stage-unproven").is_dir());
    assert_eq!(fs::read(&current).unwrap(), b"selected\n");
    drop(lease);
    assert_eq!(report()["removed"], serde_json::json!(["running"]));
    assert!(!root.join("running").exists());
    assert_eq!(report()["removed"], serde_json::json!([]));
}

#[test]
fn untrusted_signature_cannot_execute_the_selected_candidate() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let marker = fixture.root().join("executed");
    let script = format!(
        "#!/bin/sh\nprintf executed > '{}'\n",
        marker.to_str().unwrap().replace('\'', "'\\''")
    );
    let binary = fixture.root().join("candidate");
    fs::write(&binary, &script).unwrap();
    let mut value = manifest();
    value.binary_size = script.len() as u64;
    value.binary_sha256 = cate_foundation::sha256_hex(script.as_bytes());
    let mut command = command(fixture.root(), &value, &binary);
    fs::write(fixture.root().join("release.sig"), [0; 64]).unwrap();
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("signature verification failed"));
    assert!(!marker.exists());
    assert_eq!(
        fs::read_dir(fixture.root().join("installation"))
            .unwrap()
            .count(),
        0
    );
}
#[test]
fn prepared_engine_assets_round_trip_through_detached_signing_and_native_verification() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("release assets ' with spaces");
    prepare_private_directory(&root).unwrap();
    let value = manifest();
    let prepare = |binary: &Path, build: &str| {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("prepare-engine-release")
            .arg("--binary")
            .arg(binary)
            .arg("--output-root")
            .arg(&root)
            .arg("--build")
            .arg(build)
            .arg("--target")
            .arg(&value.target)
            .output()
            .unwrap()
    };
    let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").unwrap());
    let wrong_artifact = prepare(&cli, &value.build);
    assert!(!wrong_artifact.status.success());
    assert!(
        String::from_utf8_lossy(&wrong_artifact.stderr).contains("not identified as a Cate engine")
    );
    let wrong_build = prepare(&engine(), "wrong-identified-build");
    assert!(!wrong_build.status.success());
    assert!(String::from_utf8_lossy(&wrong_build.stderr).contains("metadata disagrees"));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

    let prepared = prepare(&engine(), &value.build);
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&prepared.stdout).unwrap();
    let assets = root.canonicalize().unwrap().join(&value.build);
    assert_eq!(report["scope"], "unsignedEngineAssets");
    assert_eq!(report["directory"].as_str(), assets.to_str());
    let manifest_path = assets.join("manifest.json");
    let binary_path = assets.join("cate-engine");
    let signing_bytes = fs::read(assets.join("manifest.signing-input")).unwrap();
    let manifest_bytes = fs::read(&manifest_path).unwrap();
    assert_eq!(manifest_bytes, serde_json::to_vec(&value).unwrap());
    assert_eq!(
        signing_bytes,
        engine_release_signing_message(&manifest_bytes).unwrap()
    );
    assert_eq!(
        fs::metadata(&binary_path).unwrap().permissions().mode() & 0o777,
        0o500
    );
    assert_eq!(
        fs::metadata(&manifest_path).unwrap().permissions().mode() & 0o777,
        0o400
    );
    assert_eq!(fs::read_dir(&assets).unwrap().count(), 3);
    assert!(!prepare(&engine(), &value.build).status.success());
    assert_eq!(fs::read(&manifest_path).unwrap(), manifest_bytes);

    let (signer, _) = SigningKey::generate().unwrap();
    let signature_path = assets.join("manifest.sig");
    let public_key_path = fixture.root().join("release.pub");
    fs::write(&signature_path, signer.sign(&signing_bytes).unwrap()).unwrap();
    fs::write(&public_key_path, signer.public_key()).unwrap();
    let installation = fixture.root().join("installation");
    prepare_private_directory(&installation).unwrap();
    let verified = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("verify-engine-release")
        .arg("--binary")
        .arg(&binary_path)
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--signature")
        .arg(&signature_path)
        .arg("--public-key")
        .arg(&public_key_path)
        .arg("--install-root")
        .arg(&installation)
        .arg("--build")
        .arg(&value.build)
        .arg("--target")
        .arg(&value.target)
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(report["binarySha256"], value.binary_sha256);
    assert!(
        installation
            .join(&value.build)
            .join("cate-engine")
            .is_file()
    );
}

#[test]
fn actual_engine_passes_release_agreement_and_signed_false_declarations_fail() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let value = manifest();
    let good = fixture.root().join("good release ' with spaces");
    prepare_private_directory(&good).unwrap();
    let output = verify(&good, &value, &engine());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verified"], true);
    assert_eq!(report["scope"], "engineBinary");
    let verified_binary = Path::new(report["verifiedBinary"].as_str().unwrap());
    assert!(verified_binary.is_file());
    assert!(verified_binary.starts_with(good.canonicalize().unwrap()));
    assert_eq!(
        report["version"],
        serde_json::to_value(VersionInfo::default()).unwrap()
    );
    for change in 0..4 {
        let root = fixture.root().join(format!("mismatch-{change}"));
        prepare_private_directory(&root).unwrap();
        let mut wrong = value.clone();
        match change {
            0 => wrong.build = "a-different-build".into(),
            1 => wrong.version = "999.0.0".into(),
            2 => wrong.compatibility += 1,
            _ => wrong.target = "another-native-target".into(),
        }
        let output = verify(&root, &wrong, &engine());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("metadata disagrees") || error.contains("native target host"),
            "{error}"
        );
    }
    // An existing good installation must not hide a corrupt newly selected input.
    let bad = fixture.root().join("bad-input");
    fs::write(&bad, b"corrupt input").unwrap();
    let output = verify(&good, &value, &bad);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("integrity verification failed"));
    // The real CLI has the same compiled version fields, but is not an engine.
    let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("use cargo xtask test"));
    let mut wrong_role = value;
    let (length, digest) = cate_foundation::sha256_reader(fs::File::open(&cli).unwrap()).unwrap();
    wrong_role.binary_size = length;
    wrong_role.binary_sha256 = cate_foundation::sha256_hex_digest(digest);
    let root = fixture.root().join("cli-as-engine");
    prepare_private_directory(&root).unwrap();
    let output = verify(&root, &wrong_role, &cli);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not identified as a Cate engine"));
}

#[test]
fn engine_archive_matches_native_binaries_and_verified_bundled_assets() {
    use cate_foundation::{ENGINE_ARCHIVE_NOTICES, ENGINE_SKILL_CATALOG};
    use flate2::read::GzDecoder;
    use std::{
        collections::BTreeMap,
        io::{Read, Write},
        os::unix::fs::MetadataExt,
    };

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root();
    let value = manifest();
    let assets = root.join("prepared");
    fs::create_dir(&assets).unwrap();
    fs::copy(engine(), assets.join("cate-engine")).unwrap();
    let signed = serde_json::to_vec(&value).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&signed).unwrap())
        .unwrap();
    fs::write(assets.join("manifest.json"), &signed).unwrap();
    fs::write(assets.join("manifest.sig"), signature).unwrap();
    let public_key = root.join("trusted.pub");
    fs::write(&public_key, key.public_key()).unwrap();

    let catalog = root.join("pinned assets");
    let skill = "assets/skills/fixture/SKILL.md";
    let license = "assets/licenses/fixture.txt";
    let skill_bytes = b"---\nname: fixture\n---\n# Test skill\n";
    let notice = b"Copyright Cate archive fixture. MIT test fixture.\n";
    fs::create_dir_all(catalog.join(skill).parent().unwrap()).unwrap();
    fs::create_dir_all(catalog.join(license).parent().unwrap()).unwrap();
    fs::write(catalog.join(skill), skill_bytes).unwrap();
    fs::write(catalog.join(license), notice).unwrap();
    fs::write(
        catalog.join("assets/skills/fixture/unlisted.txt"),
        b"not pinned",
    )
    .unwrap();
    let catalog_path = catalog.join("assets/manifest.json");
    let write_catalog = |pending: &[&str]| {
        let data = serde_json::json!({
            "schema": 2, "pending": pending, "assets": [{
                "path": skill, "sha256": cate_foundation::sha256_hex(skill_bytes),
                "source": "https://fixture.invalid/skill", "license": "MIT",
                "license_file": license, "license_sha256": cate_foundation::sha256_hex(notice)
            }]
        });
        fs::write(&catalog_path, serde_json::to_vec(&data).unwrap()).unwrap();
    };
    let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").unwrap());
    let (_, cli_digest) = cate_foundation::sha256_reader(fs::File::open(&cli).unwrap()).unwrap();
    let cli_sha256 = cate_foundation::sha256_hex_digest(cli_digest);
    let notice_path = root.join("engine dependency notices.txt");
    let notice_header = |cli_digest| {
        format!(
            "Cate dependency notices\nScope: engine\nTarget: {}\nProfile: dev\nBuild: {}\nCargo.lock SHA-256: {}\nEngine SHA-256: {}\nCLI SHA-256: {}\n\n===== fixture 1.0.0 =====\n\n--- LICENSE ---\nFixture license text.\n",
            value.target,
            value.build,
            "0".repeat(64),
            value.binary_sha256,
            cli_digest,
        )
    };
    let dependency_notices = std::env::var_os("CATE_TEST_ENGINE_NOTICES")
        .map(|path| fs::read_to_string(path).unwrap())
        .unwrap_or_else(|| notice_header(&cli_sha256));
    fs::write(&notice_path, &dependency_notices).unwrap();
    let output = root.join("archives");
    prepare_private_directory(&output).unwrap();
    let archive_with_catalog = |destination: &Path, cli: &Path, catalog: &Path| {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("archive-engine-release")
            .arg("--assets")
            .arg(&assets)
            .arg("--public-key")
            .arg(&public_key)
            .arg("--cli")
            .arg(cli)
            .arg("--dependency-notices")
            .arg(&notice_path)
            .arg("--asset-root")
            .arg(catalog)
            .arg("--output-root")
            .arg(destination)
            .arg("--build")
            .arg(&value.build)
            .arg("--target")
            .arg(&value.target)
            .output()
            .unwrap()
    };
    let archive = |destination: &Path, cli: &Path| archive_with_catalog(destination, cli, &catalog);
    let reject = |result: std::process::Output, message: &str| {
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
    };
    write_catalog(&["skills"]);
    reject(
        archive(&output, &cli),
        "bundled skill catalog is incomplete",
    );
    write_catalog(&["browser"]);
    fs::write(catalog.join(license), b"tampered notice").unwrap();
    reject(
        archive(&output, &cli),
        "pinned bundled file digest mismatch",
    );
    fs::write(catalog.join(license), notice).unwrap();
    reject(archive(&output, &engine()), "CLI artifact does not match");
    fs::write(&notice_path, notice_header(&"f".repeat(64))).unwrap();
    reject(
        archive(&output, &cli),
        "engine dependency notices do not match",
    );
    fs::write(&notice_path, &dependency_notices).unwrap();

    let success = |destination: &Path| {
        let result = archive(destination, &cli);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let result = success(&output);
    let directory = output.join(format!("{}-{}", value.build, value.target));
    let path = directory.join("cate-engine.tar.gz");
    let (size, digest) = cate_foundation::sha256_reader(fs::File::open(&path).unwrap()).unwrap();
    let header_bytes = fs::read(directory.join("archive.json")).unwrap();
    let header: serde_json::Value = serde_json::from_slice(&header_bytes).unwrap();
    assert_eq!(result["archive"], header);
    assert_eq!(header["format"], 3);
    assert_eq!(header["archiveSize"], size);
    assert_eq!(
        header["archiveSha256"],
        cate_foundation::sha256_hex_digest(digest)
    );
    let signing_input = fs::read(directory.join("archive.signing-input")).unwrap();
    assert_eq!(
        signing_input
            .strip_prefix(b"cate-engine-archive-v1\0")
            .unwrap(),
        &header_bytes
    );
    assert_eq!(fs::read_dir(&output).unwrap().count(), 1);

    let decoder = GzDecoder::new(fs::File::open(&path).unwrap());
    let mut decoded = tar::Archive::new(decoder);
    let mut entries = BTreeMap::new();
    let mut embedded = None;
    for entry in decoded.entries().unwrap() {
        let mut entry = entry.unwrap();
        let header = entry.header();
        assert!(header.entry_type().is_file());
        assert_eq!(header.mtime().unwrap(), 0);
        assert_eq!(header.uid().unwrap(), 0);
        assert_eq!(header.gid().unwrap(), 0);
        let mode = header.mode().unwrap();
        let name = entry.path().unwrap().into_owned();
        if name == Path::new(ENGINE_SKILL_CATALOG) {
            assert_eq!(mode, 0o644);
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            assert!(embedded.replace(bytes).is_none());
            continue;
        }
        let (_, digest) = cate_foundation::sha256_reader(&mut entry).unwrap();
        assert!(
            entries
                .insert(name, (mode, cate_foundation::sha256_hex_digest(digest)))
                .is_none()
        );
    }
    let expected = [
        ("cate-engine", 0o755, value.binary_sha256.clone()),
        ("cate", 0o755, cli_sha256),
        (
            "BUILD",
            0o644,
            cate_foundation::sha256_hex(format!("{}\n", value.build).as_bytes()),
        ),
        ("manifest.json", 0o644, cate_foundation::sha256_hex(&signed)),
        (
            "manifest.sig",
            0o644,
            cate_foundation::sha256_hex(&signature),
        ),
        (
            ENGINE_ARCHIVE_NOTICES,
            0o644,
            cate_foundation::sha256_hex(dependency_notices.as_bytes()),
        ),
        (
            "skills/fixture/SKILL.md",
            0o644,
            cate_foundation::sha256_hex(skill_bytes),
        ),
        (
            "licenses/fixture.txt",
            0o644,
            cate_foundation::sha256_hex(notice),
        ),
    ];
    assert_eq!(
        entries,
        expected
            .into_iter()
            .map(|(name, mode, digest)| (PathBuf::from(name), (mode, digest)))
            .collect()
    );
    let embedded = embedded.unwrap();
    let mut expected_catalog =
        serde_json::from_slice::<serde_json::Value>(&fs::read(&catalog_path).unwrap()).unwrap();
    expected_catalog["pending"] = serde_json::json!([]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&embedded).unwrap(),
        expected_catalog
    );

    let second = root.join("second archives");
    prepare_private_directory(&second).unwrap();
    assert_eq!(success(&second)["archive"], header);
    assert!(!archive(&output, &cli).status.success());
    assert_eq!(
        fs::read(directory.join("archive.json")).unwrap(),
        header_bytes
    );
    assert_eq!(fs::read_dir(&output).unwrap().count(), 1);

    let scratch = root.join("verification scratch");
    prepare_private_directory(&scratch).unwrap();
    let verify_archive = |selected: &str| {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg("verify-engine-archive")
            .arg("--assets")
            .arg(&directory)
            .arg("--public-key")
            .arg(&public_key)
            .arg("--scratch-root")
            .arg(&scratch)
            .arg("--build")
            .arg(selected)
            .arg("--target")
            .arg(&value.target)
            .output()
            .unwrap()
    };
    let reject_verification = |result: std::process::Output, message: &str| {
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(message),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    };
    let archive_signature_path = directory.join("archive.sig");
    let install_root = root.join("managed installation");
    prepare_private_directory(&install_root).unwrap();
    let manage_archive = |command: &str| {
        Command::new(env!("CARGO_BIN_EXE_xtask"))
            .arg(command)
            .arg("--assets")
            .arg(&directory)
            .arg("--public-key")
            .arg(&public_key)
            .arg("--install-root")
            .arg(&install_root)
            .arg("--build")
            .arg(&value.build)
            .arg("--target")
            .arg(&value.target)
            .output()
            .unwrap()
    };
    let install_archive = || manage_archive("install-engine-archive");
    let retire_archive = || manage_archive("retire-engine-archive");
    let retire_outcome = || {
        let result = retire_archive();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["outcome"].clone()
    };
    let feeds = root.join("release feeds");
    prepare_private_directory(&feeds).unwrap();
    let feed_command = |task: &str, channel: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
        command
            .arg(task)
            .arg("--assets")
            .arg(&directory)
            .arg("--public-key")
            .arg(&public_key)
            .arg("--scratch-root")
            .arg(&scratch)
            .arg("--build")
            .arg(&value.build)
            .arg("--target")
            .arg(&value.target)
            .arg("--channel")
            .arg(channel);
        command
    };
    let prepare_feed = || {
        feed_command("prepare-engine-feed", "beta")
            .arg("--output-root")
            .arg(&feeds)
            .arg("--archive-manifest-url")
            .arg("https://fixture.invalid/archive.json")
            .arg("--archive-signature-url")
            .arg("https://fixture.invalid/archive.sig")
            .arg("--archive-url")
            .arg("https://fixture.invalid/cate-engine.tar.gz")
            .output()
            .unwrap()
    };
    fs::write(&archive_signature_path, [0; 64]).unwrap();
    reject_verification(
        verify_archive(&value.build),
        "signature verification failed",
    );
    reject_verification(prepare_feed(), "signature verification failed");
    assert_eq!(fs::read_dir(&feeds).unwrap().count(), 0);
    assert!(!install_archive().status.success());
    assert_eq!(fs::read_dir(&install_root).unwrap().count(), 0);

    let sign_manifest = |header: &[u8]| {
        fs::write(directory.join("archive.json"), header).unwrap();
        let message = cate_foundation::engine_archive_signing_message(header).unwrap();
        fs::write(&archive_signature_path, key.sign(&message).unwrap()).unwrap();
    };
    sign_manifest(&header_bytes);
    // A signed old-format archive still needs its matching external catalog.
    let old = root.join("format-2 archive");
    fs::create_dir(&old).unwrap();
    let old_path = old.join("cate-engine.tar.gz");
    let mut old_archive = tar::Builder::new(flate2::write::GzEncoder::new(
        fs::File::create(&old_path).unwrap(),
        flate2::Compression::fast(),
    ));
    let decoder = GzDecoder::new(fs::File::open(&path).unwrap());
    for entry in tar::Archive::new(decoder).entries().unwrap() {
        let entry = entry.unwrap();
        if entry.path().unwrap() != Path::new(ENGINE_SKILL_CATALOG) {
            old_archive.append(&entry.header().clone(), entry).unwrap();
        }
    }
    old_archive.into_inner().unwrap().finish().unwrap();
    let (old_size, old_digest) =
        cate_foundation::sha256_reader(fs::File::open(&old_path).unwrap()).unwrap();
    let mut old_header = header.clone();
    old_header["format"] = serde_json::json!(2);
    old_header["archiveSize"] = serde_json::json!(old_size);
    old_header["archiveSha256"] = serde_json::json!(cate_foundation::sha256_hex_digest(old_digest));
    let old_header = serde_json::to_vec(&old_header).unwrap();
    fs::write(old.join("archive.json"), &old_header).unwrap();
    let old_message = cate_foundation::engine_archive_signing_message(&old_header).unwrap();
    fs::write(old.join("archive.sig"), key.sign(&old_message).unwrap()).unwrap();
    let stage_old = |legacy_catalog| {
        cate_foundation::StagedEngineArchive::open(
            &old,
            legacy_catalog,
            &scratch,
            key.public_key(),
            &value.build,
            &value.target,
        )
    };
    assert!(
        stage_old(None)
            .err()
            .unwrap()
            .to_string()
            .contains("legacy engine archive requires")
    );
    assert!(stage_old(Some(catalog.as_path())).is_ok());
    fs::remove_file(&catalog_path).unwrap();
    reject_verification(
        verify_archive("wrong-build"),
        "does not match selected build and target",
    );
    let verified = verify_archive(&value.build);
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let verified: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(verified["scope"], "engineArchive");
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["archive"], header);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

    let prepared = prepare_feed();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&prepared.stdout).unwrap();
    let feed_dir = feeds.join(format!("beta-{}-{}", value.build, value.target));
    let feed_manifest = feed_dir.join("feed.json");
    let feed_signature = feed_dir.join("feed.sig");
    let feed_bytes = fs::read(&feed_manifest).unwrap();
    assert_eq!(report["scope"], "unsignedEngineFeed");
    assert_eq!(
        report["feed"],
        serde_json::from_slice::<serde_json::Value>(&feed_bytes).unwrap()
    );
    assert_eq!(report["feed"]["channel"], "beta");
    assert_eq!(
        report["feed"]["archiveManifestSha256"],
        cate_foundation::sha256_hex(&header_bytes)
    );
    let message = fs::read(feed_dir.join("feed.signing-input")).unwrap();
    assert_eq!(
        message.strip_prefix(b"cate-engine-feed-v1\0"),
        Some(feed_bytes.as_slice())
    );
    fs::write(&feed_signature, key.sign(&message).unwrap()).unwrap();
    assert!(!prepare_feed().status.success());
    assert_eq!(fs::read(&feed_manifest).unwrap(), feed_bytes);
    assert_eq!(fs::read_dir(&feeds).unwrap().count(), 1);

    let verify_feed = |channel: &str| {
        feed_command("verify-engine-feed", channel)
            .arg("--feed-manifest")
            .arg(&feed_manifest)
            .arg("--feed-signature")
            .arg(&feed_signature)
            .output()
            .unwrap()
    };
    reject_verification(
        verify_feed("stable"),
        "does not match the selected channel and target",
    );
    let verified = verify_feed("beta");
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let verified: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["feed"], report["feed"]);
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);

    let mut other_bytes = header_bytes.clone();
    other_bytes.push(b'\n');
    sign_manifest(&other_bytes);
    reject_verification(
        verify_feed("beta"),
        "does not match the verified archive manifest",
    );
    sign_manifest(&header_bytes);

    let current = install_root.join("current");
    fs::write(&current, b"previous-build\n").unwrap();
    fs::set_permissions(&current, fs::Permissions::from_mode(0o600)).unwrap();
    let install_outcome = || {
        let result = install_archive();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["outcome"].clone()
    };
    assert_eq!(install_outcome(), "installed");
    let installed = cate_foundation::InstalledEngine::open(
        &install_root,
        key.public_key(),
        &value.build,
        &value.target,
    )
    .unwrap();
    let lease = installed.acquire_use().unwrap();
    let destination = install_root.join(&value.build);
    let original = fs::metadata(lease.executable()).unwrap().ino();
    let engine_version = cate_protocol::verify_engine_metadata(
        &lease.version_output().unwrap(),
        &VersionInfo::default(),
    )
    .unwrap();
    assert_eq!(engine_version, VersionInfo::default());
    let cli_version = Command::new(destination.join("cate"))
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(cli_version.status.success());
    assert_eq!(
        serde_json::from_slice::<VersionInfo>(&cli_version.stdout).unwrap(),
        engine_version
    );
    assert_eq!(
        fs::read(destination.join("skills/fixture/SKILL.md")).unwrap(),
        skill_bytes
    );
    assert_eq!(
        fs::read(destination.join("licenses/fixture.txt")).unwrap(),
        notice
    );
    assert_eq!(
        fs::read_to_string(destination.join(ENGINE_ARCHIVE_NOTICES)).unwrap(),
        dependency_notices
    );
    assert_eq!(
        fs::read(destination.join("archive.json")).unwrap(),
        header_bytes
    );
    assert_eq!(
        fs::read(destination.join(ENGINE_SKILL_CATALOG)).unwrap(),
        embedded
    );
    assert_eq!(
        installed.release().retire(&install_root).unwrap(),
        cate_foundation::EngineRetirement::InUse
    );
    assert_eq!(retire_outcome(), "inUse");
    assert_eq!(install_outcome(), "reused");
    assert_eq!(fs::metadata(lease.executable()).unwrap().ino(), original);
    assert_eq!(fs::read(&current).unwrap(), b"previous-build\n");
    drop(lease);

    let installed_notice = destination.join(ENGINE_ARCHIVE_NOTICES);
    fs::set_permissions(&installed_notice, fs::Permissions::from_mode(0o600)).unwrap();
    let corrupt = vec![b'x'; dependency_notices.len()];
    fs::write(&installed_notice, &corrupt).unwrap();
    fs::set_permissions(&installed_notice, fs::Permissions::from_mode(0o400)).unwrap();
    let conflict = install_archive();
    assert!(!conflict.status.success());
    assert!(
        String::from_utf8_lossy(&conflict.stderr).contains("existing engine installation differs")
    );
    assert_eq!(fs::read(&installed_notice).unwrap(), corrupt);
    assert!(fs::read_dir(&install_root).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".archive-stage-")
    }));

    let conflict = retire_archive();
    assert!(!conflict.status.success());
    assert_eq!(fs::read(&installed_notice).unwrap(), corrupt);
    fs::set_permissions(&installed_notice, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&installed_notice, &dependency_notices).unwrap();
    fs::set_permissions(&installed_notice, fs::Permissions::from_mode(0o400)).unwrap();

    fs::write(&current, format!("{}\n", value.build)).unwrap();
    assert!(!retire_archive().status.success());
    assert!(destination.is_dir());
    fs::write(&current, b"previous-build\n").unwrap();
    assert_eq!(retire_outcome(), "removed");
    assert!(!destination.exists());
    assert!(
        install_root
            .join(format!(".use-{}.lock", value.build))
            .is_file()
    );

    assert_eq!(install_outcome(), "installed");
    let pending = install_root.join(format!(".engine-retired-{}", value.build));
    fs::rename(&destination, &pending).unwrap();
    fs::remove_file(pending.join("skills/fixture/SKILL.md")).unwrap();
    fs::remove_file(pending.join("archive.sig")).unwrap();
    let unexpected = pending.join("unverified");
    fs::write(&unexpected, b"preserve").unwrap();
    assert!(!retire_archive().status.success());
    assert!(unexpected.is_file());
    fs::remove_file(unexpected).unwrap();
    assert_eq!(retire_outcome(), "removed");
    assert!(!pending.exists());
    assert_eq!(retire_outcome(), "alreadyAbsent");
    assert_eq!(fs::read(&current).unwrap(), b"previous-build\n");

    // Exercise discovery with an archive beside ordinary binary installations.
    for build in ["previous-build", "raw-unused", "raw-pin"] {
        let raw = build.as_bytes();
        let manifest = EngineReleaseManifest {
            build: build.into(),
            binary_size: raw.len() as u64,
            binary_sha256: cate_foundation::sha256_hex(raw),
            ..value.clone()
        };
        let manifest = serde_json::to_vec(&manifest).unwrap();
        let signature = key
            .sign(&engine_release_signing_message(&manifest).unwrap())
            .unwrap();
        cate_foundation::VerifiedEngineRelease::verify(
            &manifest,
            &signature,
            key.public_key(),
            build,
            &value.target,
        )
        .unwrap()
        .install(&install_root, raw)
        .unwrap();
    }
    assert_eq!(install_outcome(), "installed");
    let empty_cache = root.join("empty archive cache");
    prepare_private_directory(&empty_cache).unwrap();
    let prune = |cache: &Path, pin_archive: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
        command
            .arg("prune-engine-releases")
            .arg("--install-root")
            .arg(&install_root)
            .arg("--public-key")
            .arg(&public_key)
            .arg("--target")
            .arg(&value.target)
            .arg("--current")
            .arg("previous-build")
            .arg("--pin")
            .arg("raw-pin")
            .arg("--archive-root")
            .arg(cache);
        if pin_archive {
            command.arg("--pin").arg(&value.build);
        }
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let pinned = prune(&output, true);
    assert_eq!(pinned["removed"], serde_json::json!(["raw-unused"]));
    assert_eq!(pinned["unverified"], serde_json::json!([]));
    assert!(destination.is_dir());
    assert_eq!(
        prune(&empty_cache, false)["unverified"],
        serde_json::json!([value.build])
    );

    fs::write(&archive_signature_path, [0; 64]).unwrap();
    assert_eq!(
        prune(&output, false)["unverified"],
        serde_json::json!([value.build])
    );
    assert!(destination.is_dir());
    sign_manifest(&header_bytes);
    let lease = installed.acquire_use().unwrap();
    assert_eq!(
        prune(&output, false)["inUse"],
        serde_json::json!([value.build])
    );
    assert!(destination.is_dir());
    drop(lease);
    assert_eq!(
        prune(&output, false)["removed"],
        serde_json::json!([value.build])
    );
    assert!(!destination.exists());

    assert_eq!(install_outcome(), "installed");
    fs::rename(&destination, &pending).unwrap();
    fs::remove_file(pending.join("manifest.json")).unwrap();
    fs::remove_file(pending.join("archive.json")).unwrap();
    fs::remove_file(pending.join("archive.sig")).unwrap();
    assert_eq!(
        prune(&output, false)["removed"],
        serde_json::json!([value.build])
    );
    assert!(!pending.exists());
    assert!(install_root.join("previous-build/cate-engine").is_file());
    assert!(install_root.join("raw-pin/cate-engine").is_file());

    let mut altered = fs::OpenOptions::new().append(true).open(&path).unwrap();
    altered.write_all(b"trailing input").unwrap();
    reject_verification(
        verify_archive(&value.build),
        "archive integrity check failed",
    );
    let (size, digest) = cate_foundation::sha256_reader(fs::File::open(&path).unwrap()).unwrap();
    let mut changed = header.clone();
    changed["archiveSize"] = size.into();
    changed["archiveSha256"] = cate_foundation::sha256_hex_digest(digest).into();
    sign_manifest(&serde_json::to_vec(&changed).unwrap());
    reject_verification(verify_archive(&value.build), "archive has trailing data");

    // Pack the real checkout assets as well as the synthetic failure cases.
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let checkout_output = root.join("checkout archives");
    prepare_private_directory(&checkout_output).unwrap();
    let result = archive_with_catalog(&checkout_output, &cli, checkout);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let checkout_archive = checkout_output.join(format!("{}-{}", value.build, value.target));
    let input = fs::read(checkout_archive.join("archive.signing-input")).unwrap();
    fs::write(
        checkout_archive.join("archive.sig"),
        key.sign(&input).unwrap(),
    )
    .unwrap();
    let installed = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("install-engine-archive")
        .arg("--assets")
        .arg(&checkout_archive)
        .arg("--public-key")
        .arg(&public_key)
        .arg("--install-root")
        .arg(&install_root)
        .arg("--build")
        .arg(&value.build)
        .arg("--target")
        .arg(&value.target)
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    for (member, asset) in [
        (
            "skills/cate-cli/SKILL.md",
            "assets/skills/cate-cli/SKILL.md",
        ),
        (
            "skills/cate-cli/references/agents.md",
            "assets/skills/cate-cli/references/agents.md",
        ),
        (
            "skills/cate-cli/references/browser.md",
            "assets/skills/cate-cli/references/browser.md",
        ),
        (
            "licenses/cate-cli-MIT.txt",
            "assets/licenses/cate-cli-MIT.txt",
        ),
    ] {
        assert_eq!(
            fs::read(destination.join(member)).unwrap(),
            fs::read(checkout.join(asset)).unwrap()
        );
    }
}
