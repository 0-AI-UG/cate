use super::{
    settings,
    worker::{Screen, Snapshot},
};
use cate_desktop::{
    DesktopAppRestart, DesktopAppUpdateConfig, DesktopAppUpdateState, DesktopAppUpdates,
};
use cate_foundation::{
    EngineReleaseChannel,
    macos_app_update::{DesktopLaunchProfile, UpToDate},
    paths::DataPaths,
    prepare_private_directory,
};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
use rustix::fs::{Mode, OFlags, open};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};
use tokio::sync::{mpsc, watch};

const SETTINGS_LIMIT: u64 = 8192;
const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
const STAGE_TIMEOUT: Duration = Duration::from_secs(360);

pub(super) fn stop_for_restart() {
    let main_thread = MainThreadMarker::new().expect("app update runs on the main thread");
    let app = NSApplication::sharedApplication(main_thread);
    let wake = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        Default::default(),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("AppKit can create an application-defined event");
    // AppKit checks the stop flag after dispatching an event. This callback
    // comes from the update worker and may run between native events.
    app.stop(None);
    app.postEvent_atStart(&wake, true);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FeedSettings {
    channel: EngineReleaseChannel,
    manifest_url: String,
    signature_url: String,
    feed_key: PathBuf,
    /// The feed of Settings › Updates › Receive beta builds, signed with the
    /// same key.
    #[serde(default)]
    beta: Option<FeedAddress>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FeedAddress {
    manifest_url: String,
    signature_url: String,
}

/// The installation's own feed and its beta feed.
struct Feeds {
    channel: EngineReleaseChannel,
    own: FeedAddress,
    beta: Option<FeedAddress>,
    records: PathBuf,
}

impl Feeds {
    /// Follow the beta feed, or the installation's own one again.
    fn follow(&self, controller: &mut DesktopAppUpdates, beta: bool) {
        let (channel, feed, records) = match self.beta.as_ref().filter(|_| beta) {
            Some(feed) => (EngineReleaseChannel::Beta, feed, "beta-"),
            None => (self.channel, &self.own, ""),
        };
        let records = self
            .records
            .join(format!("{records}{}", env!("CARGO_PKG_VERSION")));
        controller.follow(channel, &feed.manifest_url, &feed.signature_url, records);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Checking,
    Ready,
    RestartBlocked,
    Restaging,
    Restarting,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Restart,
    RetryStage,
    /// Run the scheduled check now (Check for Updates…).
    CheckNow,
}

/// What a check asked for with Check for Updates… found (legacy manual
/// `up-to-date` and `error` statuses).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CheckOutcome {
    /// A newer release was staged; its restart dialog shows.
    Staged,
    UpToDate,
    Failed(String),
}

pub(super) struct Controls {
    pub status: watch::Receiver<Status>,
    pub actions: mpsc::Sender<Action>,
    /// The outcome of each check that a Check for Updates… request started
    /// or joined. Scheduled checks do not publish here.
    pub checked: watch::Receiver<Option<CheckOutcome>>,
    /// The staged release's version, once there is one.
    version: Arc<OnceLock<String>>,
    /// Whether this installation names a beta feed.
    pub beta_feed: bool,
    /// Later in any window puts the staged update off in every window
    /// (legacy `dismissedUpdateVersion` lives in the main process).
    dismissed: Arc<AtomicBool>,
    /// This window's dismissal as last seen, so only a new Later counts.
    seen_dismissed: AtomicBool,
}

impl Controls {
    /// Queue the already staged update for restart.
    pub fn request_restart(&self) -> bool {
        *self.status.borrow() == Status::Ready && self.actions.try_send(Action::Restart).is_ok()
    }

    /// The staged release's version.
    pub fn version(&self) -> Option<&str> {
        self.version.get().map(String::as_str)
    }

    /// Whether this window shows the staged update dialog.
    pub fn ready_dialog_visible(
        &self,
        dismissed: bool,
        restart_requested: bool,
        restart_after_back: bool,
    ) -> bool {
        if dismissed && !self.seen_dismissed.swap(dismissed, Ordering::Relaxed) {
            self.dismissed.store(true, Ordering::Relaxed);
        } else {
            self.seen_dismissed.store(dismissed, Ordering::Relaxed);
        }
        !self.dismissed.load(Ordering::Relaxed)
            && !restart_requested
            && !restart_after_back
            && *self.status.borrow() == Status::Ready
    }

    /// The next manual check outcome: take this before `check_now` and
    /// wait for its change.
    pub fn next_check_outcome(&self) -> watch::Receiver<Option<CheckOutcome>> {
        let mut checked = self.checked.clone();
        checked.mark_unchanged();
        checked
    }

    /// Check for Updates…: reopens a staged update's dialog, else asks the
    /// worker to check now. True when the dialog reopened.
    pub fn check_now(&self, dismissed: &mut bool) -> bool {
        if self.reopen_ready_dialog(dismissed) {
            return true;
        }
        let _ = self.actions.try_send(Action::CheckNow);
        false
    }

    /// Reopen an already staged update from the sidebar.
    pub fn reopen_ready_dialog(&self, dismissed: &mut bool) -> bool {
        if *self.status.borrow() != Status::Ready {
            return false;
        }
        *dismissed = false;
        self.seen_dismissed.store(false, Ordering::Relaxed);
        self.dismissed.store(false, Ordering::Relaxed);
        true
    }

    /// The same update for another main window.
    pub fn for_new_window(&self) -> Self {
        Self {
            status: self.status.clone(),
            actions: self.actions.clone(),
            checked: self.checked.clone(),
            version: Arc::clone(&self.version),
            beta_feed: self.beta_feed,
            dismissed: Arc::clone(&self.dismissed),
            seen_dismissed: AtomicBool::new(false),
        }
    }
}

pub(super) struct UpdateWorker {
    pub controls: Controls,
    pub thread: JoinHandle<Option<Restart>>,
}

struct LaunchPaths {
    data: PathBuf,
    engines: PathBuf,
    release_key: PathBuf,
    profile: DesktopLaunchProfile,
}

pub(super) struct Restart {
    release: DesktopAppRestart,
    launch: LaunchPaths,
    /// Restart now, or an install while Cate quits.
    relaunch: bool,
}

impl Restart {
    pub fn activate(self) -> io::Result<()> {
        if !self.relaunch {
            return self
                .release
                .install()
                .map(|_| ())
                .map_err(|error| io::Error::other(error.to_string()));
        }
        runtime()?
            .block_on(self.release.activate_with_profile(
                &self.launch.data,
                &self.launch.engines,
                &self.launch.release_key,
                &self.launch.profile,
            ))
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(())
    }
}

pub(super) fn start(
    executable: &Path,
    workspace: watch::Receiver<Snapshot>,
    closing: watch::Receiver<bool>,
) -> io::Result<Option<UpdateWorker>> {
    let Some((config, launch, feeds)) = load(executable)? else {
        return Ok(None);
    };
    let mut controller = DesktopAppUpdates::new(config)?;
    let runtime = runtime()?;
    let (status, observed) = watch::channel(Status::Checking);
    let (actions, incoming) = mpsc::channel(1);
    let (checks, checked) = watch::channel(None);
    let version = Arc::new(OnceLock::new());
    let staged = Arc::clone(&version);
    let beta_feed = feeds.beta.is_some();
    let thread = std::thread::Builder::new()
        .name("cate-desktop-update".into())
        .spawn(move || {
            runtime.block_on(drive(
                &mut controller,
                launch,
                &feeds,
                &staged,
                workspace,
                closing,
                status,
                incoming,
                checks,
            ))
        })?;
    Ok(Some(UpdateWorker {
        controls: Controls {
            status: observed,
            actions,
            checked,
            version,
            beta_feed,
            dismissed: Arc::default(),
            seen_dismissed: AtomicBool::new(false),
        },
        thread,
    }))
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

#[allow(clippy::too_many_arguments)]
async fn drive(
    controller: &mut DesktopAppUpdates,
    launch: LaunchPaths,
    feeds: &Feeds,
    version: &OnceLock<String>,
    mut workspace: watch::Receiver<Snapshot>,
    mut closing: watch::Receiver<bool>,
    status: watch::Sender<Status>,
    mut incoming: mpsc::Receiver<Action>,
    checks: watch::Sender<Option<CheckOutcome>>,
) -> Option<Restart> {
    // Whether a Check for Updates… request waits for the current check.
    let mut manual = false;
    tokio::select! {
        biased;
        _ = closing.wait_for(|closing| *closing) => return None,
        ready = workspace.wait_for(|snapshot| !matches!(&snapshot.screen, Screen::Starting)) => {
            if !ready.is_ok_and(|snapshot| !matches!(&snapshot.screen, Screen::Unavailable)) {
                return None;
            }
        }
    }
    match controller.confirm_installed() {
        Ok(true) => eprintln!("cate-desktop: the update installed at the last quit is running"),
        Ok(false) => {}
        Err(error) => eprintln!("cate-desktop update confirmation: {error}"),
    }
    let mut beta = feeds.beta.is_some() && workspace.borrow().beta_updates;
    if beta {
        feeds.follow(controller, beta);
    }
    let mut preferences = workspace.clone();
    loop {
        tokio::select! {
            biased;
            () = async { let _ = closing.wait_for(|closing| *closing).await; } => {
                return install_on_quit(controller, launch);
            }
            () = async {
                if feeds.beta.is_none()
                    || preferences.wait_for(|snapshot| snapshot.beta_updates != beta).await.is_err()
                {
                    std::future::pending::<()>().await;
                }
            } => {
                beta = !beta;
                feeds.follow(controller, beta);
            }
            request = incoming.recv() => {
                let request = request?;
                let previous = *status.borrow();
                if matches!(request, Action::CheckNow) {
                    manual |= controller.check_now()
                        || controller.state() == DesktopAppUpdateState::Staging;
                    continue;
                }
                if !matches!(&workspace.borrow().screen, Screen::Welcome) {
                    status.send_replace(previous);
                    continue;
                }
                if matches!(request, Action::RetryStage) && previous == Status::RestartBlocked {
                    status.send_replace(Status::Restaging);
                    let result = tokio::select! {
                        biased;
                        _ = closing.wait_for(|closing| *closing) => None,
                        result = controller.retry_ready_stage() => Some(result),
                    };
                    let Some(result) = result else {
                        return install_on_quit(controller, launch);
                    };
                    match result {
                        Ok(true) => { status.send_replace(Status::Ready); }
                        Ok(false) => { status.send_replace(Status::Checking); }
                        Err(error) => {
                            eprintln!("cate-desktop update restaging: {error}");
                            status.send_replace(Status::RestartBlocked);
                        }
                    }
                    continue;
                }
                if !matches!(request, Action::Restart) || previous != Status::Ready {
                    status.send_replace(previous);
                    continue;
                }
                match controller.verify_restart() {
                    Ok(true) => {
                        if *closing.borrow() {
                            return install_on_quit(controller, launch);
                        }
                        if matches!(&workspace.borrow().screen, Screen::Welcome)
                            && let Some(release) = controller.take_restart()
                        {
                            status.send_replace(Status::Restarting);
                            return Some(Restart { release, launch, relaunch: true });
                        }
                        status.send_replace(Status::Ready);
                    }
                    Ok(false) => { status.send_replace(Status::Checking); }
                    Err(error) => {
                        eprintln!("cate-desktop update restart: {error}");
                        status.send_replace(Status::RestartBlocked);
                    }
                }
            }
            result = controller.step() => {
                let outcome = match result {
                    Ok(()) => {
                        if let Some(staged) = controller.staged_version() {
                            let _ = version.set(staged.to_owned());
                        }
                        status.send_replace(Status::Ready);
                        CheckOutcome::Staged
                    }
                    Err(error) => {
                        eprintln!("cate-desktop update: {error}");
                        check_outcome(&*error)
                    }
                };
                if std::mem::take(&mut manual) {
                    checks.send_replace(Some(outcome));
                }
            }
        }
    }
}

/// A staged update installs whenever Cate quits, whether or not its dialog was
/// answered (legacy `autoInstallOnAppQuit`).
fn install_on_quit(controller: &mut DesktopAppUpdates, launch: LaunchPaths) -> Option<Restart> {
    Some(Restart {
        release: controller.take_restart()?,
        launch,
        relaunch: false,
    })
}

fn check_outcome(error: &(dyn std::error::Error + 'static)) -> CheckOutcome {
    if error.downcast_ref::<UpToDate>().is_some() {
        CheckOutcome::UpToDate
    } else {
        CheckOutcome::Failed(error.to_string())
    }
}

fn load(executable: &Path) -> io::Result<Option<(DesktopAppUpdateConfig, LaunchPaths, Feeds)>> {
    let executable = executable.canonicalize()?;
    let Some(installation) = executable.ancestors().nth(4) else {
        return Ok(None);
    };
    if executable != installation.join("Cate.app/Contents/MacOS/cate-desktop") {
        return Ok(None);
    }
    let Some(data) = settings::data_root()? else {
        return Ok(None);
    };
    let path = data.join("app-update.json");
    let file = match open(
        &path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o7777 != 0o600
        || metadata.len() > SETTINGS_LIMIT
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "app-update.json must be a bounded owner-private file",
        ));
    }
    let mut contents = Vec::new();
    file.take(SETTINGS_LIMIT + 1).read_to_end(&mut contents)?;
    if contents.len() as u64 > SETTINGS_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "app-update.json exceeds its size limit",
        ));
    }
    let feed: FeedSettings = serde_json::from_slice(&contents)?;
    DataPaths::new(&feed.feed_key)?;
    let configured = settings::load()?;
    let profile = DesktopLaunchProfile {
        bundled_engine: settings::development_path("CATE_DESKTOP_BUNDLED_ENGINE")?,
        legacy_assets: settings::development_path("CATE_DESKTOP_LEGACY_ASSETS")?,
        engine_archive_cache: settings::development_path("CATE_DESKTOP_ENGINE_ARCHIVE_CACHE")?,
        ssh: settings::development_path("CATE_DESKTOP_SSH")?,
        ssh_prompt_root: settings::development_path("CATE_DESKTOP_SSH_PROMPT_ROOT")?,
        ssh_release_catalog: settings::development_path("CATE_DESKTOP_SSH_RELEASE_CATALOG")?,
    };
    let release_key = settings::release_key_path()?.canonicalize()?;
    let data = configured.data_root.canonicalize()?;
    let engines = configured.engine_root.canonicalize()?;
    let records = data.join("app-updates");
    prepare_private_directory(&records)?;
    let config = DesktopAppUpdateConfig {
        installation: installation.to_owned(),
        records: records.join(env!("CARGO_PKG_VERSION")),
        channel: feed.channel,
        manifest_url: feed.manifest_url.clone(),
        signature_url: feed.signature_url.clone(),
        feed_key: feed.feed_key.canonicalize()?,
        transfer_executable: "/usr/bin/curl".into(),
        interval: CHECK_INTERVAL,
        timeout: STAGE_TIMEOUT,
    };
    Ok(Some((
        config,
        LaunchPaths {
            data,
            engines,
            release_key,
            profile,
        },
        Feeds {
            channel: feed.channel,
            own: FeedAddress {
                manifest_url: feed.manifest_url,
                signature_url: feed.signature_url,
            },
            beta: feed.beta,
            records,
        },
    )))
}

