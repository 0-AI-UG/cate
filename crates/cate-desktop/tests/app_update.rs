#![cfg(target_os = "macos")]

//! An installed app as a person has it: dragged into a folder that is not
//! private, updated over HTTPS from one signed feed.

use cate_desktop::{DesktopAppUpdateConfig, DesktopAppUpdateState, DesktopAppUpdates};
use cate_foundation::{
    EngineReleaseChannel, SigningKey, macos_app_update as updater, managed_app_exchange,
    managed_app_launch, prepare_private_directory,
};
use cate_test_support::{FixtureProcess, TestRun};
use flate2::{Compression, write::GzEncoder};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::timeout;

const EXECUTABLE: &str = "Contents/MacOS/cate-desktop";

#[cfg(feature = "e2e")]
#[path = "app_update/dialog.rs"]
mod dialog;

#[path = "app_update/phase2_auto_updater.rs"]
mod phase2_auto_updater;

#[path = "app_update/published.rs"]
mod published;

#[tokio::test]
async fn signed_update_retries_while_running_and_activates_once_after_handoff() {
    let layout = Layout::new().await;
    let previous = layout.install("1.0.0", PREVIOUS);
    // Two releases lie between the installed app and the newest one.
    let candidate = layout.publish("3.0.0", CANDIDATE);
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    let running = layout.launch_lease();

    let archive = fs::read(layout.origin.root.join("candidate.tar.gz")).unwrap();
    fs::write(
        layout.origin.root.join("candidate.tar.gz"),
        b"truncated download",
    )
    .unwrap();
    let error = updates.step().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("length differs from its signed size"),
        "{error}"
    );
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(!layout.staged().exists());

    fs::write(layout.origin.root.join("candidate.tar.gz"), archive).unwrap();
    assert!(updates.check_now());
    updates.step().await.unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert_eq!(code_hash(&layout.app), previous);
    assert_eq!(code_hash(&layout.staged()), candidate);
    assert_no_quarantine(&layout.staged());
    assert!(
        matches!(managed_app_exchange(&layout.state), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    // The folder of the app sees nothing but the app.
    assert_eq!(names(&layout.applications), ["Cate Beta.app"]);

    // Anything else in the staged place is replaced by the verified release.
    fs::remove_dir_all(layout.staged()).unwrap();
    assert!(updates.verify_restart().is_err());
    let substitute = signed_app(&layout.staged(), "3.0.0", "int main(void) { return 43; }");
    assert_ne!(substitute, candidate);
    assert!(updates.verify_restart().is_err());
    assert!(updates.retry_ready_stage().await.unwrap());
    assert_eq!(code_hash(&layout.staged()), candidate);
    assert!(updates.verify_restart().unwrap());

    let restart = updates.take_restart().unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::HandedOff);
    assert!(!updates.verify_restart().unwrap());
    assert!(!updates.retry_ready_stage().await.unwrap());
    assert!(updates.take_restart().is_none());
    drop(running);
    let activated = layout.activate(restart).await;
    assert_eq!(activated.phase, updater::Phase::Accepted);
    assert_eq!(code_hash(&layout.app), candidate);
    assert_eq!(code_hash(&layout.staged()), previous);
    assert!(!updater::Installation::was_restored(&layout.app, &layout.state).unwrap());
    layout.wait_for("candidate-runs", b"run\n").await;
    layout.stop_candidate().await;
    assert_eq!(names(&layout.applications), ["Cate Beta.app"]);

    // The new version does not offer itself again, and removes the old one.
    let mut restarted = layout.controller(EngineReleaseChannel::Beta);
    let repeated = restarted.step().await.unwrap_err();
    assert!(
        repeated.to_string().contains("already completed"),
        "{repeated}"
    );
    assert!(restarted.take_restart().is_none());
    assert!(!layout.staged().exists());
    assert_eq!(code_hash(&layout.app), candidate);

    // The next release goes the same way.
    fs::remove_file(layout.data.join("candidate-runs")).unwrap();
    let next = layout.publish("3.1.0", NEXT);
    assert!(restarted.check_now());
    restarted.step().await.unwrap();
    let activated = layout.activate(restarted.take_restart().unwrap()).await;
    assert_eq!(activated.phase, updater::Phase::Accepted);
    assert_eq!(code_hash(&layout.app), next);
    assert_eq!(code_hash(&layout.staged()), candidate);
    layout.wait_for("candidate-runs", b"run\n").await;
    layout.stop_candidate().await;
}

