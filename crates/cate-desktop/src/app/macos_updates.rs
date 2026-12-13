use cate_foundation::{
    EngineReleaseChannel,
    macos_app_update::{
        self, Activation, DesktopLaunchProfile, FeedSource, Installation, Phase, Result,
        VerifiedFeed,
    },
    open_archive_directory,
};
use std::{
    future::{Future, pending},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::time::{Instant, sleep, sleep_until, timeout_at};

const INSTALLATION_LOCK_RETRY: Duration = Duration::from_millis(250);

/// Explicit inputs for a managed installation and one durable feed record.
#[derive(Clone)]
pub struct DesktopAppUpdateConfig {
    pub installation: PathBuf,
    pub records: PathBuf,
    pub channel: EngineReleaseChannel,
    pub manifest_url: String,
    pub signature_url: String,
    pub feed_key: PathBuf,
    pub transfer_executable: PathBuf,
    pub interval: Duration,
    pub timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopAppUpdateState {
    Scheduled,
    Staging,
    RestartReady,
    HandedOff,
}

type StageCheck = Pin<Box<dyn Future<Output = Result<VerifiedFeed>> + Send>>;

enum State {
    Scheduled(Instant),
    Staging(StageCheck),
    Ready(Box<VerifiedFeed>),
    HandedOff,
}

/// Drives one app update until a verified replacement is ready for restart.
pub struct DesktopAppUpdates {
    config: Arc<DesktopAppUpdateConfig>,
    state: State,
}

impl DesktopAppUpdates {
    pub fn new(config: DesktopAppUpdateConfig) -> io::Result<Self> {
        let now = Instant::now();
        after(now, config.interval)?;
        after(now, config.timeout)?;
        Ok(Self {
            config: Arc::new(config),
            state: State::Scheduled(now),
        })
    }

    pub fn state(&self) -> DesktopAppUpdateState {
        match self.state {
            State::Scheduled(_) => DesktopAppUpdateState::Scheduled,
            State::Staging(_) => DesktopAppUpdateState::Staging,
            State::Ready(_) => DesktopAppUpdateState::RestartReady,
            State::HandedOff => DesktopAppUpdateState::HandedOff,
        }
    }

    /// Move the next scheduled check forward. An active operation keeps its
    /// original deadline, and a staged update keeps its restart receipt.
    pub fn check_now(&mut self) -> bool {
        let State::Scheduled(next) = &mut self.state else {
            return false;
        };
        *next = Instant::now();
        true
    }

    /// Follow another feed, with its own records, and check it now. A staged
    /// update stays: nothing checks again after staging.
    pub fn follow(
        &mut self,
        channel: EngineReleaseChannel,
        manifest_url: &str,
        signature_url: &str,
        records: PathBuf,
    ) -> bool {
        if !matches!(self.state, State::Scheduled(_) | State::Staging(_)) {
            return false;
        }
        self.config = Arc::new(DesktopAppUpdateConfig {
            channel,
            manifest_url: manifest_url.to_owned(),
            signature_url: signature_url.to_owned(),
            records,
            ..(*self.config).clone()
        });
        self.state = State::Scheduled(Instant::now());
        true
    }

    /// The product version of the staged update.
    pub fn staged_version(&self) -> Option<&str> {
        match &self.state {
            State::Ready(feed) => feed.candidate_version(),
            _ => None,
        }
    }

    /// Accept this app if it was installed while Cate quit.
    pub fn confirm_installed(&self) -> Result<bool> {
        Installation::open(&self.config.installation)?.confirm_installed()
    }

    /// Drop the current transfer and retry on the next scheduled check.
    /// Verified feed records already published by the update port are retained.
    pub fn cancel(&mut self) -> io::Result<bool> {
        if !matches!(self.state, State::Staging(_)) {
            return Ok(false);
        }
        self.state = State::Scheduled(after(Instant::now(), self.config.interval)?);
        Ok(true)
    }

    /// Drive discovery and staging. Dropping this poll keeps the same
    /// in-flight operation and deadline. A verified stage ends scheduling.
    pub async fn step(&mut self) -> Result {
        self.step_with(stage_update).await
    }

    async fn step_with<F>(&mut self, start: impl FnOnce(Arc<DesktopAppUpdateConfig>) -> F) -> Result
    where
        F: Future<Output = Result<VerifiedFeed>> + Send + 'static,
    {
        if let State::Scheduled(at) = self.state {
            if at > Instant::now() {
                sleep_until(at).await;
            }
            let deadline = after(Instant::now(), self.config.timeout)?;
            let job = start(self.config.clone());
            self.state = State::Staging(Box::pin(async move {
                timeout_at(deadline, job).await.map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "desktop app update deadline")
                })?
            }));
        }
        let State::Staging(job) = &mut self.state else {
            return pending().await;
        };
        match job.await {
            Ok(feed) => {
                self.state = State::Ready(Box::new(feed));
                Ok(())
            }
            Err(error) => {
                let now = Instant::now();
                self.state = State::Scheduled(now);
                self.state = State::Scheduled(after(now, self.config.interval)?);
                Err(error)
            }
        }
    }

    /// Transfer the staged release to the process responsible for restart.
    pub fn take_restart(&mut self) -> Option<DesktopAppRestart> {
        match std::mem::replace(&mut self.state, State::HandedOff) {
            State::Ready(feed) => Some(DesktopAppRestart {
                installation: self.config.installation.clone(),
                feed: *feed,
            }),
            previous => {
                self.state = previous;
                None
            }
        }
    }

    /// Recheck the current bundle pair without consuming the staged receipt.
    pub fn verify_restart(&self) -> Result<bool> {
        let State::Ready(feed) = &self.state else {
            return Ok(false);
        };
        macos_app_update::verify_online_stage(&self.config.installation, feed)?;
        Ok(true)
    }

    /// Reattempt staging the retained feed while leaving restart approval to
    /// the caller. Errors and cancellation preserve the exact ready receipt.
    pub async fn retry_ready_stage(&self) -> Result<bool> {
        let State::Ready(feed) = &self.state else {
            return Ok(false);
        };
        let deadline = after(Instant::now(), self.config.timeout)?;
        timeout_at(
            deadline,
            macos_app_update::restage_online(
                &self.config.installation,
                feed,
                &self.config.transfer_executable,
            ),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "desktop app restaging deadline"))??;
        Ok(true)
    }
}

