//! The question about a window that stopped responding (legacy
//! `crashRecovery`): Keep Waiting or Reload.
//!
//! Every window draws on one UI thread, so a hung app can ask nothing
//! itself. A watchdog thread notices, and a short-lived helper, this same
//! executable, shows the native alert. Reload starts the app again: work goes
//! on in the runtimes, its windows come back, and an Editor draft that has not reached its runtime
//! stops the reload instead of being lost.

use super::{
    crash_recovery::{self, OpenWindow, Reopen},
    files_session::FilesScreen,
    quit_blockers::QuitBlockers,
    repository_session::RepositoryScreen,
    worker::{EditorDrafts, Screen, Snapshot},
};
use gpui_kit::App;
use std::{
    io,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, PoisonError, mpsc as answers},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::{mpsc, watch};

mod alert;
pub(super) use alert::ask_about_crashes;
pub(super) use alert::run as run_alert_helper;
use alert::{ALERT_ENV, ASK, ASK_COMMIT, RELOAD, UNSENT};

/// Development only: the UI thread hangs shortly after the window opens.
const HANG_ENV: &str = "CATE_DESKTOP_DEV_HANG";

/// How long the UI thread may not answer, as in Chromium.
const HUNG: Duration = Duration::from_secs(15);
const CHECK: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
/// How long a reload waits for typed text to reach its runtime.
const DRAFTS: Duration = Duration::from_secs(10);
/// How long it waits for the device worker. Edits it has not confirmed by
/// then replay from their journal, as after a crash.
const FINISH: Duration = Duration::from_secs(20);

/// The windows whose drafts a reload must not lose.
#[derive(Clone, Default)]
pub(super) struct OpenWindows(Arc<Mutex<Vec<WindowDrafts>>>);

struct WindowDrafts {
    snapshots: watch::Receiver<Snapshot>,
    drafts: watch::Receiver<EditorDrafts>,
    frame: watch::Receiver<Option<[f32; 4]>>,
}

impl OpenWindows {
    pub fn add(
        &self,
        snapshots: watch::Receiver<Snapshot>,
        drafts: watch::Receiver<EditorDrafts>,
        frame: watch::Receiver<Option<[f32; 4]>>,
    ) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(WindowDrafts {
                snapshots,
                drafts,
                frame,
            });
    }

    /// The open windows in the order they opened, for an app that starts
    /// again.
    pub fn open(&self) -> Vec<OpenWindow> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            // A closed window drops its frame at once.
            .filter(|window| window.frame.has_changed().is_ok())
            .map(|window| OpenWindow::of(&window.snapshots.borrow(), *window.frame.borrow()))
            .collect()
    }

    /// Whether a window changes to another workspace right now.
    pub fn opening(&self) -> bool {
        self.any(|window| {
            matches!(
                window.snapshots.borrow().screen,
                Screen::Starting | Screen::Opening { .. } | Screen::OpeningRuntimeUpdate { .. }
            )
        })
    }

    /// Whether an Editor holds text its runtime does not have.
    fn unsent(&self) -> bool {
        self.any(|window| unsent(&window.snapshots.borrow().screen, &window.drafts.borrow()))
    }

    /// Whether a shown Repository holds a commit message, which no runtime
    /// keeps.
    fn commit_message(&self) -> bool {
        self.any(|window| {
            matches!(&window.snapshots.borrow().screen,
                Screen::Workspace { repository: RepositoryScreen::Open(shown), .. }
                    if shown.commit.as_ref().is_some_and(|commit| !commit.draft.trim().is_empty()))
        })
    }

    fn any(&self, held: impl Fn(&WindowDrafts) -> bool) -> bool {
        let mut windows = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // A window's driver is gone once the window has closed.
        windows.retain(|window| window.snapshots.has_changed().is_ok());
        windows.iter().any(held)
    }
}

fn unsent(screen: &Screen, drafts: &EditorDrafts) -> bool {
    let Screen::Workspace { folder, files, .. } = screen else {
        return false;
    };
    files.values().any(|files| {
        let FilesScreen::Editor(id, editor) = &files.content else {
            return false;
        };
        editor.unsent
            || drafts.get(id).is_some_and(|draft| {
                &draft.folder == folder && draft.input.revision > editor.edited_through
            })
    })
}

/// What a reload needs of the app.
pub(super) struct Reload {
    pub windows: OpenWindows,
    pub quit_blockers: QuitBlockers,
    pub shutdown: watch::Sender<bool>,
    pub finished: watch::Receiver<bool>,
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    KeepWaiting,
    Reload,
    /// The window responds again; its alert is gone.
    Recovered,
}

