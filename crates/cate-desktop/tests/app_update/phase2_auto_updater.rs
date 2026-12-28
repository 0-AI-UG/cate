use super::{
    CANDIDATE, DesktopAppUpdateConfig, DesktopAppUpdateState, DesktopAppUpdates, EXECUTABLE,
    EngineReleaseChannel, SigningKey, code_hash, managed_app_exchange, managed_app_launch, pack,
    prepare_private_directory, run, signed_app, updater,
};
use cate_test_support::{FixtureProcess, TestRun};
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::time::timeout;

const JOURNAL: &str = ".cate-app-update.json";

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
        fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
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

fn controller(
    installation: &Path,
    records: &Path,
    key: &Path,
    endpoint: &str,
    transfer: &Path,
    channel: EngineReleaseChannel,
) -> DesktopAppUpdates {
    DesktopAppUpdates::new(DesktopAppUpdateConfig {
        installation: installation.into(),
        records: records.into(),
        channel,
        manifest_url: format!("{endpoint}/feed.json"),
        signature_url: format!("{endpoint}/feed.sig"),
        feed_key: key.into(),
        transfer_executable: transfer.into(),
        interval: Duration::from_secs(60),
        timeout: Duration::from_secs(10),
    })
    .unwrap()
}

fn keys(root: &Path) -> (SigningKey, PathBuf) {
    let (signer, _) = SigningKey::generate().unwrap();
    let key = root.join("feed-key.spki");
    fs::write(&key, signer.public_key()).unwrap();
    (signer, key)
}