#[cfg(test)]
mod legacy_availability_tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};

    #[test]
    #[ignore = "spawned only with a disposable updater configuration root"]
    fn inspect_private_update_availability_child() {
        let path = PathBuf::from(std::env::var_os("CATE_UPDATER_FIXTURE_EXECUTABLE").unwrap());
        let data = PathBuf::from(std::env::var_os("CATE_DESKTOP_DATA_ROOT").unwrap());
        assert!(path.starts_with(data.parent().unwrap()));
        assert!(data.is_dir());
        assert!(load(&path).unwrap().is_none());
        assert!(!data.join("app-updates").exists());
    }

    fn assert_updates_are_inactive(executable: &Path, data: &Path) {
        let result = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("CATE_DESKTOP_DATA_ROOT", data)
            .env("CATE_UPDATER_FIXTURE_EXECUTABLE", executable)
            .args([
                "--ignored",
                "--exact",
                "native_ui::app_updates::legacy_availability_tests::inspect_private_update_availability_child",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "private updater composition failed: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("1 passed;"),
            "private updater composition did not run the selected assertion"
        );
    }

    #[test]
    fn an_unbundled_executable_does_not_consume_a_feed_setting() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = fixture.root().join("data");
        fs::create_dir(&data).unwrap();
        let feed = data.join("app-update.json");
        fs::write(&feed, b"intentionally invalid managed feed").unwrap();
        fs::set_permissions(&feed, fs::Permissions::from_mode(0o600)).unwrap();
        let executable = fixture.root().join("bin/cate-desktop");
        fs::create_dir(executable.parent().unwrap()).unwrap();
        fs::write(&executable, b"private development layout marker").unwrap();

        assert_updates_are_inactive(&executable, &data);
        assert_eq!(
            fs::read(feed).unwrap(),
            b"intentionally invalid managed feed"
        );
    }

    #[test]
    fn a_bundled_executable_without_a_managed_feed_has_no_update_owner() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = fixture.root().join("data");
        fs::create_dir(&data).unwrap();
        let executable = fixture
            .root()
            .join("installed/Cate.app/Contents/MacOS/cate-desktop");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, b"private packaged layout marker").unwrap();

        assert_updates_are_inactive(&executable, &data);
        assert!(!data.join("app-update.json").exists());
        assert_eq!(fs::read_dir(data).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod restart_prompt_tests {
    use super::*;

    fn staged_update() -> (Controls, watch::Sender<Status>, mpsc::Receiver<Action>) {
        let (status, observed) = watch::channel(Status::Ready);
        let (send, receive) = mpsc::channel(1);
        let controls = Controls {
            version: Arc::default(),
            beta_feed: false,
            status: observed,
            actions: send,
            checked: watch::channel(None).1,
            dismissed: Arc::default(),
            seen_dismissed: AtomicBool::new(false),
        };
        (controls, status, receive)
    }

    #[test]
    fn dismissing_a_staged_update_hides_it_in_other_and_remounted_windows() {
        let (first_window, status, mut actions) = staged_update();
        let other_window = first_window.for_new_window();
        assert!(first_window.ready_dialog_visible(false, false, false));
        assert!(other_window.ready_dialog_visible(false, false, false));

        // The Later action sets the first window's dismissal. A repeated
        // notification for the already staged update does not cancel it there.
        status.send_replace(Status::Ready);
        assert!(!first_window.ready_dialog_visible(true, false, false));
        assert!(matches!(
            actions.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        let remounted_window = first_window.for_new_window();
        assert!(other_window.status.same_channel(&remounted_window.status));
        assert!(matches!(*remounted_window.status.borrow(), Status::Ready));
        assert_eq!(
            (
                other_window.ready_dialog_visible(false, false, false),
                remounted_window.ready_dialog_visible(false, false, false)
            ),
            (false, false),
            "the ready update remains staged, but Later should suppress its dialog across both windows"
        );
    }

    #[test]
    fn the_sidebar_update_action_reopens_a_dismissed_ready_dialog() {
        let (controls, status, mut actions) = staged_update();
        let mut dismissed = true;
        assert!(!controls.ready_dialog_visible(dismissed, false, false));
        assert!(controls.reopen_ready_dialog(&mut dismissed));
        assert!(controls.ready_dialog_visible(dismissed, false, false));
        assert!(matches!(*controls.status.borrow(), Status::Ready));
        assert!(matches!(
            actions.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        dismissed = true;
        status.send_replace(Status::RestartBlocked);
        assert!(!controls.reopen_ready_dialog(&mut dismissed));
        assert!(dismissed);
    }

    #[test]
    fn the_ready_update_queues_a_restart_through_its_private_action_channel() {
        let (controls, status, mut actions) = staged_update();
        assert!(controls.request_restart());
        assert!(!controls.request_restart());
        assert!(matches!(actions.try_recv(), Ok(Action::Restart)));
        status.send_replace(Status::Checking);
        assert!(!controls.request_restart());
        assert!(matches!(
            actions.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn check_for_updates_reopens_a_staged_update_or_checks_now() {
        let (controls, status, mut actions) = staged_update();
        let mut dismissed = true;
        assert!(controls.check_now(&mut dismissed));
        assert!(!dismissed);
        assert!(actions.try_recv().is_err());

        status.send_replace(Status::Checking);
        assert!(!controls.check_now(&mut dismissed));
        assert!(matches!(actions.try_recv(), Ok(Action::CheckNow)));
    }

    #[test]
    fn a_manual_check_waits_for_the_next_outcome_only() {
        let (controls, _status, _actions) = staged_update();
        let (checks, checked) = watch::channel(None);
        checks.send_replace(Some(CheckOutcome::Staged));
        let controls = Controls {
            checked,
            ..controls
        };
        let mut next = controls.next_check_outcome();
        assert!(!next.has_changed().unwrap());
        checks.send_replace(Some(CheckOutcome::UpToDate));
        assert!(next.has_changed().unwrap());
        assert_eq!(*next.borrow_and_update(), Some(CheckOutcome::UpToDate));
        let failure: Box<dyn std::error::Error + Send + Sync> = "no feed".into();
        assert_eq!(
            check_outcome(&*failure),
            CheckOutcome::Failed("no feed".into())
        );
    }

    #[test]
    fn a_manual_check_reopens_the_dismissed_update_in_every_window() {
        let (first_window, status, mut actions) = staged_update();
        let other_window = first_window.for_new_window();
        let mut first_dismissed = true;
        let other_dismissed = true;
        assert!(!first_window.ready_dialog_visible(first_dismissed, false, false));
        assert!(!other_window.ready_dialog_visible(other_dismissed, false, false));

        assert!(first_window.check_now(&mut first_dismissed));
        assert!(first_window.ready_dialog_visible(first_dismissed, false, false));
        assert!(matches!(*status.borrow(), Status::Ready));
        assert!(matches!(
            actions.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(
            other_window.ready_dialog_visible(other_dismissed, false, false),
            "checking a staged update should reopen its dialog in the other window too"
        );

        let remounted_window = first_window.for_new_window();
        assert!(remounted_window.ready_dialog_visible(false, false, false));
        assert!(!remounted_window.ready_dialog_visible(true, false, false));
        assert!(!first_window.ready_dialog_visible(first_dismissed, false, false));
        assert!(!other_window.ready_dialog_visible(other_dismissed, false, false));
        assert!(matches!(
            actions.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
}