#[tokio::test]
async fn a_new_version_that_does_not_start_is_replaced_by_the_previous_one() {
    for (source, expected) in [
        ("int main(void) { return 79; }", "early eof"),
        (MALFORMED, "app did not confirm startup readiness"),
        (PARTIAL, "app readiness deadline"),
    ] {
        let layout = Layout::new().await;
        let previous = layout.install("1.0.0", PREVIOUS);
        let candidate = layout.publish("1.1.0", source);
        let mut updates = layout.controller(EngineReleaseChannel::Beta);
        updates.step().await.unwrap();
        let outcome = layout.activate(updates.take_restart().unwrap()).await;
        assert_eq!(outcome.phase, updater::Phase::Restored);
        let outcome = serde_json::to_value(outcome).unwrap();
        assert_eq!(outcome["previousRelaunched"], true);
        let error = outcome["startupError"].as_str().unwrap();
        assert!(error.contains(expected), "{error}");
        layout.wait_for("previous-relaunched", b"previous\n").await;
        assert_eq!(code_hash(&layout.app), previous);
        assert_eq!(code_hash(&layout.staged()), candidate);
        assert!(updater::Installation::was_restored(&layout.app, &layout.state).unwrap());

        // The same release is not offered again, a newer one is.
        let mut resumed = layout.controller(EngineReleaseChannel::Beta);
        let repeated = resumed.step().await.unwrap_err();
        assert!(
            repeated.to_string().contains("already completed"),
            "{repeated}"
        );
        let fixed = layout.publish("1.2.0", CANDIDATE);
        assert!(resumed.check_now());
        resumed.step().await.unwrap();
        assert_eq!(code_hash(&layout.staged()), fixed);
        let outcome = layout.activate(resumed.take_restart().unwrap()).await;
        assert_eq!(outcome.phase, updater::Phase::Accepted);
        assert_eq!(code_hash(&layout.app), fixed);
        layout.wait_for("candidate-runs", b"run\n").await;
        layout.stop_candidate().await;
    }
}

/// A person's Mac: an `Applications` folder every administrator may write,
/// and the app's own private data folder.
struct Layout {
    origin: Origin,
    root: PathBuf,
    applications: PathBuf,
    app: PathBuf,
    data: PathBuf,
    state: PathBuf,
    engines: PathBuf,
    release_key: PathBuf,
    feed_key: PathBuf,
    signer: SigningKey,
    _fixture: TestRun,
}

