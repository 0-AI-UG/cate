use super::{
    CANDIDATE, DesktopAppUpdateState, EXECUTABLE, EngineReleaseChannel, Layout, PREVIOUS,
    code_hash, managed_app_exchange, managed_app_launch, signed_app, updater,
};
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    time::Duration,
};
use tokio::time::timeout;

#[tokio::test]
async fn signed_startup_discovery_retries_failed_checks_and_stops_once_staged() {
    let layout = Layout::new().await;
    let previous = layout.install("1.0.0", PREVIOUS);
    let candidate = layout.publish("1.1.0-beta.2", CANDIDATE);
    let origin = &layout.origin.root;
    let feed = fs::read(origin.join("feed.json")).unwrap();
    let signature = fs::read(origin.join("feed.sig")).unwrap();
    fs::remove_file(origin.join("feed.json")).unwrap();
    let mut updates = layout.controller(EngineReleaseChannel::Beta);

    let busy = updater::Installation::open(&layout.app, &layout.state).unwrap();
    // The automatic check keeps its original operation and waits for the real lock.
    assert!(
        timeout(Duration::from_millis(100), updates.step())
            .await
            .is_err()
    );
    assert_eq!(updates.state(), DesktopAppUpdateState::Staging);
    assert!(!updates.check_now());
    assert!(layout.origin.requests().is_empty());
    drop(busy);
    let error = updates.step().await.unwrap_err();
    assert!(
        error.to_string().contains("metadata transfer failed"),
        "{error}"
    );
    assert_eq!(layout.origin.requests(), ["/feed.json"]);
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(!layout.staged().exists());

    fs::write(origin.join("feed.json"), &feed).unwrap();
    fs::write(origin.join("feed.sig"), [0; 64]).unwrap();
    assert!(updates.check_now());
    let error = updates.step().await.unwrap_err();
    // A feed whose signature does not match yet is one being published.
    assert!(
        error.to_string().contains("still being published"),
        "{error}"
    );
    assert!(!layout.state.join("feed.json").exists());
    assert!(!layout.staged().exists());

    fs::write(origin.join("feed.sig"), &signature).unwrap();
    let mut stable = layout.controller(EngineReleaseChannel::Stable);
    let error = stable.step().await.unwrap_err();
    assert!(error.to_string().contains("requested channel"), "{error}");
    assert!(!layout.staged().exists());

    let correct = fs::read(origin.join("candidate.tar.gz")).unwrap();
    let mut changed = correct.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(origin.join("candidate.tar.gz"), changed).unwrap();
    assert!(updates.check_now());
    let error = updates.step().await.unwrap_err();
    assert!(error.to_string().contains("signed digest"), "{error}");
    assert!(!layout.staged().exists());
    assert_eq!(code_hash(&layout.app), previous);

    fs::write(origin.join("candidate.tar.gz"), correct).unwrap();
    let running = layout.launch_lease();
    assert!(updates.check_now());
    updates.step().await.unwrap();
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    assert_eq!(code_hash(&layout.app), previous);
    assert_eq!(code_hash(&layout.staged()), candidate);
    assert_eq!(fs::read(layout.state.join("feed.json")).unwrap(), feed);
    assert!(
        matches!(managed_app_exchange(&layout.state), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
    );
    assert!(!layout.state.join("journal.json").exists());

    let requests = layout.origin.requests();
    assert!(!updates.check_now());
    assert!(
        timeout(Duration::from_millis(100), updates.step())
            .await
            .is_err()
    );
    assert_eq!(layout.origin.requests(), requests);
    assert!(updates.verify_restart().unwrap());
    drop(running);
    assert!(updates.take_restart().is_some());
    assert!(updates.take_restart().is_none());
}

#[tokio::test]
async fn a_newer_release_replaces_an_older_staged_one() {
    let layout = Layout::new().await;
    layout.install("1.0.0", PREVIOUS);
    let older = layout.publish("1.1.0", CANDIDATE);
    layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap();
    assert_eq!(code_hash(&layout.staged()), older);

    let newer = layout.publish("1.2.0", CANDIDATE);
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    updates.step().await.unwrap();
    assert_eq!(code_hash(&layout.staged()), newer);
    assert!(updates.verify_restart().unwrap());
}

#[tokio::test]
async fn a_staged_update_is_offered_again_without_a_network() {
    let layout = Layout::new().await;
    layout.install("1.0.0", PREVIOUS);
    let candidate = layout.publish("1.1.0", CANDIDATE);
    layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap();
    fs::remove_file(layout.origin.root.join("feed.json")).unwrap();

    let mut offline = layout.controller(EngineReleaseChannel::Beta);
    offline.step().await.unwrap();
    assert!(offline.verify_restart().unwrap());
    assert_eq!(code_hash(&layout.staged()), candidate);

    // The saved feed is verified like a downloaded one.
    fs::write(layout.state.join("feed.sig"), [0; 64]).unwrap();
    let error = layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("metadata transfer failed"),
        "{error}"
    );
}