#[tokio::test]
async fn signed_startup_discovery_retries_failed_checks_and_stops_once_staged() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let origin = Origin::start(&root).await;
    let installation = root.join("installation");
    let records = root.join("records");
    prepare_private_directory(&installation).unwrap();
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let previous = signed_app(&installed, "1.0.0", "int main(void) { return 42; }");
    let candidate = signed_app(&staged, "1.1.0-beta.2", CANDIDATE);
    let archive = root.join("candidate.tar.gz");
    pack(&staged, &archive);
    let feed = updater::prepare(
        &installation,
        EngineReleaseChannel::Beta,
        updater::Pins {
            previous: previous.clone(),
            candidate: candidate.clone(),
        },
        Some((&format!("{}/candidate.tar.gz", origin.url), &archive)),
    )
    .unwrap();
    fs::rename(&staged, root.join("publisher.app")).unwrap();
    let (signer, key) = keys(&root);
    let signature = signer
        .sign(&updater::signing_message(feed.as_bytes()))
        .unwrap();
    let mut updates = controller(
        &installation,
        &records,
        &key,
        &origin.url,
        &root.join("transfer"),
        EngineReleaseChannel::Beta,
    );
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(updates.take_restart().is_none());

    let busy = updater::Installation::open(&installation).unwrap();
    // The automatic check keeps its original operation and waits for the real lock.
    assert!(
        timeout(Duration::from_millis(100), updates.step())
            .await
            .is_err()
    );
    assert_eq!(updates.state(), DesktopAppUpdateState::Staging);
    assert!(!updates.check_now());
    assert!(origin.requests().is_empty());
    drop(busy);
    let error = updates.step().await.unwrap_err();
    assert!(
        error.to_string().contains("metadata transfer failed"),
        "{error}"
    );
    assert_eq!(origin.requests(), ["/feed.json"]);
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(!records.exists());
    assert!(!staged.exists());
    assert!(updates.take_restart().is_none());

    fs::write(root.join("feed.json"), &feed).unwrap();
    fs::write(root.join("feed.sig"), [0; 64]).unwrap();
    assert!(updates.check_now());
    let error = updates.step().await.unwrap_err();
    // A feed whose signature does not match yet is one being published.
    assert!(
        error.to_string().contains("still being published"),
        "{error}"
    );
    assert_eq!(origin.requests(), ["/feed.json", "/feed.json", "/feed.sig"]);
    assert!(!records.exists());
    assert!(!staged.exists());
    assert_eq!(code_hash(&installed), previous);

    fs::write(root.join("feed.sig"), signature).unwrap();
    let stable_records = root.join("stable-records");
    let mut stable = controller(
        &installation,
        &stable_records,
        &key,
        &origin.url,
        &root.join("transfer"),
        EngineReleaseChannel::Stable,
    );
    let error = stable.step().await.unwrap_err();
    assert!(error.to_string().contains("requested channel"), "{error}");
    assert!(!stable_records.exists());
    assert!(!staged.exists());

    let correct_archive = fs::read(&archive).unwrap();
    let mut changed_archive = correct_archive.clone();
    *changed_archive.last_mut().unwrap() ^= 1;
    fs::write(&archive, changed_archive).unwrap();
    assert!(updates.check_now());
    let error = updates.step().await.unwrap_err();
    assert!(error.to_string().contains("signed digest"), "{error}");
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(updates.take_restart().is_none());
    assert!(!staged.exists());
    assert_eq!(
        fs::read(records.join("feed.json")).unwrap(),
        feed.as_bytes()
    );
    assert_eq!(code_hash(&installed), previous);

    fs::write(&archive, correct_archive).unwrap();
    let running = managed_app_launch(&installed.join(EXECUTABLE))
        .unwrap()
        .unwrap();
    assert!(updates.check_now());
    updates.step().await.unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert_eq!(code_hash(&installed), previous);
    assert_eq!(code_hash(&staged), candidate);
    assert_eq!(
        fs::read(records.join("feed.json")).unwrap(),
        feed.as_bytes()
    );
    assert_eq!(fs::read(records.join("feed.sig")).unwrap(), signature);
    assert!(
        matches!(managed_app_exchange(&installation), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    assert!(!installation.join(JOURNAL).exists());

    let requests = origin.requests();
    assert_eq!(
        requests,
        [
            "/feed.json",
            "/feed.json",
            "/feed.sig",
            "/feed.json",
            "/feed.sig",
            "/feed.json",
            "/feed.sig",
            "/candidate.tar.gz",
            "/candidate.tar.gz"
        ]
    );
    assert!(!updates.check_now());
    assert!(
        timeout(Duration::from_millis(100), updates.step())
            .await
            .is_err()
    );
    assert_eq!(origin.requests(), requests);
    assert!(updates.verify_restart().unwrap());
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert_eq!(code_hash(&staged), candidate);
    drop(running);
    assert!(updates.take_restart().is_some());
    assert!(updates.take_restart().is_none());
    println!(
        "signed fixture HTTPS: installation lock delayed startup; missing feed and bad signature published nothing; stable refused beta; same-size tampered archive did not stage; exact cached beta retry staged once; ready stopped polling; running lease held exchange; handoff consumed once"
    );
}

fn signed_upgrade_fixture(root: &Path) -> (updater::Pins, PathBuf) {
    let installation = root.join("installation");
    let records = root.join("records");
    for directory in [&installation, &records] {
        prepare_private_directory(directory).unwrap();
    }
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let pins = updater::Pins {
        previous: signed_app(&installed, "1.0.0", "int main(void) { return 42; }"),
        candidate: signed_app(&staged, "1.1.0", CANDIDATE),
    };
    let archive = root.join("candidate.tar.gz");
    pack(&staged, &archive);
    let feed = updater::prepare(
        &installation,
        EngineReleaseChannel::Stable,
        pins.clone(),
        Some(("https://127.0.0.1:1/candidate.tar.gz", &archive)),
    )
    .unwrap();
    let (signer, key) = keys(root);
    fs::write(records.join("feed.json"), &feed).unwrap();
    fs::write(
        records.join("feed.sig"),
        signer
            .sign(&updater::signing_message(feed.as_bytes()))
            .unwrap(),
    )
    .unwrap();
    (pins, key)
}

#[tokio::test]
async fn automatic_update_refuses_a_signed_feed_without_versions() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let (pins, _) = signed_upgrade_fixture(&root);
    let installation = root.join("installation");
    let records = root.join("records");
    let manifest = records.join("feed.json");
    let signature = records.join("feed.sig");
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);

    let versioned = fs::read(&manifest).unwrap();
    let mut hash_only: serde_json::Value = serde_json::from_slice(&versioned).unwrap();
    assert!(
        hash_only
            .as_object_mut()
            .unwrap()
            .remove("versions")
            .is_some()
    );
    hash_only["format"] = serde_json::json!(1);
    let hash_only = serde_json::to_vec(&hash_only).unwrap();
    let (signer, key) = keys(&root);
    let publish = |bytes: &[u8]| {
        fs::write(&manifest, bytes).unwrap();
        fs::write(
            &signature,
            signer.sign(&updater::signing_message(bytes)).unwrap(),
        )
        .unwrap();
    };
    let new_controller = || {
        controller(
            &installation,
            &records,
            &key,
            "https://127.0.0.1:1",
            Path::new("/usr/bin/false"),
            EngineReleaseChannel::Stable,
        )
    };

    // Keep the candidate outside the installation while the automatic
    // controller reads the valid hash-only feed.
    let candidate = root.join("candidate.app");
    fs::rename(&staged, &candidate).unwrap();
    publish(&hash_only);
    assert!(updater::load(&manifest, &signature, &key, EngineReleaseChannel::Stable).is_ok());
    let mut automatic = new_controller();
    let error = automatic.step().await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "online desktop app staging requires a version-bound feed"
    );
    assert_eq!(automatic.state(), DesktopAppUpdateState::Scheduled);
    assert!(automatic.take_restart().is_none());
    assert!(!staged.exists());
    assert!(!installation.join(JOURNAL).exists());
    assert_eq!(code_hash(&installed), pins.previous);

    publish(&versioned);
    fs::rename(candidate, &staged).unwrap();
    let mut automatic = new_controller();
    automatic.step().await.unwrap();
    assert_eq!(automatic.state(), DesktopAppUpdateState::RestartReady);
    assert!(automatic.verify_restart().unwrap());
    assert_eq!(code_hash(&staged), pins.candidate);
    assert_eq!(code_hash(&installed), pins.previous);
}