fn after(now: Instant, duration: Duration) -> io::Result<Instant> {
    now.checked_add(duration)
        .filter(|deadline| *deadline > now)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid desktop app update timing",
            )
        })
}

async fn stage_update(config: Arc<DesktopAppUpdateConfig>) -> Result<VerifiedFeed> {
    // Activation relaunches the desktop before releasing the update lock.
    // Keep initial discovery under its existing deadline while that finishes.
    let restored = loop {
        match Installation::open(&config.installation) {
            Ok(installation) => break installation.restored_candidate()?,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::WouldBlock) =>
            {
                sleep(INSTALLATION_LOCK_RETRY).await;
            }
            Err(error) => return Err(error),
        }
    };
    let records = match restored {
        Some(candidate) => {
            let mut name = config
                .records
                .file_name()
                .ok_or("missing app feed record name")?
                .to_owned();
            name.push("-after-");
            name.push(candidate);
            config.records.with_file_name(name)
        }
        None => config.records.clone(),
    };
    let source = FeedSource {
        channel: config.channel,
        manifest_url: &config.manifest_url,
        signature_url: &config.signature_url,
        key: &config.feed_key,
        curl: &config.transfer_executable,
    };
    let feed = match std::fs::symlink_metadata(&records) {
        Ok(_) => {
            open_archive_directory(&records)?;
            if records.canonicalize()? != records {
                return Err("desktop app update records need a canonical private directory".into());
            }
            macos_app_update::load(
                &records.join("feed.json"),
                &records.join("feed.sig"),
                source.key,
                source.channel,
            )?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            macos_app_update::fetch_for_staging(&config.installation, &source, &records).await?
        }
        Err(error) => return Err(error.into()),
    };
    macos_app_update::stage_online(&config.installation, feed, source.curl).await
}