impl Layout {
    async fn new() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let origin_root = root.join("origin");
        let applications = root.join("Applications");
        let data = root.join("data");
        let engines = root.join("engines");
        for directory in [&origin_root, &data, &engines] {
            prepare_private_directory(directory).unwrap();
        }
        fs::create_dir(&applications).unwrap();
        fs::set_permissions(&applications, Permissions::from_mode(0o775)).unwrap();
        let (signer, _) = SigningKey::generate().unwrap();
        let feed_key = root.join("feed-key.spki");
        fs::write(&feed_key, signer.public_key()).unwrap();
        let release_key = root.join("release-key.spki");
        fs::write(&release_key, signer.public_key()).unwrap();
        Self {
            origin: Origin::start(&origin_root).await,
            app: applications.join("Cate Beta.app"),
            applications,
            state: data.join("app-updates"),
            data,
            engines,
            release_key,
            feed_key,
            signer,
            root,
            _fixture: fixture,
        }
    }

    fn staged(&self) -> PathBuf {
        self.state.join("Cate Beta-next.app")
    }

    fn install(&self, version: &str, source: &str) -> String {
        signed_app(&self.app, version, source)
    }

    /// Publish `version` as the newest release, as a build does.
    fn publish(&self, version: &str, source: &str) -> String {
        let bundle = self.root.join(format!("release-{version}/Cate Beta.app"));
        let hash = signed_app(&bundle, version, source);
        let archive = self.origin.root.join("candidate.tar.gz");
        pack(&bundle, &archive);
        let scratch = self.root.join("scratch");
        prepare_private_directory(&scratch).unwrap();
        let feed = updater::prepare(
            &bundle,
            EngineReleaseChannel::Beta,
            &format!("{}/candidate.tar.gz", self.origin.url),
            &archive,
            &scratch,
        )
        .unwrap();
        self.sign(feed.as_bytes());
        hash
    }

    fn sign(&self, feed: &[u8]) {
        fs::write(self.origin.root.join("feed.json"), feed).unwrap();
        fs::write(
            self.origin.root.join("feed.sig"),
            self.signer.sign(&updater::signing_message(feed)).unwrap(),
        )
        .unwrap();
    }

    fn controller(&self, channel: EngineReleaseChannel) -> DesktopAppUpdates {
        DesktopAppUpdates::new(DesktopAppUpdateConfig {
            app: self.app.clone(),
            state: self.state.clone(),
            channel,
            manifest_url: format!("{}/feed.json", self.origin.url),
            signature_url: format!("{}/feed.sig", self.origin.url),
            feed_key: self.feed_key.clone(),
            transfer_executable: self.origin.root.join("transfer"),
            interval: Duration::from_secs(60),
            timeout: Duration::from_secs(30),
        })
        .unwrap()
    }

    fn launch_lease(&self) -> cate_foundation::ManagedAppLease {
        managed_app_launch(&self.app.join(EXECUTABLE), &self.state)
            .unwrap()
            .unwrap()
    }

    async fn activate(&self, restart: cate_desktop::DesktopAppRestart) -> updater::Activation {
        restart
            .activate(&self.data, &self.engines, &self.release_key)
            .await
            .unwrap()
    }

    async fn wait_for(&self, marker: &str, expected: &[u8]) {
        let path = self.data.join(marker);
        timeout(Duration::from_secs(5), async {
            while fs::read(&path).unwrap_or_default() != expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn stop_candidate(&self) {
        fs::write(self.data.join("candidate-stop"), []).unwrap();
        self.wait_for("candidate-exited", b"done\n").await;
        fs::remove_file(self.data.join("candidate-stop")).unwrap();
        fs::remove_file(self.data.join("candidate-exited")).unwrap();
    }
}

const TLS_CERTIFICATE_CONFIG: &str = r#"
[req]
distinguished_name = identity
x509_extensions = extensions
prompt = no
[identity]
CN = Cate private updater fixture
[extensions]
subjectAltName = IP:127.0.0.1
basicConstraints = critical,CA:TRUE
keyUsage = critical,digitalSignature,keyEncipherment,keyCertSign
"#;

const PRIVATE_ORIGIN: &str = r#"
import http.server
import json
import pathlib
import ssl
import sys

root = pathlib.Path(sys.argv[1])
paths = {
    "/feed.json": "feed.json",
    "/feed.sig": "feed.sig",
    "/candidate.tar.gz": "candidate.tar.gz",
}

class FixtureOrigin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        with (root / "requests").open("a") as log:
            log.write(self.path + "\n")
        filename = paths.get(self.path)
        if filename is None or not (root / filename).is_file():
            self.send_error(404)
            return
        body = (root / filename).read_bytes()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass

server = http.server.HTTPServer(("127.0.0.1", 0), FixtureOrigin)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(root / "cert.pem", root / "key.pem")
server.socket = context.wrap_socket(server.socket, server_side=True)
print(json.dumps({"port": server.server_port}), flush=True)
server.serve_forever()
"#;

const TLS_TRANSFER: &str = r#"#!/bin/sh
[ "$1" = --disable ] || exit 64
root="${0%/*}"
endpoint=$(/bin/cat "$root/endpoint")
for final do :; done
case "$final" in
    "$endpoint/feed.json"|"$endpoint/feed.sig"|"$endpoint/candidate.tar.gz") ;;
    *) exit 64 ;;
esac
exec /usr/bin/curl "$@" --cacert "$root/cert.pem"
"#;

struct Origin {
    _child: FixtureProcess,
    root: PathBuf,
    url: String,
}

impl Origin {
    async fn start(root: &Path) -> Self {
        let config = root.join("certificate.cnf");
        fs::write(&config, TLS_CERTIFICATE_CONFIG).unwrap();
        run(Command::new("/usr/bin/openssl")
            .args([
                "req", "-new", "-x509", "-nodes", "-newkey", "rsa:2048", "-days", "1",
            ])
            .arg("-config")
            .arg(config)
            .arg("-keyout")
            .arg(root.join("key.pem"))
            .arg("-out")
            .arg(root.join("cert.pem")));
        let script = root.join("origin.py");
        fs::write(&script, PRIVATE_ORIGIN).unwrap();
        let mut child = FixtureProcess::spawn(
            Command::new("/usr/bin/python3")
                .env_clear()
                .arg("-B")
                .arg(script)
                .arg(root)
                .current_dir(root),
        )
        .unwrap();
        let ready = child.read_json("").await.unwrap();
        let url = format!("https://127.0.0.1:{}", ready["port"].as_u64().unwrap());
        fs::write(root.join("endpoint"), &url).unwrap();
        let curl = root.join("transfer");
        fs::write(&curl, TLS_TRANSFER).unwrap();
        fs::set_permissions(curl, Permissions::from_mode(0o700)).unwrap();
        Self {
            _child: child,
            root: root.into(),
            url,
        }
    }