/// The UI thread's answers to numbered checks.
struct Pulse {
    checks: mpsc::UnboundedSender<u64>,
    answers: answers::Receiver<u64>,
    sent: u64,
}

impl Pulse {
    fn new() -> (Self, mpsc::UnboundedReceiver<u64>, answers::Sender<u64>) {
        let (checks, asked) = mpsc::unbounded_channel();
        let (answer, answers) = answers::channel();
        let pulse = Self {
            checks,
            answers,
            sent: 0,
        };
        (pulse, asked, answer)
    }

    /// Asks once; none when the app is gone.
    fn check(&mut self) -> Option<()> {
        self.sent += 1;
        self.checks.send(self.sent).ok()
    }

    /// Whether the last check is answered within `wait`, counted anew when the
    /// Mac slept; none when the app is gone.
    fn answered(&self, wait: Duration) -> Option<bool> {
        let (mut awake, mut clock) = (Instant::now(), SystemTime::now());
        loop {
            match self
                .answers
                .recv_timeout(wait.saturating_sub(awake.elapsed()))
            {
                Ok(answer) if answer == self.sent => return Some(true),
                Ok(_) => {}
                Err(answers::RecvTimeoutError::Timeout)
                    if slept(awake.elapsed(), clock.elapsed().unwrap_or_default()) =>
                {
                    (awake, clock) = (Instant::now(), SystemTime::now());
                }
                Err(answers::RecvTimeoutError::Timeout) => return Some(false),
                Err(answers::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Shows an alert until it is answered or the window responds.
    fn ask(&self, alert: &mut Child) -> Option<Answer> {
        loop {
            if let Some(status) = alert.try_wait().ok().flatten() {
                return Some(answer(status));
            }
            let answered = self.answered(POLL);
            if answered != Some(false) {
                let _ = alert.kill();
                let _ = alert.wait();
                return answered.map(|_| Answer::Recovered);
            }
        }
    }
}

/// Whether the Mac slept meanwhile: the clock went on and `Instant` did not.
fn slept(awake: Duration, clock: Duration) -> bool {
    clock > awake + Duration::from_secs(2)
}

/// Whether a debugger holds this process.
fn debugged() -> bool {
    Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &std::process::id().to_string()])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|state| state.stdout.contains(&b'X'))
}

fn answer(status: ExitStatus) -> Answer {
    if status.code() == Some(RELOAD.into()) {
        Answer::Reload
    } else {
        Answer::KeepWaiting
    }
}

/// Waits up to `limit` for `ready`.
fn wait_until(limit: Duration, ready: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !ready() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
    true
}

/// Watches the UI thread for the rest of the app's life.
pub(super) fn watch(reload: Reload, cx: &App) -> io::Result<()> {
    let executable = std::env::current_exe()?;
    let (pulse, mut asked, answer) = Pulse::new();
    cx.spawn(async move |_| {
        while let Some(check) = asked.recv().await {
            if answer.send(check).is_err() {
                return;
            }
        }
    })
    .detach();
    if super::settings::development_flag(HANG_ENV) {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(CHECK).await;
            loop {
                std::thread::sleep(CHECK);
            }
        })
        .detach();
    }
    std::thread::Builder::new()
        .name("cate-desktop-watchdog".into())
        .spawn(move || {
            let alert = |kind: &str| {
                Command::new(&executable)
                    .env(ALERT_ENV, kind)
                    .stdin(Stdio::null())
                    .spawn()
            };
            if supervise(pulse, &reload, HUNG, CHECK, DRAFTS, alert) {
                start_again(&executable, reload);
            }
        })?;
    Ok(())
}

/// Returns whether to reload; false once the app ends by itself.
fn supervise(
    mut pulse: Pulse,
    reload: &Reload,
    hung: Duration,
    check: Duration,
    drafts: Duration,
    alert: impl Fn(&str) -> io::Result<Child>,
) -> bool {
    loop {
        if pulse.check().is_none() {
            return false;
        }
        loop {
            match pulse.answered(hung) {
                None => return false,
                Some(true) => break,
                // A quit runs its course; the alert is not about that.
                Some(false) if *reload.shutdown.borrow() => return false,
                Some(false) if debugged() => continue,
                Some(false) => {}
            }
            eprintln!("cate-desktop: the window is not responding");
            let question = if reload.windows.commit_message() {
                ASK_COMMIT
            } else {
                ASK
            };
            let mut answer = match alert(question) {
                Ok(mut alert) => pulse.ask(&mut alert),
                Err(error) => {
                    eprintln!("cate-desktop: asking about the window: {error}");
                    Some(Answer::KeepWaiting)
                }
            };
            if answer == Some(Answer::Reload) {
                if wait_until(drafts, || !reload.windows.unsent()) {
                    return true;
                }
                answer = match alert(UNSENT) {
                    Ok(mut alert) => pulse.ask(&mut alert),
                    Err(_) => Some(Answer::KeepWaiting),
                };
            }
            match answer {
                None => return false,
                Some(Answer::Recovered) => break,
                // Asks again if it is still hung after as long again.
                Some(_) => {}
            }
        }
        std::thread::sleep(check);
    }
}