/// An interrupted exchange: the journal is written, nothing moved yet.
async fn pending(layout: &Layout) -> updater::Pins {
    let pins = updater::Pins {
        previous: layout.install("1.0.0", PREVIOUS),
        candidate: layout.publish("1.1.0", CANDIDATE),
    };
    layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap();
    updater::Installation::open(&layout.app, &layout.state)
        .unwrap()
        .prepare_exchange(pins.clone())
        .unwrap();
    pins
}

#[tokio::test]
async fn a_stale_pending_journal_preserves_a_manually_advanced_signed_installation() {
    let layout = Layout::new().await;
    layout.install("1.0.0", PREVIOUS);
    let candidate = layout.publish("1.1.0", CANDIDATE);
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    updates.step().await.unwrap();
    let pins = updater::Pins {
        previous: code_hash(&layout.app),
        candidate: candidate.clone(),
    };
    updater::Installation::open(&layout.app, &layout.state)
        .unwrap()
        .prepare_exchange(pins.clone())
        .unwrap();
    let journal = fs::read(layout.state.join("journal.json")).unwrap();
    let saved = layout.applications.join("original.app");
    fs::rename(&layout.app, &saved).unwrap();
    // This manual upgrade advances the previous build but is older than the
    // signed candidate, so it cannot complete the pending update.
    let advanced = signed_app(&layout.app, "1.0.5", "int main(void) { return 43; }");

    let verify = updates.verify_restart().unwrap_err();
    assert!(
        verify.to_string().contains("recover the pending"),
        "{verify}"
    );
    let retry = updates.retry_ready_stage().await.unwrap_err();
    assert!(retry.to_string().contains("recover the pending"), "{retry}");
    assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
    let discovery = layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap_err();
    assert!(
        discovery.to_string().contains("recover the pending"),
        "{discovery}"
    );
    assert_eq!(
        fs::read(layout.state.join("journal.json")).unwrap(),
        journal
    );
    assert_eq!(code_hash(&layout.app), advanced);
    assert_eq!(code_hash(&layout.staged()), candidate);

    fs::remove_dir_all(&layout.app).unwrap();
    fs::rename(saved, &layout.app).unwrap();
    let managed = updater::Installation::open(&layout.app, &layout.state).unwrap();
    assert_eq!(
        managed
            .apply(updater::Action::Rollback, pins.clone())
            .unwrap(),
        updater::Phase::Restored
    );
    drop(managed);
    assert!(updater::Installation::was_restored(&layout.app, &layout.state).unwrap());
    assert_eq!(code_hash(&layout.app), pins.previous);
    assert_eq!(code_hash(&layout.staged()), candidate);
}

#[tokio::test]
async fn a_manually_advanced_installation_retires_the_older_pending_update() {
    let layout = Layout::new().await;
    pending(&layout).await;
    fs::remove_dir_all(&layout.app).unwrap();
    let advanced = signed_app(&layout.app, "1.2.0", "int main(void) { return 43; }");
    let mut restarted = layout.controller(EngineReleaseChannel::Beta);
    let error = restarted.step().await.unwrap_err();
    assert!(
        error.downcast_ref::<updater::UpToDate>().is_some(),
        "{error}"
    );
    assert_eq!(code_hash(&layout.app), advanced);
    assert!(restarted.take_restart().is_none());
    assert!(!layout.state.join("journal.json").exists());
}

#[tokio::test]
async fn an_interrupted_activation_is_settled_at_the_next_start() {
    // Nothing was exchanged: the journal goes and the update is offered again.
    let layout = Layout::new().await;
    let pins = pending(&layout).await;
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    updates.step().await.unwrap();
    assert!(updates.verify_restart().unwrap());
    assert!(!layout.state.join("journal.json").exists());

    // The new app is in place and is the one that checks: it did start.
    let installation = updater::Installation::open(&layout.app, &layout.state).unwrap();
    assert_eq!(
        installation
            .apply(updater::Action::Replace, pins.clone())
            .unwrap(),
        updater::Phase::Pending
    );
    drop(installation);
    let error = layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already completed"), "{error}");
    assert_eq!(code_hash(&layout.app), pins.candidate);
    assert!(!layout.staged().exists());
}

