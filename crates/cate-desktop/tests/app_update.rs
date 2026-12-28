#![cfg(target_os = "macos")]

use cate_desktop::{DesktopAppUpdateConfig, DesktopAppUpdateState, DesktopAppUpdates};
use cate_foundation::{
    EngineReleaseChannel, SigningKey, macos_app_update as updater, managed_app_exchange,
    managed_app_launch, prepare_private_directory,
};
use cate_test_support::TestRun;
use flate2::{Compression, write::GzEncoder};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::Command,
    time::Duration,
};

const EXECUTABLE: &str = "Contents/MacOS/cate-desktop";
const ARCHIVE_URL: &str = "https://fixture.invalid/Cate.app.tar.gz";

#[cfg(feature = "e2e")]
#[path = "app_update/dialog.rs"]
mod dialog;

#[path = "app_update/phase2_auto_updater.rs"]
mod phase2_auto_updater;

#[tokio::test]
async fn signed_update_retries_while_running_and_activates_once_after_handoff() {
    let fixture = TestRun::new().unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let installation = root.join("apps");
    let records = root.join("records");
    let data = root.join("device");
    let engines = root.join("engines");
    for directory in [&installation, &records, &data, &engines] {
        prepare_private_directory(directory).unwrap();
    }
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let previous = signed_app(&installed, "1.0.0", "int main(void) { return 42; }");
    let candidate = signed_app(&staged, "1.1.0", CANDIDATE);
    let archive = root.join("candidate.tar.gz");
    pack(&staged, &archive);
    let feed = updater::prepare(
        &installation,
        EngineReleaseChannel::Stable,
        updater::Pins {
            previous: previous.clone(),
            candidate: candidate.clone(),
        },
        Some((ARCHIVE_URL, &archive)),
    )
    .unwrap();
    fs::rename(&staged, root.join("candidate.app")).unwrap();

    let (signer, _) = SigningKey::generate().unwrap();
    let signature = signer
        .sign(&updater::signing_message(feed.as_bytes()))
        .unwrap();
    let manifest_path = records.join("feed.json");
    let signature_path = records.join("feed.sig");
    fs::write(&manifest_path, &feed).unwrap();
    fs::write(&signature_path, signature).unwrap();
    let key = root.join("feed-key");
    fs::write(&key, signer.public_key()).unwrap();
    let (engine_release, _) = SigningKey::generate().unwrap();
    let release_key = root.join("release-key");
    fs::write(&release_key, engine_release.public_key()).unwrap();

    // The published feed already exists. This transfer serves only its exact
    // archive URL, so retrying cannot accidentally fetch fresh metadata.
    let curl = root.join("fixture-transfer");
    fs::write(&curl, TRANSFER).unwrap();
    fs::set_permissions(&curl, Permissions::from_mode(0o700)).unwrap();
    let payload = root.join("payload");
    fs::write(&payload, b"truncated download").unwrap();
    let reopen_updates = || {
        DesktopAppUpdates::new(DesktopAppUpdateConfig {
            installation: installation.clone(),
            records: records.clone(),
            channel: EngineReleaseChannel::Stable,
            manifest_url: "https://fixture.invalid/feed.json".into(),
            signature_url: "https://fixture.invalid/feed.sig".into(),
            feed_key: key.clone(),
            transfer_executable: curl.clone(),
            interval: Duration::from_secs(60),
            timeout: Duration::from_secs(15),
        })
        .unwrap()
    };
    let mut updates = reopen_updates();

    let running = managed_app_launch(&installed.join(EXECUTABLE))
        .unwrap()
        .unwrap();
    let error = updates.step().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("length differs from its signed size"),
        "{error}"
    );
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert_eq!(fs::read(&manifest_path).unwrap(), feed.as_bytes());
    assert_eq!(fs::read(&signature_path).unwrap(), signature);
    assert!(!staged.exists());

    fs::copy(archive, payload).unwrap();
    assert!(updates.check_now());
    updates.step().await.unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert_eq!(code_hash(&installed), previous);
    assert_eq!(code_hash(&staged), candidate);
    assert!(
        matches!(managed_app_exchange(&installation), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );

    let restored = root.join("restored-apps");
    prepare_private_directory(&restored).unwrap();
    for bundle in [&installed, &staged] {
        run(Command::new("/bin/cp").arg("-R").arg(bundle).arg(&restored));
    }
    let pins = updater::Pins {
        previous: previous.clone(),
        candidate: candidate.clone(),
    };
    let restored_installation = updater::Installation::open(&restored).unwrap();
    restored_installation
        .prepare_exchange(pins.clone())
        .unwrap();
    assert!(!updater::Installation::was_restored(&restored).unwrap());
    assert!(matches!(
        restored_installation
            .apply(updater::Action::Rollback, pins)
            .unwrap(),
        updater::Phase::Restored
    ));
    assert!(updater::Installation::was_restored(&restored).unwrap());
    let installed_again = restored.join(updater::INSTALLED);
    let saved = restored.join("saved-installed.app");
    fs::rename(&installed_again, &saved).unwrap();
    run(Command::new("/bin/cp")
        .arg("-R")
        .arg(&saved)
        .arg(&installed_again));
    assert!(updater::Installation::was_restored(&restored).is_err());
    fs::rename(&installed_again, restored.join("copied-installed.app")).unwrap();
    fs::rename(&saved, &installed_again).unwrap();
    assert!(updater::Installation::was_restored(&restored).unwrap());
    drop(restored_installation);
    let restored_feed = updater::load(
        &manifest_path,
        &signature_path,
        &key,
        EngineReleaseChannel::Stable,
    )
    .unwrap();
    let error = updater::stage_online(&restored, restored_feed, Path::new("/usr/bin/false"))
        .await
        .err()
        .expect("a completed rollback must prevent staging the same update");
    assert!(error.to_string().contains("already completed"), "{error}");

    let saved_candidate = root.join("verified-candidate.app");
    fs::rename(&staged, &saved_candidate).unwrap();
    assert!(updates.verify_restart().is_err());
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert!(!staged.exists());

    let substitute = signed_app(&staged, "1.1.0", "int main(void) { return 43; }");
    assert_ne!(substitute, candidate);
    assert!(updates.verify_restart().is_err());
    assert!(updates.retry_ready_stage().await.is_err());
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert_eq!(code_hash(&staged), substitute);
    assert_eq!(code_hash(&installed), previous);
    assert!(!installation.join(".cate-app-update.json").exists());
    assert!(
        matches!(managed_app_exchange(&installation), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );

    fs::rename(&staged, root.join("substitute.app")).unwrap();
    fs::write(&signature_path, [0; 64]).unwrap();
    assert!(updates.retry_ready_stage().await.unwrap());
    assert_eq!(code_hash(&saved_candidate), candidate);
    assert_eq!(code_hash(&staged), candidate);
    assert_eq!(code_hash(&installed), previous);
    assert!(!installation.join(".cate-app-update.json").exists());
    assert!(
        matches!(managed_app_exchange(&installation), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    assert!(updates.verify_restart().unwrap());
    let restart = updates.take_restart().unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::HandedOff);
    assert!(!updates.verify_restart().unwrap());
    assert!(!updates.retry_ready_stage().await.unwrap());
    assert!(updates.take_restart().is_none());
    assert!(
        updater::load(
            &manifest_path,
            &signature_path,
            &key,
            EngineReleaseChannel::Stable
        )
        .is_err()
    );

    drop(running);
    let activated = restart
        .activate(&data, &engines, &release_key)
        .await
        .unwrap();
    assert!(matches!(activated.phase, updater::Phase::Accepted));
    assert!(!updater::Installation::was_restored(&installation).unwrap());
    assert_eq!(code_hash(&installed), candidate);
    assert_eq!(code_hash(&staged), previous);
    assert_eq!(
        fs::read(installation.join("candidate-runs")).unwrap(),
        b"run\n"
    );
    stop_candidate(&installation).await;

    // The accepted transaction is durable. Even if the original valid feed
    // is still on disk, a fresh controller cannot offer this restart again.
    fs::write(&signature_path, signature).unwrap();
    let mut restarted = reopen_updates();
    let repeated = restarted.step().await.unwrap_err();
    assert!(
        repeated.to_string().contains("already completed"),
        "{repeated}"
    );
    assert_eq!(restarted.state(), DesktopAppUpdateState::Scheduled);
    assert!(!restarted.verify_restart().unwrap());
    assert!(restarted.take_restart().is_none());
    assert_eq!(code_hash(&installed), candidate);
    assert_eq!(
        fs::read(installation.join("candidate-runs")).unwrap(),
        b"run\n"
    );
    println!(
        "accepted signed candidate was not reoffered when the controller reopened the original feed"
    );

    rotate_next(
        &root,
        updater::Pins {
            previous,
            candidate,
        },
        &signer,
    )
    .await;
}

async fn rotate_next(root: &Path, first: updater::Pins, signer: &SigningKey) {
    let installation = root.join("apps");
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let predecessor = fs::metadata(&staged).unwrap();
    let retained = installation.join(format!(
        "Cate-retained-{}-{}.app",
        first.previous, first.candidate,
    ));

    let publisher = root.join("publisher");
    prepare_private_directory(&publisher).unwrap();
    run(Command::new("/bin/cp")
        .arg("-R")
        .arg(&installed)
        .arg(&publisher));
    let successor = signed_app(&publisher.join(updater::STAGED), "1.2.0", CANDIDATE);
    let archive = root.join("successor.tar.gz");
    pack(&publisher.join(updater::STAGED), &archive);
    let manifest_bytes = updater::prepare(
        &publisher,
        EngineReleaseChannel::Stable,
        updater::Pins {
            previous: first.candidate.clone(),
            candidate: successor.clone(),
        },
        Some((ARCHIVE_URL, &archive)),
    )
    .unwrap();
    let manifest = root.join("successor.json");
    let signature = root.join("successor.sig");
    fs::write(&manifest, &manifest_bytes).unwrap();
    fs::write(
        &signature,
        signer
            .sign(&updater::signing_message(manifest_bytes.as_bytes()))
            .unwrap(),
    )
    .unwrap();
    let feed = || {
        updater::load(
            &manifest,
            &signature,
            &root.join("feed-key"),
            EngineReleaseChannel::Stable,
        )
        .unwrap()
    };
    let curl = root.join("fixture-transfer");
    let payload = root.join("payload");
    let lease = managed_app_launch(&installed.join(EXECUTABLE))
        .unwrap()
        .unwrap();

    fs::create_dir(&retained).unwrap();
    fs::write(retained.join("occupant"), b"unrelated").unwrap();
    assert!(
        matches!(updater::stage_online(&installation, feed(), &curl).await,
        Err(error) if error.to_string().contains("destination is occupied"))
    );
    assert_eq!(fs::read(retained.join("occupant")).unwrap(), b"unrelated");
    assert_eq!(fs::metadata(&staged).unwrap().ino(), predecessor.ino());
    fs::rename(&retained, root.join("unrelated-retention-occupant")).unwrap();

    fs::write(&payload, b"incomplete successor").unwrap();
    assert!(
        updater::stage_online(&installation, feed(), &curl)
            .await
            .is_err()
    );
    assert!(!retained.exists());
    assert_eq!(fs::metadata(&staged).unwrap().ino(), predecessor.ino());
    assert_eq!(code_hash(&installed), first.candidate);

    fs::copy(&archive, &payload).unwrap();
    rotate_restored(root, &first, signer, &archive, &successor).await;
    let staged_running = managed_app_launch(&staged.join(EXECUTABLE))
        .unwrap()
        .unwrap();
    assert!(
        matches!(updater::stage_online(&installation, feed(), &curl).await,
        Err(error) if error.downcast_ref::<io::Error>().is_some_and(|error| error.kind() == io::ErrorKind::WouldBlock))
    );
    assert!(!retained.exists());
    assert_eq!(fs::metadata(&staged).unwrap().ino(), predecessor.ino());
    drop(staged_running);
    updater::stage_online(&installation, feed(), &curl)
        .await
        .unwrap();
    assert_eq!(code_hash(&installed), first.candidate);
    assert_eq!(code_hash(&retained), first.previous);
    assert_eq!(fs::metadata(&retained).unwrap().ino(), predecessor.ino());
    assert_eq!(code_hash(&staged), successor);
    let current = updater::Installation::open(&installation).unwrap();
    assert!(matches!(
        current
            .apply(updater::Action::Accept, first.clone())
            .unwrap(),
        updater::Phase::Accepted
    ));
    drop(current);

    // Reproduce the durable state between the retention move and the next
    // publication. The previous journal still resolves its archived pair.
    fs::rename(&staged, root.join("unpublished-successor.app")).unwrap();
    let next = updater::stage_online(&installation, feed(), &curl)
        .await
        .unwrap();
    assert_eq!(fs::metadata(&retained).unwrap().ino(), predecessor.ino());
    assert_eq!(code_hash(&staged), successor);
    drop(lease);
    for marker in ["candidate-stop", "candidate-runs", "candidate-exited"] {
        fs::remove_file(installation.join(marker)).unwrap();
    }
    let activated = updater::activate_feed(
        &installation,
        next,
        &root.join("device"),
        &root.join("engines"),
        &root.join("release-key"),
    )
    .await
    .unwrap();
    assert!(matches!(activated.phase, updater::Phase::Accepted));
    assert_eq!(code_hash(&installed), successor);
    assert_eq!(code_hash(&staged), first.candidate);
    assert_eq!(code_hash(&retained), first.previous);
    assert_eq!(
        fs::read(installation.join("candidate-runs")).unwrap(),
        b"run\n"
    );
    stop_candidate(&installation).await;
}

async fn stop_candidate(installation: &Path) {
    fs::write(installation.join("candidate-stop"), []).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !installation.join("candidate-exited").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn rotate_restored(
    root: &Path,
    first: &updater::Pins,
    signer: &SigningKey,
    archive: &Path,
    successor: &str,
) {
    let installation = root.join("restored-apps");
    let installed = installation.join(updater::INSTALLED);
    let staged = installation.join(updater::STAGED);
    let failed = fs::metadata(&staged).unwrap();
    fs::write(staged.join("failed-candidate-evidence"), b"preserve").unwrap();
    let publisher = root.join("restored-publisher");
    prepare_private_directory(&publisher).unwrap();
    for bundle in [&installed, &root.join("publisher").join(updater::STAGED)] {
        run(Command::new("/bin/cp")
            .arg("-R")
            .arg(bundle)
            .arg(&publisher));
    }
    let bytes = updater::prepare(
        &publisher,
        EngineReleaseChannel::Stable,
        updater::Pins {
            previous: first.previous.clone(),
            candidate: successor.into(),
        },
        Some((ARCHIVE_URL, archive)),
    )
    .unwrap();
    let manifest = root.join("restored-successor.json");
    let signature = root.join("restored-successor.sig");
    fs::write(&manifest, &bytes).unwrap();
    fs::write(
        &signature,
        signer
            .sign(&updater::signing_message(bytes.as_bytes()))
            .unwrap(),
    )
    .unwrap();
    let original = root.join("records");
    let old_manifest = fs::read(original.join("feed.json")).unwrap();
    let old_signature = signer
        .sign(&updater::signing_message(&old_manifest))
        .unwrap();
    // The activation owner has the exact saved bytes even if the cache changes.
    // Restore the signed fixture record to model the cache a rolled-back app sees.
    fs::write(original.join("feed.sig"), old_signature).unwrap();
    let fresh = root.join(format!("records-after-{}", first.candidate));
    let curl = root.join("discovery-transfer");
    fs::write(&curl, DISCOVERY_TRANSFER).unwrap();
    fs::set_permissions(&curl, Permissions::from_mode(0o700)).unwrap();
    let controller = || {
        DesktopAppUpdates::new(DesktopAppUpdateConfig {
            installation: installation.clone(),
            records: original.clone(),
            channel: EngineReleaseChannel::Stable,
            manifest_url: "https://fixture.invalid/feed.json".into(),
            signature_url: "https://fixture.invalid/feed.sig".into(),
            feed_key: root.join("feed-key"),
            transfer_executable: curl.clone(),
            interval: Duration::from_secs(60),
            timeout: Duration::from_secs(15),
        })
        .unwrap()
    };
    let published_manifest = root.join("discovery.json");
    let published_signature = root.join("discovery.sig");
    fs::write(&published_manifest, &old_manifest).unwrap();
    fs::write(&published_signature, old_signature).unwrap();
    let mut updates = controller();
    assert!(
        matches!(updates.step().await, Err(error) if error.to_string().contains("already completed"))
    );
    assert!(updates.take_restart().is_none());
    assert!(!fresh.exists());
    assert_eq!(fs::metadata(&staged).unwrap().ino(), failed.ino());

    fs::copy(&manifest, &published_manifest).unwrap();
    assert!(updates.check_now());
    assert!(
        updates.step().await.is_err(),
        "mismatched detached signature"
    );
    assert!(!fresh.exists());
    fs::copy(&signature, &published_signature).unwrap();
    assert!(updates.check_now());
    assert!(
        matches!(updates.step().await, Err(error) if error.to_string().contains("length differs from its signed size"))
    );
    assert_eq!(fs::read(fresh.join("feed.json")).unwrap(), bytes.as_bytes());
    assert_eq!(
        fs::read(fresh.join("feed.sig")).unwrap(),
        fs::read(&signature).unwrap()
    );
    assert_eq!(fs::metadata(&staged).unwrap().ino(), failed.ino());

    fs::remove_file(&published_manifest).unwrap();
    fs::remove_file(&published_signature).unwrap();
    fs::copy(archive, root.join("discovery-payload")).unwrap();
    let mut restarted = controller();
    restarted.step().await.unwrap();
    assert!(restarted.take_restart().is_some());
    assert_eq!(fs::read(original.join("feed.json")).unwrap(), old_manifest);
    assert_eq!(fs::read(original.join("feed.sig")).unwrap(), old_signature);
    let retained = installation.join(format!(
        "Cate-retained-{}-{}.app",
        first.previous, first.candidate
    ));
    assert_eq!(fs::metadata(&retained).unwrap().ino(), failed.ino());
    assert_eq!(
        fs::read(retained.join("failed-candidate-evidence")).unwrap(),
        b"preserve"
    );
    assert_eq!(code_hash(&installed), first.previous);
    assert_eq!(code_hash(&staged), successor);
    assert!(matches!(
        updater::Installation::open(&installation)
            .unwrap()
            .apply(updater::Action::Rollback, first.clone())
            .unwrap(),
        updater::Phase::Restored
    ));

    let second = updater::Pins {
        previous: first.previous.clone(),
        candidate: successor.into(),
    };
    let update = updater::Installation::open(&installation).unwrap();
    update
        .apply(updater::Action::Replace, second.clone())
        .unwrap();
    assert!(matches!(
        update.apply(updater::Action::Rollback, second).unwrap(),
        updater::Phase::Restored
    ));
    drop(update);
    fs::write(published_manifest, old_manifest).unwrap();
    fs::write(published_signature, old_signature).unwrap();
    let mut restarted = controller();
    assert!(
        matches!(restarted.step().await, Err(error) if error.to_string().contains("occupied retention path"))
    );
    assert!(restarted.take_restart().is_none());
    assert!(!root.join(format!("records-after-{successor}")).exists());
    assert_eq!(code_hash(&installed), first.previous);
    assert_eq!(code_hash(&staged), successor);
}

fn signed_app(bundle: &Path, version: &str, source: &str) -> String {
    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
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
    let program = bundle.with_extension("c");
    fs::write(&program, source).unwrap();
    run(Command::new("/usr/bin/xcrun")
        .args(["--sdk", "macosx", "clang"])
        .arg(program)
        .arg("-o")
        .arg(bundle.join(EXECUTABLE)));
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
    tar.append_dir_all(updater::INSTALLED, bundle).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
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

const TRANSFER: &str = r#"#!/bin/sh
[ "$1" = --disable ] || exit 64
case " $* " in
    *' --proto =https --proto-redir =https '*' --url https://fixture.invalid/Cate.app.tar.gz ') ;;
    *) exit 64 ;;
esac
exec /bin/cat "${0%/*}/payload"
"#;

const DISCOVERY_TRANSFER: &str = r#"#!/bin/sh
[ "$1" = --disable ] || exit 64
case " $* " in
    *' --url https://fixture.invalid/feed.json ') file=discovery.json ;;
    *' --url https://fixture.invalid/feed.sig ') file=discovery.sig ;;
    *' --url https://fixture.invalid/Cate.app.tar.gz ') file=discovery-payload ;;
    *) exit 64 ;;
esac
[ -f "${0%/*}/$file" ] || exit 1
exec /bin/cat "${0%/*}/$file"
"#;

const CANDIDATE: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(void) {
    const char *probe = getenv("CATE_DESKTOP_UPDATE_PROBE");
    const char *device = getenv("CATE_DESKTOP_DATA_ROOT");
    if (!probe || strcmp(probe, "1") || !device) return 2;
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
    return finished ? fclose(finished) : 6;
}
"#;