/// Ends the device worker in order, then replaces this process. Its UI
/// thread cannot end by itself.
fn start_again(executable: &Path, reload: Reload) {
    // The workspaces see a lost connection, not a person leaving: their
    // runtimes keep agents and terminals for the app that comes back.
    let windows = Reopen::of(reload.windows.open());
    reload.quit_blockers.restart();
    reload.shutdown.send_replace(true);
    wait_until(FINISH, || *reload.finished.borrow());
    if let Err(error) = crash_recovery::launch(executable, &windows) {
        eprintln!("cate-desktop: starting again: {error}");
    }
    let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
}

/// The app without what only its first launch was for.
pub(super) fn relaunch_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command
        .env_remove(HANG_ENV)
        // Its development supervisor's pipes and folder argument stay behind.
        .env_remove("CATE_DESKTOP_DEV_CONTROL");
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SHORT: Duration = Duration::from_millis(150);

    fn reload() -> (Reload, watch::Sender<bool>) {
        let (shutdown, _) = watch::channel(false);
        let (done, finished) = watch::channel(false);
        let reload = Reload {
            windows: OpenWindows::default(),
            quit_blockers: QuitBlockers::default(),
            shutdown,
            finished,
        };
        (reload, done)
    }

    fn exits(code: u8) -> io::Result<Child> {
        Command::new("/bin/sh")
            .args(["-c", &format!("exit {code}")])
            .spawn()
    }

    #[test]
    fn a_hung_window_asks_again_until_the_person_reloads() {
        let (pulse, _asked, _answer) = Pulse::new();
        let (reload, _done) = reload();
        let asked = AtomicUsize::new(0);
        let reloads = supervise(pulse, &reload, SHORT, SHORT, SHORT, |kind| {
            assert_eq!(kind, ASK);
            // Keep Waiting, then a helper that failed, then Reload.
            exits([0, 1, RELOAD][asked.fetch_add(1, Ordering::Relaxed)])
        });
        assert!(reloads);
        assert_eq!(asked.into_inner(), 3);
        assert!(!*reload.shutdown.borrow());
    }

    #[test]
    fn the_alert_goes_once_the_window_responds() {
        let (pulse, mut asked, answer) = Pulse::new();
        let (reload, _done) = reload();
        let alerts = AtomicUsize::new(0);
        let pid = AtomicUsize::new(0);
        let window = std::thread::spawn(move || {
            let check = asked.blocking_recv().unwrap();
            std::thread::sleep(SHORT * 4);
            answer.send(check).unwrap();
            // Responds to the next check, then the app ends.
            let check = asked.blocking_recv().unwrap();
            answer.send(check).unwrap();
        });
        let reloads = supervise(pulse, &reload, SHORT, SHORT, SHORT, |_| {
            alerts.fetch_add(1, Ordering::Relaxed);
            let alert = Command::new("/bin/sleep").arg("60").spawn()?;
            pid.store(alert.id() as usize, Ordering::Relaxed);
            Ok(alert)
        });
        window.join().unwrap();
        assert!(!reloads);
        assert_eq!(alerts.into_inner(), 1);
        let pid = rustix::process::Pid::from_raw(pid.into_inner() as i32).unwrap();
        assert!(rustix::process::test_kill_process(pid).is_err());
    }

    #[test]
    fn sleep_is_no_hang() {
        let wait = Duration::from_secs(15);
        assert!(!slept(wait, wait + Duration::from_millis(300)));
        assert!(slept(wait, Duration::from_secs(3600)));
        // The clock was set back.
        assert!(!slept(wait, Duration::ZERO));
        assert!(!debugged());
    }

    #[test]
    fn a_quitting_app_is_not_asked_about() {
        let (pulse, _asked, _answer) = Pulse::new();
        let (reload, _done) = reload();
        reload.shutdown.send_replace(true);
        assert!(!supervise(pulse, &reload, SHORT, SHORT, SHORT, |_| {
            panic!("no alert during a quit")
        }));
    }
}