#[tokio::test]
async fn postponed_beta_restart_reuses_exact_stage_and_a_spawn_failure_rolls_it_back() {
    let layout = Layout::new().await;
    let previous = layout.install("2.0.0", PREVIOUS);
    let beta = layout.publish("2.1.0-beta.2", CANDIDATE);
    let running = layout.launch_lease();
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    updates.step().await.unwrap();
    assert!(updates.verify_restart().unwrap());
    let staged = fs::metadata(layout.staged()).unwrap().ino();
    let requests = layout.origin.requests();
    assert_eq!(requests, ["/feed.json", "/feed.sig", "/candidate.tar.gz"]);
    // Close the owner without granting a restart. Startup must rediscover the
    // exact staged candidate without exchanging either bundle or refetching.
    drop(updates);
    let mut reopened = layout.controller(EngineReleaseChannel::Beta);
    reopened.step().await.unwrap();
    assert!(reopened.verify_restart().unwrap());
    assert_eq!(
        layout.origin.requests(),
        [requests, vec!["/feed.json".into(), "/feed.sig".into()]].concat()
    );
    assert_eq!(fs::metadata(layout.staged()).unwrap().ino(), staged);
    assert_eq!(code_hash(&layout.app), previous);
    assert!(!layout.state.join("journal.json").exists());

    let restart = reopened.take_restart().unwrap();
    // The pinned signed Mach-O is unchanged, but the kernel must refuse spawn
    // because this private fixture executable has no execute bit.
    fs::set_permissions(
        layout.staged().join(EXECUTABLE),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    drop(running);
    let rolled_back = layout.activate(restart).await;
    assert_eq!(rolled_back.phase, updater::Phase::Restored);
    let observation = serde_json::to_value(rolled_back).unwrap();
    assert_eq!(observation["previousRelaunched"], true);
    let error = observation["startupError"].as_str().unwrap();
    assert!(error.contains("Permission denied"), "{error}");
    assert!(!layout.data.join("candidate-runs").exists());
    layout.wait_for("previous-relaunched", b"previous\n").await;
    assert_eq!(code_hash(&layout.app), previous);
    assert_eq!(code_hash(&layout.staged()), beta);
    let restored = updater::Installation::open(&layout.app, &layout.state).unwrap();
    assert_eq!(restored.restored_candidate().unwrap(), Some(beta));
}

#[tokio::test]
async fn a_running_app_is_not_exchanged() {
    let layout = Layout::new().await;
    let previous = layout.install("1.0.0", PREVIOUS);
    layout.publish("1.1.0", CANDIDATE);
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    updates.step().await.unwrap();
    let running = managed_app_launch(&layout.app.join(EXECUTABLE), &layout.state)
        .unwrap()
        .unwrap();
    let error = updates
        .take_restart()
        .unwrap()
        .activate(&layout.data, &layout.engines, &layout.release_key)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("still running"), "{error}");
    assert_eq!(code_hash(&layout.app), previous);
    drop(running);
}

#[tokio::test]
async fn a_manual_check_during_the_retry_interval_runs_once_without_scheduling_a_second_transfer() {
    let layout = Layout::new().await;
    let unchanged = layout.install("1.0.0", PREVIOUS);
    let mut updates = layout.controller(EngineReleaseChannel::Stable);

    let failure = updates.step().await.unwrap_err();
    assert!(failure.to_string().contains("metadata transfer failed"));
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert_eq!(layout.origin.requests(), ["/feed.json"]);
    assert!(
        timeout(Duration::from_millis(80), updates.step())
            .await
            .is_err(),
        "the regular retry interval has not elapsed"
    );
    assert_eq!(layout.origin.requests(), ["/feed.json"]);

    assert!(updates.check_now());
    let manual = timeout(Duration::from_secs(3), updates.step())
        .await
        .expect("manual check must interrupt the regular retry interval")
        .unwrap_err();
    assert!(manual.to_string().contains("metadata transfer failed"));
    assert_eq!(layout.origin.requests(), ["/feed.json", "/feed.json"]);
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(
        timeout(Duration::from_millis(80), updates.step())
            .await
            .is_err(),
        "manual check completion must restore ordinary retry scheduling"
    );
    assert_eq!(layout.origin.requests(), ["/feed.json", "/feed.json"]);
    assert!(updates.take_restart().is_none());
    assert!(!layout.staged().exists());
    assert_eq!(code_hash(&layout.app), unchanged);
}

