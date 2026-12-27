#![cfg(unix)]

use cate_desktop::{MachineBootstrap, MachineFolderBrowser, MachineInstallOutcome};
use cate_foundation::{
    EngineInstallError, EngineReleaseManifest, SigningKey, VerifiedEngineRelease,
    engine_release_signing_message, sha256_hex_digest, sha256_reader,
};
use cate_protocol::{EngineMetadataError, VersionInfo};
use cate_test_support::TestRun;
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::Instant;

fn local_sh_launcher(fixture: &TestRun) -> (MachineBootstrap, PathBuf) {
    let home = fixture.root().join("machine home");
    fs::create_dir(&home).unwrap();
    let launcher = fixture.root().join("private ssh launcher");
    fs::write(
        &launcher,
        r#"#!/bin/sh
set -eu
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = ssh-fixture ] || exit 2
base=${0%/*}
case "$4" in
    "exec '/bin/sh' '-c' "*|"exec '$base/fixture engine' 'machine-folder'"*) ;;
    *) exit 3 ;;
esac
if [ -f "$base/with-banner" ]; then printf 'fixture login banner\n'; fi
exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="$base/machine home" /bin/sh -c "$4"
"#,
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    (
        MachineBootstrap {
            target: MachineTarget::Ssh(SshTarget {
                destination: "ssh-fixture".into(),
                port: None,
                identity_file: None,
                jump: None,
            }),
            launcher,
            askpass: None,
        },
        home,
    )
}

fn signed_release(manifest: &EngineReleaseManifest, signer: &SigningKey) -> VerifiedEngineRelease {
    let bytes = serde_json::to_vec(manifest).unwrap();
    let signature = signer
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    VerifiedEngineRelease::verify(
        &bytes,
        &signature,
        signer.public_key(),
        &manifest.build,
        &manifest.target,
    )
    .unwrap()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

fn assert_missing_source(error: &io::Error) {
    assert!(
        matches!(
            error.get_ref().and_then(|source| source.downcast_ref::<EngineInstallError>()),
            Some(EngineInstallError::Io(cause)) if cause.kind() == io::ErrorKind::NotFound
        ),
        "the selected build needs its unavailable local upload: {error:?}"
    );
}

#[tokio::test]
async fn the_private_machine_distinguishes_an_absent_build_from_exact_signed_reuse() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (machine, home) = local_sh_launcher(&fixture);
    let engine = std::env::var_os("CATE_TEST_ENGINE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_cate-engine")));
    let output = Command::new(&engine)
        .args(["version", "--json"])
        .env_clear()
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(output.status.success());
    let version: VersionInfo = serde_json::from_slice(&output.stdout).unwrap();
    let build = version.build.unwrap();
    let tag = build.id.expect("the fixture engine needs CATE_BUILD_ID");
    let (binary_size, digest) = sha256_reader(fs::File::open(&engine).unwrap()).unwrap();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: tag.clone(),
        version: version.product,
        compatibility: version.compatibility,
        target: build.target.clone(),
        binary_size,
        binary_sha256: sha256_hex_digest(digest),
    };
    let (signer, _) = SigningKey::generate().unwrap();
    let exact = signed_release(&manifest, &signer);

    let host = machine.probe(deadline()).await.unwrap();
    assert_eq!(Path::new(&host.home), home);
    assert_eq!(host.system.split_whitespace().count(), 1);
    assert_eq!(host.architecture.split_whitespace().count(), 1);
    assert_eq!(host.target.as_deref(), Some(build.target.as_str()));
    let install = home.join(".cate/runtime");
    let root = install.to_str().unwrap();
    let unavailable = fixture.root().join("unavailable engine");
    assert!(!install.exists());
    let absent = machine
        .install(root, &exact, signer.public_key(), &unavailable, deadline())
        .await
        .unwrap_err();
    assert_missing_source(&absent);
    assert!(fs::read_dir(&install).unwrap().next().is_none());

    let other = if tag == "unused-machine-probe" {
        "another-machine-probe"
    } else {
        "unused-machine-probe"
    };
    let requested = signed_release(
        &EngineReleaseManifest {
            build: other.into(),
            ..manifest
        },
        &signer,
    );
    let stale = machine
        .install(root, &requested, signer.public_key(), &engine, deadline())
        .await
        .unwrap_err();
    assert_eq!(
        stale
            .get_ref()
            .and_then(|source| source.downcast_ref::<EngineMetadataError>()),
        Some(&EngineMetadataError::Mismatch),
    );
    assert!(fs::read_dir(&install).unwrap().next().is_none());

    let (installed, outcome) = machine
        .install(root, &exact, signer.public_key(), &engine, deadline())
        .await
        .unwrap();
    assert_eq!(outcome, MachineInstallOutcome::Uploaded);
    assert_eq!(
        Path::new(&installed),
        install.join(&tag).join("cate-engine")
    );
    let reused = machine
        .install(root, &exact, signer.public_key(), &unavailable, deadline())
        .await
        .unwrap();
    assert_eq!(reused, (installed.clone(), MachineInstallOutcome::Reused));

    let different = machine
        .install(
            root,
            &requested,
            signer.public_key(),
            &unavailable,
            deadline(),
        )
        .await
        .unwrap_err();
    assert_missing_source(&different);
    assert!(!install.join(other).exists());
    assert!(Path::new(&installed).is_file());
    let directories: Vec<_> = fs::read_dir(&install)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(directories, [std::ffi::OsString::from(tag)]);
    println!(
        "the absent build requested a transfer, the exact signed build was reused without one, and another build could not reuse it"
    );
}

#[tokio::test]
async fn ssh_folder_picker_lists_and_creates_paths_under_the_remote_home() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (machine, home) = local_sh_launcher(&fixture);
    let home = home.canonicalize().unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_cate-engine")));
    let remote_engine = fixture.root().join("fixture engine");
    symlink(engine, &remote_engine).unwrap();
    let browser = MachineFolderBrowser {
        target: machine.target,
        launcher: machine.launcher,
        bootstrap: remote_engine.to_str().unwrap().into(),
        askpass: None,
        data_root: fixture.root().join("data").to_str().unwrap().into(),
        install_root: None,
        declaration: cate_protocol::ClientDeclaration {
            kind: Default::default(),
            public_key: vec![5],
            name: "folder picker".into(),
            features: vec![],
        },
    };
    for folder in ["b", "a dir", ".hidden"] {
        fs::create_dir(home.join(folder)).unwrap();
    }
    fs::write(home.join("file"), b"").unwrap();

    let listing = browser.list(None, deadline()).await.unwrap();
    assert_eq!(Path::new(&listing.path), home);
    assert_eq!(listing.folders, ["a dir", "b", ".hidden"]);
    assert!(!listing.incomplete);
    let nested = browser.list(Some("~/b"), deadline()).await.unwrap();
    assert_eq!(Path::new(&nested.path), home.join("b"));
    let error = browser.list(Some("nope"), deadline()).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);

    let path = "projects/it's new";
    let created = browser.create(path, deadline()).await.unwrap();
    assert_eq!(Path::new(&created), home.join(path));
    assert!(home.join(path).is_dir());
}

#[tokio::test]
async fn the_native_machine_probe_reports_the_same_platform_after_a_login_banner() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (machine, home) = local_sh_launcher(&fixture);
    let clean = machine.probe(deadline()).await.unwrap();
    assert_eq!(Path::new(&clean.home), home);
    assert!(
        clean.target.is_some(),
        "unsupported probe fixture: {clean:?}"
    );
    fs::write(fixture.root().join("with-banner"), b"").unwrap();
    let prefixed = machine.probe(deadline()).await.unwrap();
    assert_eq!(
        prefixed, clean,
        "an ordinary SSH login banner must not change probe platform selection"
    );
}
