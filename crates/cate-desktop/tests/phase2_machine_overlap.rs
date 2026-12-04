#![cfg(unix)]

use cate_desktop::{MachineBootstrap, MachineInstallOutcome};
use cate_foundation::{
    EngineReleaseManifest, SigningKey, VerifiedEngineRelease, engine_release_signing_message,
    sha256_hex_digest, sha256_reader,
};
use cate_protocol::VersionInfo;
use cate_test_support::TestRun;
use cate_transport::machine::{MachineTarget, SshTarget};
use rustix::{
    io::Errno,
    process::{Pid, test_kill_process},
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

struct InstallFixture {
    run: TestRun,
    engine: PathBuf,
    release: VerifiedEngineRelease,
    key: [u8; 44],
}

impl InstallFixture {
    fn new() -> Self {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        for directory in ["home", "calls", "bin"] {
            fs::create_dir(run.root().join(directory)).unwrap();
        }
        let engine = PathBuf::from(
            std::env::var_os("CATE_TEST_ENGINE").expect("inject identified engine fixture"),
        );
        let output = Command::new(&engine)
            .args(["version", "--json"])
            .env_clear()
            .current_dir(run.root())
            .output()
            .unwrap();
        assert!(output.status.success());
        let version: VersionInfo = serde_json::from_slice(&output.stdout).unwrap();
        let build = version.build.unwrap();
        let (size, digest) = sha256_reader(fs::File::open(&engine).unwrap()).unwrap();
        let manifest = EngineReleaseManifest {
            format: 1,
            version: version.product,
            compatibility: version.compatibility,
            build: build.id.expect("fixture engine needs a build ID"),
            target: build.target,
            binary_size: size,
            binary_sha256: sha256_hex_digest(digest),
        };
        let (signer, _) = SigningKey::generate().unwrap();
        let key = *signer.public_key();
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let signature = signer
            .sign(&engine_release_signing_message(&bytes).unwrap())
            .unwrap();
        let release = VerifiedEngineRelease::verify(
            &bytes,
            &signature,
            &key,
            &manifest.build,
            &manifest.target,
        )
        .unwrap();

        // The real install shell invokes head to read its upload. Hold that
        // read until both independent requests have asked for the file.
        executable(
            &run.root().join("bin/head"),
            r#"#!/bin/sh
set -eu
printf 'waiting\n' > "$CATE_UPLOAD_MARKER"
while [ ! -f "$CATE_UPLOAD_RELEASE" ]; do
    [ -f "$CATE_UPLOAD_MARKER" ] || exit 1
    /bin/sleep 0.02
done
exec /usr/bin/head "$@"
"#,
        );
        Self {
            run,
            engine,
            release,
            key,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.run.root().join("calls").join(name)
    }

    fn install_root(&self) -> PathBuf {
        self.run.root().join("home/runtime")
    }

    fn start(
        &self,
        name: &str,
    ) -> tokio::task::JoinHandle<io::Result<(String, MachineInstallOutcome)>> {
        let launcher = self.run.root().join(name);
        executable(
            &launcher,
            r#"#!/bin/sh
set -eu
[ "$#" -eq 4 ] && [ "$1" = -T ] && [ "$2" = -- ] && [ "$3" = fixture-box ]
base=${0%/*}
name=${0##*/}
case "$4" in
    *"uname -s"*'abi='*)
        printf '%s\n' "$$" > "$base/calls/$name.probe-pid.tmp"
        /bin/mv "$base/calls/$name.probe-pid.tmp" "$base/calls/$name.probe-pid"
        if [ -f "$base/calls/hold-probes" ]; then
            while [ ! -f "$base/calls/$name.probe-release" ]; do
                [ -f "$base/calls/hold-probes" ] || exit 1
                /bin/sleep 0.02
            done
        fi
        ;;
esac
exec /usr/bin/env -i PATH="$base/bin:/usr/bin:/bin" HOME="$base/home" \
    CATE_UPLOAD_MARKER="$base/calls/$name.upload" \
    CATE_UPLOAD_RELEASE="$base/calls/$name.upload-release" /bin/sh -c "$4"
"#,
        );
        let machine = MachineBootstrap {
            target: MachineTarget::Ssh(SshTarget {
                destination: "fixture-box".into(),
                port: None,
                identity_file: None,
                jump: None,
            }),
            launcher,
            askpass: None,
        };
        let root = self.install_root();
        let release = self.release.clone();
        let engine = self.engine.clone();
        let key = self.key;
        tokio::spawn(async move {
            machine
                .install(
                    root.to_str().unwrap(),
                    &release,
                    &key,
                    &engine,
                    Instant::now() + Duration::from_secs(30),
                )
                .await
        })
    }

    async fn wait_for(&self, name: &str) -> String {
        let path = self.path(name);
        timeout(Duration::from_secs(8), async {
            loop {
                match fs::read_to_string(&path) {
                    Ok(text) if !text.is_empty() => return text,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => panic!("{}: {error}", path.display()),
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect(name)
    }

    fn release(&self, name: &str) {
        fs::write(self.path(name), b"").unwrap();
    }
}

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

async fn process_gone(pid: Pid) {
    timeout(Duration::from_secs(3), async {
        while test_kill_process(pid).is_ok() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(test_kill_process(pid), Err(Errno::SRCH));
}

#[tokio::test]
#[ignore = "gap: ssh-machine-overlapping-install-sharing"]
async fn simultaneous_workspaces_share_one_actual_signed_machine_upload() {
    let fixture = InstallFixture::new();
    let first = fixture.start("first");
    fixture.wait_for("first.upload").await;
    let second = fixture.start("second");
    let duplicate = timeout(Duration::from_secs(2), fixture.wait_for("second.upload"))
        .await
        .is_ok();

    // Finish the first publication before a second receiver can publish
    // an independently requested upload to the same build path.
    fixture.release("first.upload-release");
    let first = first.await.unwrap().unwrap();
    fixture.release("second.upload-release");
    let second = second.await.unwrap().unwrap();
    let later = fixture.start("later").await.unwrap().unwrap();
    assert_eq!(first.0, second.0);
    assert_eq!(later, (first.0.clone(), MachineInstallOutcome::Reused));
    assert!(Path::new(&later.0).is_file());
    assert!(
        !duplicate,
        "two native SSH receivers requested the same signed file"
    );
    assert_eq!(first, second);
}

#[tokio::test]
async fn cancellation_of_one_native_machine_request_leaves_an_independent_request_running() {
    let fixture = InstallFixture::new();
    fixture.release("hold-probes");
    let dialog = fixture.start("dialog");
    let connecting = fixture.start("connecting");
    let dialog_pid = Pid::from_raw(
        fixture
            .wait_for("dialog.probe-pid")
            .await
            .trim()
            .parse()
            .unwrap(),
    )
    .unwrap();
    let connecting_pid = Pid::from_raw(
        fixture
            .wait_for("connecting.probe-pid")
            .await
            .trim()
            .parse()
            .unwrap(),
    )
    .unwrap();

    dialog.abort();
    assert!(dialog.await.unwrap_err().is_cancelled());
    process_gone(dialog_pid).await;
    assert!(test_kill_process(connecting_pid).is_ok());
    fixture.release("connecting.probe-release");
    fixture.release("connecting.upload-release");
    let connected = connecting.await.unwrap().unwrap();
    assert_eq!(connected.1, MachineInstallOutcome::Uploaded);
    assert!(Path::new(&connected.0).is_file());

    let alone = fixture.start("alone");
    let alone_pid = Pid::from_raw(
        fixture
            .wait_for("alone.probe-pid")
            .await
            .trim()
            .parse()
            .unwrap(),
    )
    .unwrap();
    alone.abort();
    assert!(alone.await.unwrap_err().is_cancelled());
    process_gone(alone_pid).await;
    assert_ne!(alone_pid, dialog_pid);

    assert_ne!(dialog_pid, connecting_pid);
}