#[tokio::test]
async fn a_stale_pending_journal_preserves_a_manually_advanced_signed_installation() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let (pins, key) = signed_upgrade_fixture(&root);
    let installation = root.join("installation");
    let records = root.join("records");
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let new_controller = || {
        controller(
            &installation,
            &records,
            &key,
            "https://127.0.0.1:1",
            Path::new("/usr/bin/false"),
            EngineReleaseChannel::Stable,
        )
    };
    let mut updates = new_controller();
    updates.step().await.unwrap();
    assert!(updates.verify_restart().unwrap());
    updater::Installation::open(&installation)
        .unwrap()
        .prepare_exchange(pins.clone())
        .unwrap();
    let journal = fs::read(installation.join(JOURNAL)).unwrap();
    let saved = root.join("original.app");
    fs::rename(&installed, &saved).unwrap();
    // This manual upgrade advances the previous build but is older than the
    // signed candidate, so it cannot complete the pending update.
    let advanced = signed_app(&installed, "1.0.5", "int main(void) { return 43; }");

    let verify = updates.verify_restart().unwrap_err();
    assert!(
        verify.to_string().contains("recover the pending"),
        "{verify}"
    );
    let retry = updates.retry_ready_stage().await.unwrap_err();
    assert!(retry.to_string().contains("recover the pending"), "{retry}");
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    let mut cold = new_controller();
    let discovery = cold.step().await.unwrap_err();
    assert!(
        discovery.to_string().contains("recover the pending"),
        "{discovery}"
    );
    assert_eq!(cold.state(), DesktopAppUpdateState::Scheduled);
    assert!(cold.take_restart().is_none());
    assert_eq!(fs::read(installation.join(JOURNAL)).unwrap(), journal);
    assert_eq!(code_hash(&installed), advanced);
    assert_eq!(code_hash(&staged), pins.candidate);

    fs::rename(&installed, root.join("advanced.app")).unwrap();
    fs::rename(saved, &installed).unwrap();
    let managed = updater::Installation::open(&installation).unwrap();
    assert!(matches!(
        managed
            .apply(updater::Action::Rollback, pins.clone())
            .unwrap(),
        updater::Phase::Restored
    ));
    drop(managed);
    assert!(updater::Installation::was_restored(&installation).unwrap());
    assert_eq!(code_hash(&installed), pins.previous);
    assert_eq!(code_hash(&staged), pins.candidate);
    println!(
        "the stale pending journal blocked update before transfer, preserved the manually advanced signed app, and remained recoverable with its exact original pair"
    );
}

#[tokio::test]
#[ignore = "gap: desktop-update-newer-installation-retains-stale-journal"]
async fn a_manually_advanced_installation_retires_the_older_pending_update() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let (pins, key) = signed_upgrade_fixture(&root);
    let installation = root.join("installation");
    let records = root.join("records");
    let installed = installation.join(updater::INSTALLED);
    updater::Installation::open(&installation)
        .unwrap()
        .prepare_exchange(pins)
        .unwrap();
    assert!(installation.join(JOURNAL).is_file());

    fs::rename(&installed, root.join("original.app")).unwrap();
    let advanced = signed_app(&installed, "1.2.0", "int main(void) { return 43; }");
    let mut restarted = controller(
        &installation,
        &records,
        &key,
        "https://127.0.0.1:1",
        Path::new("/usr/bin/false"),
        EngineReleaseChannel::Stable,
    );
    let discovery = restarted.step().await;
    assert_eq!(code_hash(&installed), advanced);
    assert!(restarted.take_restart().is_none());
    let phase = match fs::read(installation.join(JOURNAL)) {
        Ok(bytes) => {
            let journal: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            Some(journal["phase"].as_str().unwrap().to_owned())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => panic!("read update journal: {error}"),
    };
    assert!(
        !matches!(
            phase.as_deref(),
            Some("pending" | "activating" | "restoring")
        ),
        "the manually advanced app should retire the stale update on launch: {phase:?}, {discovery:?}"
    );
}

