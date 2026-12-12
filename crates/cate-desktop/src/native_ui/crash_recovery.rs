//! What comes back after a crash or a reload (legacy `crashRecovery`).
//!
//! Every window draws in one process, so a crash takes them all along. A
//! small supervisor, this same executable, holds the open windows in memory
//! and starts the app again with them once the app died from a fault. It
//! learns that from one byte a signal handler writes: an app that quits or is
//! ended from outside only closes the pipe.

use super::{
    unresponsive::{self, OpenWindows},
    worker::{Request, SavedWorkspaceAction, Screen, Snapshot},
};
use cate_desktop::{DesktopWorkspace, OpenConnection};
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, ExitCode, Stdio},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime},
};
use tokio::sync::{mpsc, watch};

mod signals;

/// Makes this executable the supervisor.
const SUPERVISOR_ENV: &str = "CATE_DESKTOP_CRASH_SUPERVISOR";
/// The argument of an app that reads its windows from standard input.
pub(super) const REOPEN: &str = "--reopen";
/// What the signal handler writes; no JSON line contains it.
const CRASHED: u8 = 0;
const CRASH_WINDOW: Duration = Duration::from_secs(30);
const MAX_RELAUNCHES: usize = 3;
/// How long the supervisor waits for the crashed app to be gone.
const GONE: Duration = Duration::from_secs(10);
/// How long one workspace may take to open before the next one is asked for.
const OPENING: Duration = Duration::from_secs(30);

/// The windows an app that starts again opens.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Reopen {
    pub windows: Vec<OpenWindow>,
    /// When the app crashed lately, in Unix milliseconds.
    #[serde(default)]
    crashes: Vec<u64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct OpenWindow {
    /// The shown workspace; none on Welcome.
    pub shown: Option<DesktopWorkspace>,
    /// The other workspaces on this machine the window had open.
    pub kept: Vec<DesktopWorkspace>,
    pub frame: Option<[f32; 4]>,
}

impl Reopen {
    pub fn of(windows: Vec<OpenWindow>) -> Self {
        Self {
            windows,
            crashes: Vec::new(),
        }
    }
}

impl OpenWindow {
    pub fn of(snapshot: &Snapshot, frame: Option<[f32; 4]>) -> Self {
        let shown = match &snapshot.screen {
            Screen::Workspace { folder, .. }
            | Screen::Trust { folder, .. }
            | Screen::OpeningFailed { folder, .. }
            | Screen::RuntimeStopped { folder, .. } => Some(folder.clone()),
            _ => None,
        };
        let kept = snapshot
            .kept
            .values()
            .filter(|open| {
                open.connection != OpenConnection::Ended
                    && matches!(open.workspace, DesktopWorkspace::Local(_))
            })
            .map(|open| open.workspace.clone())
            .collect();
        Self { shown, kept, frame }
    }
}

/// The windows this launch opens, when the app starts again.
pub(super) fn requested(arguments: &[std::ffi::OsString]) -> io::Result<Option<Reopen>> {
    if arguments != [REOPEN] {
        return Ok(None);
    }
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    Ok(Some(serde_json::from_str(&line).map_err(io::Error::other)?))
}

/// Opens a window's workspaces again: each one in turn, the shown one last.
/// `timer` runs on the caller's executor.
pub(super) async fn reopen<T: Future>(
    window: OpenWindow,
    requests: mpsc::Sender<Request>,
    mut snapshots: watch::Receiver<Snapshot>,
    timer: impl Fn(Duration) -> T,
) {
    let welcome = window.shown.is_none() && !window.kept.is_empty();
    for (index, workspace) in window.kept.into_iter().chain(window.shown).enumerate() {
        // As the sidebar does: back to the list, then open the next one.
        if index > 0 && requests.send(Request::Back).await.is_err() {
            return;
        }
        let open = Request::SavedWorkspace(workspace.clone(), SavedWorkspaceAction::Open);
        if requests.send(open).await.is_err() {
            return;
        }
        // A window takes no other workspace while one opens.
        let settled = snapshots.wait_for(|snapshot| match &snapshot.screen {
            Screen::Workspace {
                folder, document, ..
            } => folder == &workspace && document.is_some(),
            Screen::Trust { .. }
            | Screen::OpeningFailed { .. }
            | Screen::RuntimeStopped { .. }
            | Screen::Unavailable => true,
            _ => false,
        });
        tokio::select! {
            _ = settled => {}
            _ = timer(OPENING) => {}
        }
    }
    if welcome {
        let _ = requests.send(Request::Back).await;
    }
}

/// Starts the app again with these windows.
pub(super) fn launch(executable: &Path, windows: &Reopen) -> io::Result<Child> {
    let mut app = unresponsive::relaunch_command(executable)
        .arg(REOPEN)
        .env_remove(SUPERVISOR_ENV)
        .stdin(Stdio::piped())
        .spawn()?;
    if let Some(mut input) = app.stdin.take() {
        write_line(&mut input, &Some(windows))?;
    }
    Ok(app)
}

fn write_line(output: &mut impl Write, value: &Option<&Reopen>) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()
}