    fn requests(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("requests"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn signed_app(bundle: &Path, version: &str, source: &str) -> String {
    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    fs::set_permissions(bundle, Permissions::from_mode(0o755)).unwrap();
    fs::write(
        bundle.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>cate-desktop</string>
<key>CFBundleIdentifier</key><string>com.cate.app.beta</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>"#
        ),
    )
    .unwrap();
    // Outside the bundle and outside the folder that holds it.
    let program = bundle
        .parent()
        .unwrap()
        .with_extension(format!("{version}.c"));
    fs::write(&program, source).unwrap();
    run(Command::new("/usr/bin/xcrun")
        .args(["--sdk", "macosx", "clang"])
        .arg(&program)
        .arg("-o")
        .arg(bundle.join(EXECUTABLE)));
    fs::remove_file(program).unwrap();
    run(Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(bundle));
    code_hash(bundle)
}

fn code_hash(bundle: &Path) -> String {
    let output = run(Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4"])
        .arg(bundle));
    String::from_utf8(output.stderr)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .unwrap()
        .to_owned()
}

fn pack(bundle: &Path, archive: &Path) {
    let gzip = GzEncoder::new(File::create(archive).unwrap(), Compression::fast());
    let mut tar = tar::Builder::new(gzip);
    tar.append_dir_all("Cate Beta.app", bundle).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_no_quarantine(bundle: &Path) {
    let attributes = run(Command::new("/usr/bin/xattr").arg("-lr").arg(bundle));
    let attributes = String::from_utf8_lossy(&attributes.stdout);
    assert!(!attributes.contains("com.apple.quarantine"), "{attributes}");
}

fn run(command: &mut Command) -> std::process::Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The programs of the fixture leave their marks in the data folder.
const PREVIOUS: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
int main(void) {
    const char *data = getenv("CATE_DESKTOP_DATA_ROOT");
    if (!data || chdir(data)) return 1;
    FILE *marker = fopen("previous-relaunched", "w");
    if (!marker) return 2;
    fputs("previous\n", marker);
    return fclose(marker);
}
"#;

macro_rules! healthy {
    ($mark:literal) => {
        concat!(
            r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
static const char *mark = ""#,
            $mark,
            r#"";
int main(void) {
    const char *probe = getenv("CATE_DESKTOP_UPDATE_PROBE");
    const char *device = getenv("CATE_DESKTOP_DATA_ROOT");
    if (!probe || strcmp(probe, "1") || !device || chdir(device) || !mark) return 2;
    FILE *runs = fopen("candidate-runs", "a");
    if (!runs) return 3;
    fputs("run\n", runs);
    if (fclose(runs)) return 4;
    if (fputs("CATE-APP-READY\n", stdout) == EOF || fflush(stdout)) return 5;
    for (int i = 0; i < 1500 && access(device, F_OK) == 0; ++i) {
        if (access("candidate-stop", F_OK) == 0) break;
        usleep(10000);
    }
    FILE *finished = fopen("candidate-exited", "w");
    if (!finished) return 6;
    fputs("done\n", finished);
    return fclose(finished);
}
"#
        )
    };
}

const CANDIDATE: &str = healthy!("candidate");
const NEXT: &str = healthy!("next");

const MALFORMED: &str = r#"
#include <stdio.h>
#include <unistd.h>
int main(void) {
    alarm(15);
    if (fputs("CATE-APP-WRONG\n", stdout) == EOF || fflush(stdout)) return 3;
    while (1) pause();
}
"#;

const PARTIAL: &str = r#"
#include <stdio.h>
#include <unistd.h>
int main(void) {
    alarm(120);
    if (fputs("CATE-APP-", stdout) == EOF || fflush(stdout)) return 3;
    while (1) pause();
}
"#;