#[tokio::test]
async fn postponed_beta_restart_reuses_exact_stage_and_a_spawn_failure_rolls_it_back() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let origin = Origin::start(&root).await;
    let installation = root.join("installation");
    let records = root.join("records");
    let data = root.join("data");
    let engines = root.join("engines");
    for directory in [&installation, &data, &engines] {
        prepare_private_directory(directory).unwrap();
    }
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let previous = signed_app(
        &installed,
        "2.0.0",
        r#"#include <stdio.h>
int main(void) {
    FILE *marker = fopen("previous-relaunched", "w");
    if (marker == NULL) return 1;
    fputs("previous\n", marker);
    return fclose(marker);
}"#,
    );
    let beta = signed_app(&staged, "2.1.0-beta.2", CANDIDATE);
    let pins = updater::Pins {
        previous: previous.clone(),
        candidate: beta.clone(),
    };
    let archive = root.join("candidate.tar.gz");
    pack(&staged, &archive);
    let feed = updater::prepare(
        &installation,
        EngineReleaseChannel::Beta,
        pins.clone(),
        Some((&format!("{}/candidate.tar.gz", origin.url), &archive)),
    )
    .unwrap();
    fs::rename(&staged, root.join("publisher.app")).unwrap();
    let (signer, feed_key) = keys(&root);
    let signature = signer
        .sign(&updater::signing_message(feed.as_bytes()))
        .unwrap();
    fs::write(root.join("feed.json"), &feed).unwrap();
    fs::write(root.join("feed.sig"), signature).unwrap();
    let (engine_release, _) = SigningKey::generate().unwrap();
    let release_key = root.join("release-key");
    fs::write(&release_key, engine_release.public_key()).unwrap();
    let new_controller = || {
        controller(
            &installation,
            &records,
            &feed_key,
            &origin.url,
            &root.join("transfer"),
            EngineReleaseChannel::Beta,
        )
    };
    let running = managed_app_launch(&installed.join(EXECUTABLE))
        .unwrap()
        .unwrap();
    let mut updates = new_controller();
    updates.step().await.unwrap();
    assert!(updates.verify_restart().unwrap());
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    let staged_identity = fs::metadata(&staged).unwrap();
    let request_log = origin.requests();
    assert_eq!(
        request_log,
        ["/feed.json", "/feed.sig", "/candidate.tar.gz"]
    );
    // Close the owner without granting a restart. Startup must rediscover the
    // exact staged candidate without exchanging either bundle or refetching.
    drop(updates);
    let mut reopened = new_controller();
    reopened.step().await.unwrap();
    assert!(reopened.verify_restart().unwrap());
    assert_eq!(origin.requests(), request_log);
    assert_eq!(fs::metadata(&staged).unwrap().ino(), staged_identity.ino());
    assert_eq!(code_hash(&installed), previous);
    assert_eq!(code_hash(&staged), beta);
    assert!(!installation.join(JOURNAL).exists());
    assert!(!installation.join("candidate-runs").exists());
    assert!(!installation.join("previous-relaunched").exists());

    let restart = reopened.take_restart().unwrap();
    let executable = staged.join(EXECUTABLE);
    // The pinned signed Mach-O is unchanged, but the kernel must refuse spawn
    // because this private fixture executable has no execute bit.
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o600)).unwrap();
    drop(running);
    let rolled_back = restart
        .activate(&data, &engines, &release_key)
        .await
        .unwrap();
    assert!(matches!(rolled_back.phase, updater::Phase::Restored));
    let observation = serde_json::to_value(rolled_back).unwrap();
    assert_eq!(observation["previousRelaunched"], true);
    let error = observation["startupError"].as_str().unwrap();
    assert!(error.contains("Permission denied"), "{error}");
    assert!(reopened.take_restart().is_none());
    assert!(!installation.join("candidate-runs").exists());
    timeout(Duration::from_secs(3), async {
        while fs::read(installation.join("previous-relaunched")).unwrap_or_default()
            != b"previous\n"
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(code_hash(&installed), previous);
    assert_eq!(code_hash(&staged), beta);
    assert_eq!(
        fs::read(records.join("feed.json")).unwrap(),
        feed.as_bytes()
    );
    assert_eq!(fs::read(records.join("feed.sig")).unwrap(), signature);
    let restored = updater::Installation::open(&installation).unwrap();
    assert_eq!(restored.restored_candidate().unwrap(), Some(beta.clone()));
    drop(restored);

    let mut resumed = new_controller();
    let repeated = resumed.step().await.unwrap_err();
    assert!(
        repeated.to_string().contains("already completed"),
        "{repeated}"
    );
    assert_eq!(resumed.state(), DesktopAppUpdateState::Scheduled);
    assert!(resumed.take_restart().is_none());
    assert_eq!(
        origin.requests(),
        [request_log, vec!["/feed.json".into(), "/feed.sig".into()]].concat()
    );
    assert!(!root.join(format!("records-after-{beta}")).exists());
    println!(
        "postponed restart reused signed 2.1.0-beta.2 stage; kernel spawn refusal restored and relaunched previous app; same signed beta was rejected on rediscovery"
    );
}

#[tokio::test]
async fn a_manual_check_during_the_retry_interval_runs_once_without_scheduling_a_second_transfer() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let origin = Origin::start(&root).await;
    let installation = root.join("installation");
    let records = root.join("records");
    prepare_private_directory(&installation).unwrap();
    let installed = installation.join(updater::INSTALLED);
    let unchanged = signed_app(&installed, "1.0.0", "int main(void) { return 42; }");
    let (_, key) = keys(&root);
    let mut updates = controller(
        &installation,
        &records,
        &key,
        &origin.url,
        &root.join("transfer"),
        EngineReleaseChannel::Stable,
    );

    let failure = updates.step().await.unwrap_err();
    assert!(failure.to_string().contains("metadata transfer failed"));
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert_eq!(origin.requests(), ["/feed.json"]);
    assert!(
        timeout(Duration::from_millis(80), updates.step())
            .await
            .is_err(),
        "the regular retry interval has not elapsed"
    );
    assert_eq!(origin.requests(), ["/feed.json"]);

    assert!(updates.check_now());
    let manual = timeout(Duration::from_secs(3), updates.step())
        .await
        .expect("manual check must interrupt the regular retry interval")
        .unwrap_err();
    assert!(manual.to_string().contains("metadata transfer failed"));
    assert_eq!(origin.requests(), ["/feed.json", "/feed.json"]);
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(
        timeout(Duration::from_millis(80), updates.step())
            .await
            .is_err(),
        "manual check completion must restore ordinary retry scheduling"
    );
    assert_eq!(origin.requests(), ["/feed.json", "/feed.json"]);
    assert!(updates.take_restart().is_none());
    assert!(!records.exists());
    assert!(!installation.join(updater::STAGED).exists());
    assert_eq!(code_hash(&installed), unchanged);
}