/// This app's supervisor.
#[derive(Clone)]
pub(super) struct Supervisor(Arc<Mutex<Link>>);

struct Link {
    pipe: ChildStdin,
    windows: OpenWindows,
    crashes: Vec<u64>,
    told: Option<Reopen>,
    /// How many windows still open their workspaces again. Until they have,
    /// a crash starts with all of them once more.
    reopening: usize,
    quitting: bool,
}

impl Global for Supervisor {}

impl Supervisor {
    pub fn start(
        executable: &Path,
        windows: OpenWindows,
        reopened: Option<&Reopen>,
    ) -> io::Result<Self> {
        let pipe = Command::new(executable)
            .env(SUPERVISOR_ENV, "1")
            .stdin(Stdio::piped())
            .spawn()?
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("the supervisor has no input"))?;
        signals::report_crashes(&pipe)?;
        let mut link = Link {
            pipe,
            windows,
            crashes: reopened.map_or_else(Vec::new, |reopened| reopened.crashes.clone()),
            told: None,
            reopening: reopened.map_or(0, |reopened| reopened.windows.len()),
            quitting: false,
        };
        // A crash before the windows are back starts with them again.
        if let Some(reopened) = reopened {
            link.tell(reopened.clone());
        }
        Ok(Self(Arc::new(Mutex::new(link))))
    }

    /// Tells the supervisor which windows are open, when that changed.
    pub fn update(&self) {
        let mut link = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let windows = Reopen {
            windows: link.windows.open(),
            crashes: link.crashes.clone(),
        };
        if !link.quitting
            && link.reopening == 0
            && !link.windows.opening()
            && !windows.windows.is_empty()
        {
            link.tell(windows);
        }
    }

    /// One window has its workspaces back.
    pub fn reopened(&self) {
        {
            let mut link = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            link.reopening = link.reopening.saturating_sub(1);
        }
        self.update();
    }

    /// The app ends on purpose: a crash while it does so starts nothing.
    pub fn quit(&self) {
        let mut link = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        link.quitting = true;
        let _ = write_line(&mut link.pipe, &None);
    }
}

impl Link {
    fn tell(&mut self, windows: Reopen) {
        if self.told.as_ref() == Some(&windows) {
            return;
        }
        if let Err(error) = write_line(&mut self.pipe, &Some(&windows)) {
            eprintln!("cate-desktop: keeping the open windows: {error}");
        }
        self.told = Some(windows);
    }
}

/// Tells this app's supervisor, when it has one.
pub(super) fn update(cx: &App) {
    if let Some(supervisor) = cx.try_global::<Supervisor>() {
        supervisor.update();
    }
}

/// Supervises, when this process is the supervisor. It then always has a
/// status: `main` takes none for an app that opens.
pub(super) fn run() -> Option<ExitCode> {
    std::env::var_os(SUPERVISOR_ENV).map(|_| supervise())
}

fn supervise() -> ExitCode {
    let app = rustix::process::getppid();
    let Some(windows) = crashed_windows(io::stdin().lock()) else {
        return ExitCode::SUCCESS;
    };
    let deadline = std::time::Instant::now() + GONE;
    while rustix::process::getppid() == app && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |now| now.as_millis() as u64);
    let Some(windows) = after_crash(windows, now, unresponsive::ask_about_crashes) else {
        return ExitCode::SUCCESS;
    };
    let started = std::env::current_exe().and_then(|executable| launch(&executable, &windows));
    match started {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cate-desktop: starting again: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Follows an app until it ends. Its last windows when it crashed.
fn crashed_windows(input: impl Read) -> Option<Reopen> {
    let mut input = BufReader::new(input);
    let mut windows = None;
    let mut crashed = false;
    let mut line = Vec::new();
    while input
        .read_until(b'\n', &mut line)
        .is_ok_and(|read| read > 0)
    {
        // The fault may interrupt a thread that writes a line.
        crashed |= line.contains(&CRASHED);
        line.retain(|byte| *byte != CRASHED);
        if line.ends_with(b"\n")
            && let Ok(told) = serde_json::from_slice::<Option<Reopen>>(&line)
        {
            windows = told;
        }
        line.clear();
    }
    windows.filter(|_| crashed)
}

/// What starts after a crash at `now`; none when the person declines.
fn after_crash(mut windows: Reopen, now: u64, ask: impl FnOnce() -> bool) -> Option<Reopen> {
    let recent = u64::try_from(CRASH_WINDOW.as_millis()).unwrap_or(u64::MAX);
    windows
        .crashes
        .retain(|crash| now.saturating_sub(*crash) < recent);
    if windows.crashes.len() >= MAX_RELAUNCHES {
        if !ask() {
            return None;
        }
        windows.crashes.clear();
    } else {
        windows.crashes.push(now);
    }
    Some(windows)
}

/// Ends the app like a crash when the device worker panics: its windows
/// would stay and answer nothing.
pub(super) struct AbortOnPanic;

impl Drop for AbortOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::process::abort();
        }
    }
}

#[cfg(test)]
mod tests;