#[tokio::test]
async fn an_installation_with_no_pending_update_has_no_recovery_or_restart() {
    let layout = Layout::new().await;
    let hash = layout.install("1.2.2", PREVIOUS);
    let inode = fs::metadata(&layout.app).unwrap().ino();
    let running = layout.launch_lease();

    assert!(!updater::Installation::was_restored(&layout.app, &layout.state).unwrap());
    assert_eq!(
        updater::Installation::open(&layout.app, &layout.state)
            .unwrap()
            .restored_candidate()
            .unwrap(),
        None
    );
    let mut updates = layout.controller(EngineReleaseChannel::Stable);
    assert!(!updates.verify_restart().unwrap());
    assert!(updates.take_restart().is_none());
    assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    assert!(!layout.state.join("journal.json").exists());
    assert!(!layout.staged().exists());
    assert_eq!(fs::metadata(&layout.app).unwrap().ino(), inode);
    assert_eq!(code_hash(&layout.app), hash);
    drop(running);
}

#[tokio::test]
async fn an_app_that_cannot_update_itself_says_why() {
    let layout = Layout::new().await;
    layout.install("1.0.0", PREVIOUS);
    fs::create_dir_all(&layout.state).unwrap();
    assert_eq!(updater::blocked(&layout.app, &layout.state), None);

    let translocated = layout.root.join("AppTranslocation/1/d/Cate Beta.app");
    fs::create_dir_all(&translocated).unwrap();
    assert_eq!(
        updater::blocked(&translocated, &layout.state),
        Some(updater::Blocked::MoveToApplications)
    );
    // Another volume than the data folder, read-only like a disk image.
    assert_eq!(
        updater::blocked(
            std::path::Path::new("/System/Applications/Calculator.app"),
            &layout.state
        ),
        Some(updater::Blocked::MoveToApplications)
    );
    fs::set_permissions(&layout.applications, fs::Permissions::from_mode(0o555)).unwrap();
    assert_eq!(
        updater::blocked(&layout.app, &layout.state),
        Some(updater::Blocked::NoWriteAccess)
    );
    fs::set_permissions(&layout.applications, fs::Permissions::from_mode(0o775)).unwrap();
}

#[tokio::test]
async fn a_refused_swap_brings_the_app_back_and_asks_for_a_manual_update() {
    let layout = Layout::new().await;
    let previous = layout.install("1.0.0", PREVIOUS);
    layout.publish("1.1.0", CANDIDATE);
    let mut updates = layout.controller(EngineReleaseChannel::Beta);
    updates.step().await.unwrap();
    let restart = updates.take_restart().unwrap();
    // As when macOS protects the installed app.
    fs::set_permissions(&layout.applications, fs::Permissions::from_mode(0o555)).unwrap();
    let refused = restart
        .activate(&layout.data, &layout.engines, &layout.release_key)
        .await;
    fs::set_permissions(&layout.applications, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(refused.is_err());
    layout.wait_for("previous-relaunched", b"previous\n").await;
    assert_eq!(code_hash(&layout.app), previous);
    assert_eq!(
        updater::blocked(&layout.app, &layout.state),
        Some(updater::Blocked::NoWriteAccess)
    );
    // The app a person installs over it updates itself again.
    fs::remove_dir_all(&layout.app).unwrap();
    layout.install("1.1.0", PREVIOUS);
    assert_eq!(updater::blocked(&layout.app, &layout.state), None);
}

#[tokio::test]
async fn an_archive_with_a_link_is_not_staged() {
    let layout = Layout::new().await;
    layout.install("1.0.0", PREVIOUS);
    layout.publish("1.1.0", CANDIDATE);
    let archive = layout.origin.root.join("candidate.tar.gz");
    let gzip = flate2::write::GzEncoder::new(
        fs::File::create(&archive).unwrap(),
        flate2::Compression::fast(),
    );
    let mut tar = tar::Builder::new(gzip);
    tar.append_dir("Cate Beta.app", &layout.app).unwrap();
    let mut link = tar::Header::new_ustar();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    link.set_mode(0o777);
    tar.append_link(&mut link, "Cate Beta.app/unsafe", "../../outside")
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap();

    let bytes = fs::read(&archive).unwrap();
    let mut feed: serde_json::Value =
        serde_json::from_slice(&fs::read(layout.origin.root.join("feed.json")).unwrap()).unwrap();
    feed["archive"]["size"] = bytes.len().into();
    feed["archive"]["sha256"] = cate_foundation::sha256_hex(&bytes).into();
    layout.sign(&serde_json::to_vec(&feed).unwrap());
    let error = layout
        .controller(EngineReleaseChannel::Beta)
        .step()
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("only regular files and directories"),
        "{error}"
    );
    assert!(!layout.staged().exists());
}
