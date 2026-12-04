#![cfg(unix)]

use cate_desktop::{MachineBootstrap, MachineInstallOutcome, install_machine_engine};
use cate_foundation::{
    EngineInstallError, EngineReleaseManifest, SigningKey, VerifiedEngineRelease,
    engine_release_signing_message, sha256_hex,
};
use cate_protocol::{MachineInstallStatus, VersionInfo};
use cate_test_support::TestRun;
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, time::Instant};

fn target() -> MachineTarget {
    MachineTarget::Ssh(SshTarget {
        destination: "u@box".into(),
        port: 2222.try_into().ok(),
        identity_file: None,
        jump: None,
    })
}

fn local_ssh(run: &TestRun) -> PathBuf {
    let path = run.root().join("private-ssh");
    fs::create_dir(run.root().join("home")).unwrap();
    fs::write(
        &path,
        r#"#!/bin/sh
set -eu
[ "$#" -eq 6 ] && [ "$1" = -T ] && [ "$2" = -p ] && [ "$3" = 2222 ] && [ "$4" = -- ] && [ "$5" = u@box ]
basedir=${0%/*}
printf '%s\n' "$1" "$2" "$3" "$4" "$5" > "$basedir/arguments"
printf '%s' "$6" > "$basedir/command"
if [ -f "$basedir/check-probe-stdin" ]; then /bin/cat > "$basedir/probe-stdin"; fi
exec /usr/bin/env -i PATH=/usr/bin:/bin HOME="$basedir/home" /bin/sh -c "$6"
"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn assert_ssh_arguments(run: &TestRun) -> String {
    assert_eq!(
        fs::read_to_string(run.root().join("arguments")).unwrap(),
        "-T\n-p\n2222\n--\nu@box\n"
    );
    fs::read_to_string(run.root().join("command")).unwrap()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(8)
}

#[tokio::test]
async fn the_native_machine_probe_executes_its_script_through_the_private_ssh_launcher() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let launcher = local_ssh(&run);
    fs::write(run.root().join("check-probe-stdin"), b"").unwrap();
    let probe = MachineBootstrap {
        target: target(),
        launcher,
        askpass: None,
    };
    let observed = probe.probe(deadline()).await.unwrap();
    assert_eq!(Path::new(&observed.home), run.root().join("home"));
    assert!(observed.target.is_some());
    let command = assert_ssh_arguments(&run);
    assert!(command.starts_with("exec '/bin/sh' '-c' '"));
    assert!(command.contains("uname -s"));
    assert!(command.contains("uname -m"));
    assert!(fs::read(run.root().join("probe-stdin")).unwrap().is_empty());
}

const PAYLOAD: &[u8] = b"payload bytes";

fn release() -> (VerifiedEngineRelease, VersionInfo) {
    let mut version = VersionInfo::default();
    let build = version.build.as_mut().unwrap();
    build.id = Some("phase2-machine-transfer".into());
    let manifest = EngineReleaseManifest {
        format: 1,
        build: build.id.clone().unwrap(),
        version: version.product.clone(),
        compatibility: version.compatibility,
        target: build.target.clone(),
        binary_size: PAYLOAD.len() as u64,
        binary_sha256: sha256_hex(PAYLOAD),
    };
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let (key, _) = SigningKey::generate().unwrap();
    let signature = key
        .sign(&engine_release_signing_message(&bytes).unwrap())
        .unwrap();
    let release = VerifiedEngineRelease::verify(
        &bytes,
        &signature,
        key.public_key(),
        &manifest.build,
        &manifest.target,
    )
    .unwrap();
    (release, version)
}

fn receiver(run: &TestRun, release: &VerifiedEngineRelease, version: VersionInfo) -> Command {
    let launcher = local_ssh(run);
    let (manifest, signature) = release.signed_bytes();
    let header_size = (4 + manifest.len() + signature.len()).to_string();
    let upload = serde_json::to_string(&MachineInstallStatus::Upload).unwrap();
    let ready = serde_json::to_string(&MachineInstallStatus::Ready { version }).unwrap();
    let body = r#"set -eu
printf '%s\n' "$$" > "$HOME/receiver-pid"
/bin/dd bs=1 count="$1" of="$HOME/header" 2>/dev/null
printf '%s\n' "$2"
/bin/cat > "$HOME/payload"
printf '%s\n' "$3""#;
    let native = target()
        .command(
            &launcher,
            "/bin/sh",
            &[
                "-c",
                body,
                "fixture-receiver",
                &header_size,
                &upload,
                &ready,
            ],
        )
        .unwrap();
    Command::from(native)
}

#[tokio::test]
async fn signed_file_bytes_stream_separately_from_the_ssh_shell_script() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (release, version) = release();
    let mut command = receiver(&run, &release, version);
    let source = run.root().join("source");
    fs::write(&source, PAYLOAD).unwrap();
    let outcome = install_machine_engine(&mut command, &release, &source, deadline())
        .await
        .unwrap();
    assert_eq!(outcome, MachineInstallOutcome::Uploaded);
    let remote = assert_ssh_arguments(&run);
    assert!(remote.starts_with("exec '/bin/sh' '-c' '"));
    assert!(remote.contains("/bin/cat"));
    assert!(!remote.contains("payload bytes"));
    assert_eq!(fs::read(run.root().join("home/payload")).unwrap(), PAYLOAD);
    let (manifest, signature) = release.signed_bytes();
    let header = fs::read(run.root().join("home/header")).unwrap();
    assert_eq!(header[..4], (manifest.len() as u32).to_be_bytes());
    assert_eq!(&header[4..4 + manifest.len()], manifest);
    assert_eq!(&header[4 + manifest.len()..], signature);
}

#[tokio::test]
async fn a_missing_machine_upload_retires_its_exact_local_ssh_child() {
    let run = TestRun::new_in(Path::new("/tmp")).unwrap();
    let (release, version) = release();
    let mut command = receiver(&run, &release, version);
    let missing = run.root().join("gone.tgz");
    let error = install_machine_engine(&mut command, &release, &missing, deadline())
        .await
        .unwrap_err();
    assert!(
        matches!(
            error.get_ref().and_then(|source| source.downcast_ref::<EngineInstallError>()),
            Some(EngineInstallError::Io(cause)) if cause.kind() == io::ErrorKind::NotFound
        ),
        "{error:?}"
    );
    assert!(assert_ssh_arguments(&run).starts_with("exec '/bin/sh' '-c' '"));
    let pid = fs::read_to_string(run.root().join("home/receiver-pid")).unwrap();
    let pid = rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
    assert_eq!(
        rustix::process::test_kill_process(pid),
        Err(rustix::io::Errno::SRCH)
    );
    assert!(
        fs::read(run.root().join("home/payload"))
            .unwrap()
            .is_empty()
    );
}