/// The exact staged feed, retained for verified activation. The running app
/// releases its installation lease before the restart owner activates it.
pub struct DesktopAppRestart {
    installation: PathBuf,
    feed: VerifiedFeed,
}

impl DesktopAppRestart {
    /// Install the staged app while Cate quits, without starting it.
    pub fn install(self) -> Result<Phase> {
        macos_app_update::install_feed(&self.installation, self.feed)
    }

    pub async fn activate(
        self,
        data: &Path,
        engines: &Path,
        release_key: &Path,
    ) -> Result<Activation> {
        macos_app_update::activate_feed(&self.installation, self.feed, data, engines, release_key)
            .await
    }

    pub async fn activate_with_profile(
        self,
        data: &Path,
        engines: &Path,
        release_key: &Path,
        profile: &DesktopLaunchProfile,
    ) -> Result<Activation> {
        macos_app_update::activate_feed_with_profile(
            &self.installation,
            self.feed,
            data,
            engines,
            release_key,
            profile,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::{SigningKey, prepare_private_directory};
    use cate_test_support::TestRun;
    use std::sync::atomic::{AtomicBool, Ordering};

    const INTERVAL: Duration = Duration::from_secs(12);
    const TIMEOUT: Duration = Duration::from_secs(8);

    fn owner(root: &Path) -> DesktopAppUpdates {
        DesktopAppUpdates::new(DesktopAppUpdateConfig {
            installation: root.join("install"),
            records: root.join("records"),
            channel: EngineReleaseChannel::Stable,
            manifest_url: "https://feed.invalid/app.json".into(),
            signature_url: "https://feed.invalid/app.sig".into(),
            feed_key: root.join("feed-key"),
            transfer_executable: root.join("no-transfer"),
            interval: INTERVAL,
            timeout: TIMEOUT,
        })
        .unwrap()
    }

    fn signed_records(config: &DesktopAppUpdateConfig, version_bound: bool) {
        signed_records_with(config, |manifest| {
            if !version_bound {
                manifest["format"] = 1.into();
                manifest.as_object_mut().unwrap().remove("versions");
            }
        });
    }

    fn signed_records_with(
        config: &DesktopAppUpdateConfig,
        edit: impl FnOnce(&mut serde_json::Value),
    ) {
        let target = if cfg!(target_arch = "aarch64") {
            "aarch64-apple-darwin"
        } else {
            "x86_64-apple-darwin"
        };
        let mut manifest = serde_json::json!({
            "format": 1,
            "channel": "stable",
            "target": target,
            "pins": {"previous": "a".repeat(40), "candidate": "b".repeat(40)}
        });
        manifest["format"] = 2.into();
        manifest["versions"] = serde_json::json!({"previous": "1.0.0", "candidate": "1.1.0"});
        edit(&mut manifest);
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let signature = key
            .sign(&macos_app_update::signing_message(&bytes))
            .unwrap();
        prepare_private_directory(&config.records).unwrap();
        std::fs::write(config.records.join("feed.json"), bytes).unwrap();
        std::fs::write(config.records.join("feed.sig"), signature).unwrap();
        std::fs::write(&config.feed_key, key.public_key()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn interrupted_poll_keeps_original_check_and_deadline() {
        let fixture = TestRun::new().unwrap();
        let mut updates = owner(fixture.root());
        let began = Instant::now();
        let mut check = Box::pin(updates.step_with(|_| pending()));
        tokio::select! {
            _ = &mut check => panic!("a pending stage finished without a reply"),
            () = tokio::time::sleep(Duration::from_secs(3)) => {}
        }
        drop(check);
        assert_eq!(updates.state(), DesktopAppUpdateState::Staging);
        assert!(!updates.check_now());
        let error = updates
            .step_with(|_| async {
                panic!("a second stage started instead of retaining the first")
            })
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::TimedOut
        );
        assert!((TIMEOUT..TIMEOUT + Duration::from_millis(5)).contains(&began.elapsed()));
        let retry = Instant::now();
        updates
            .step_with(|_| async { Err("injected stage failure".into()) })
            .await
            .unwrap_err();
        assert!((INTERVAL..INTERVAL + Duration::from_millis(5)).contains(&retry.elapsed()));
        assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
        assert!(updates.take_restart().is_none());
    }

    struct Transfer(Arc<AtomicBool>);

    impl Drop for Transfer {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_cancel_drops_transfer_and_restart_handoff_is_single_use() {
        let fixture = TestRun::new().unwrap();
        let mut updates = owner(fixture.root());
        let dropped = Arc::new(AtomicBool::new(false));
        let transfer = Transfer(dropped.clone());
        let mut check = Box::pin(updates.step_with(|_| async move {
            let _owner = transfer;
            pending().await
        }));
        tokio::select! {
            _ = &mut check => panic!("the owned transfer finished unexpectedly"),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        drop(check);
        assert!(!dropped.load(Ordering::Relaxed));
        assert!(updates.cancel().unwrap());
        assert!(dropped.load(Ordering::Relaxed));
        assert!(!updates.cancel().unwrap());

        signed_records(&updates.config, true);
        assert!(updates.check_now());
        let began = Instant::now();
        updates
            .step_with(|config| async move {
                macos_app_update::load(
                    &config.records.join("feed.json"),
                    &config.records.join("feed.sig"),
                    &config.feed_key,
                    config.channel,
                )
            })
            .await
            .unwrap();
        assert_eq!(began.elapsed(), Duration::ZERO);
        assert_eq!(updates.state(), DesktopAppUpdateState::RestartReady);
        assert!(!updates.check_now());
        assert!(updates.take_restart().is_some());
        assert!(updates.take_restart().is_none());
        assert_eq!(updates.state(), DesktopAppUpdateState::HandedOff);
    }

    #[tokio::test]
    async fn saved_feed_is_reverified_and_requires_a_signed_version_transition() {
        let fixture = TestRun::new().unwrap();
        let canonical = fixture.root().canonicalize().unwrap();
        let mut updates = owner(&canonical);
        prepare_private_directory(&updates.config.installation).unwrap();
        signed_records(&updates.config, false);
        let error = updates.step().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "online desktop app staging requires a version-bound feed"
        );
        std::fs::write(updates.config.records.join("feed.sig"), [0; 64]).unwrap();
        assert!(updates.check_now());
        let error = updates.step().await.unwrap_err();
        assert!(error.to_string().contains("signature verification failed"));
        assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    }

    #[tokio::test]
    async fn a_feed_that_does_not_advance_the_installed_version_is_up_to_date() {
        let fixture = TestRun::new().unwrap();
        let canonical = fixture.root().canonicalize().unwrap();
        let mut updates = owner(&canonical);
        prepare_private_directory(&updates.config.installation).unwrap();
        let contents = updates.config.installation.join("Cate.app/Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleShortVersionString</key><string>1.1.0</string></dict></plist>
"#,
        )
        .unwrap();
        signed_records_with(&updates.config, |manifest| {
            manifest["archive"] = serde_json::json!({
                "url": "https://feed.invalid/app.tar.gz",
                "size": 1,
                "sha256": "0".repeat(64),
            });
        });
        let error = updates.step().await.unwrap_err();
        assert!(
            error.downcast_ref::<macos_app_update::UpToDate>().is_some(),
            "{error}"
        );
        assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    }

    #[tokio::test(start_paused = true)]
    async fn initial_check_resumes_when_relaunch_releases_the_installation_lock() {
        let fixture = TestRun::new().unwrap();
        let canonical = fixture.root().canonicalize().unwrap();
        let mut updates = owner(&canonical);
        prepare_private_directory(&updates.config.installation).unwrap();
        signed_records(&updates.config, false);
        let activation = Installation::open(&updates.config.installation).unwrap();
        let started = Instant::now();
        let mut attempt = Box::pin(updates.step());
        tokio::select! {
            result = &mut attempt => panic!("contention ended the check: {result:?}"),
            () = sleep(Duration::from_secs(1)) => {}
        }
        drop(attempt);
        assert_eq!(updates.state(), DesktopAppUpdateState::Staging);
        drop(activation);

        let error = updates.step().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "online desktop app staging requires a version-bound feed"
        );
        assert!(started.elapsed() < INTERVAL);
        assert_eq!(updates.state(), DesktopAppUpdateState::Scheduled);
    }
}