#[test]
fn an_installation_with_no_pending_update_has_no_recovery_or_restart() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let installation = root.join("installation");
    let records = root.join("records");
    for directory in [&installation, &records] {
        prepare_private_directory(directory).unwrap();
    }
    let installed = installation.join(updater::INSTALLED);
    let hash = signed_app(&installed, "1.2.2", "int main(void) { return 42; }");
    let inode = fs::metadata(&installed).unwrap().ino();
    let running = managed_app_launch(&installed.join(EXECUTABLE))
        .unwrap()
        .unwrap();
    let (_, key) = keys(&root);

    assert!(!updater::Installation::was_restored(&installation).unwrap());
    assert_eq!(
        updater::Installation::open(&installation)
            .unwrap()
            .restored_candidate()
            .unwrap(),
        None
    );
    let mut updates = controller(
        &installation,
        &records,
        &key,
        "https://fixture.invalid",
        Path::new("/usr/bin/false"),
        EngineReleaseChannel::Stable,
    );
    assert!(!updates.verify_restart().unwrap());
    assert!(updates.take_restart().is_none());
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(!installation.join(JOURNAL).exists());
    assert!(!installation.join(updater::STAGED).exists());
    assert_eq!(fs::read_dir(records).unwrap().count(), 0);
    assert_eq!(fs::metadata(&installed).unwrap().ino(), inode);
    assert_eq!(code_hash(&installed), hash);
    drop(running);
}
