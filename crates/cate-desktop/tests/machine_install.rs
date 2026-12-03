#![cfg(unix)]

use cate_desktop::install_machine_engine;
use cate_foundation::{
    EngineReleaseManifest, SigningKey, VerifiedEngineRelease, engine_release_signing_message,
    sha256_hex,
};
use cate_protocol::{BuildInfo, MachineInstallStatus, VersionInfo};
use cate_test_support::TestRun;
use std::{io, path::Path, time::Duration};
use tokio::{
    process::Command,
    time::{Instant, timeout},
};

fn release() -> (VerifiedEngineRelease, VersionInfo) {
    let version = VersionInfo {
        build: Some(Box::new(BuildInfo {
            id: Some("machine-transfer".into()),
            ..Default::default()
        })),
        ..VersionInfo::default()
    };
    let build = version.build.as_ref().unwrap();
    let manifest = EngineReleaseManifest {
        format: 1,
        build: build.id.clone().unwrap(),
        version: version.product.clone(),
        compatibility: version.compatibility,
        target: build.target.clone(),
        binary_size: 1,
        binary_sha256: sha256_hex(b"x"),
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

fn script(release: &VerifiedEngineRelease, body: &str) -> Command {
    let (manifest, signature) = release.signed_bytes();
    let mut command = Command::new("/bin/sh");
    command
        .env_clear()
        .args(["-c", body, "installer"])
        .arg((4 + manifest.len() + signature.len()).to_string());
    command
}

#[tokio::test]
async fn installer_rejects_the_wrong_build_trailing_stdout_and_a_failed_command() {
    let (release, requested) = release();
    let mut wrong = requested.clone();
    wrong.build.as_mut().unwrap().id = Some("other-build".into());
    for (version, extra, exit, kind) in [
        (wrong, "", "0", io::ErrorKind::InvalidData),
        (requested.clone(), "extra", "0", io::ErrorKind::InvalidData),
        (requested, "", "1", io::ErrorKind::Other),
    ] {
        let ready = serde_json::to_string(&MachineInstallStatus::Ready { version }).unwrap();
        let mut command = script(
            &release,
            r#"/bin/dd bs=1 count="$1" >/dev/null 2>&1 && printf '%s\n%s' "$2" "$3"; exit "$4""#,
        );
        command.args([&ready, extra, exit]);
        let failure = install_machine_engine(
            &mut command,
            &release,
            Path::new("unused-on-reuse"),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(failure.kind(), kind, "{failure}");
    }
}

#[tokio::test]
async fn cancelling_a_waiting_machine_install_reaps_its_exact_command() {
    let (release, _) = release();
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let started = fixture.root().join("installer-pid");
    let mut command = script(
        &release,
        r#"/bin/dd bs=1 count="$1" >/dev/null 2>&1 && printf '%s\n' "$$" >"$2" && exec /bin/sleep 60"#,
    );
    command.arg(&started);
    let worker = tokio::spawn(async move {
        install_machine_engine(
            &mut command,
            &release,
            Path::new("unused-before-upload"),
            Instant::now() + Duration::from_secs(10),
        )
        .await
    });
    let pid = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(text) = tokio::fs::read_to_string(&started).await
                && let Ok(pid) = text.trim().parse()
            {
                break rustix::process::Pid::from_raw(pid).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    timeout(Duration::from_secs(5), async {
        while rustix::process::test_kill_process(pid).is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        rustix::process::test_kill_process(pid),
        Err(rustix::io::Errno::SRCH)
    );
}
