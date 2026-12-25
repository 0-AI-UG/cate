//! Git as the user runs it in a terminal: the `git` on the login shell's PATH
//! with that shell's environment, so it reads their configuration and runs
//! their filters and hooks. Only a trusted workspace gets one.

use super::{
    RepositoryRead, branch_mutation::check_ready, error, pull_request::GIT_AUTH_WRAPPER,
    unverifiable,
};
use cate_protocol::{RpcError, RpcErrorCode};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    ops::{Deref, DerefMut},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// How long Git's last messages may take to arrive after it ended.
const LAST_WORDS: Duration = Duration::from_millis(50);

const STATUS_TIMEOUT: Duration = Duration::from_secs(8);

/// Git that wrote nothing for this long is stopped, as in Electron.
pub(crate) const SILENCE: Duration = Duration::from_secs(120);
/// However much it writes, Git is stopped after this long. The calls that wait
/// for it wait longer.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// Between asking Git to end, so that it removes its locks, and ending it.
const CLOSING: Duration = Duration::from_secs(2);

/// When the runtime stops waiting for Git.
#[derive(Clone)]
pub(super) struct Patience {
    pub(super) deadline: Instant,
    /// Only for operations that run the user's hooks, signing or transfers.
    hooks: Option<Limits>,
}

impl From<Instant> for Patience {
    fn from(deadline: Instant) -> Self {
        Self {
            deadline,
            hooks: None,
        }
    }
}

impl Patience {
    /// `isolated` is for Git without the user's setup, which runs no hooks.
    pub(super) fn new(git: Option<&UserGit>, isolated: Duration) -> Self {
        git.map_or_else(|| (Instant::now() + isolated).into(), UserGit::patience)
    }

    /// Why Git must stop now, having last written at `heard`.
    fn over(&self, heard: Instant) -> Option<String> {
        let late = Instant::now() >= self.deadline;
        let Some(limits) = &self.hooks else {
            return late.then(|| {
                "Git operation was interrupted. Refresh the repository to check the resulting state."
                    .into()
            });
        };
        if late {
            return Some("Git ran for an hour and was stopped.".into());
        }
        (heard.elapsed() >= limits.silence).then(|| {
            let seconds = limits.silence.as_secs();
            let silence = match seconds / 60 {
                0 => format!("{seconds} seconds"),
                minutes => format!("{minutes} minutes"),
            };
            format!("Git wrote nothing for {silence} and was stopped.")
        })
    }
}

/// How the runtime limits Git that runs the user's hooks.
#[derive(Clone)]
pub(crate) struct Limits {
    pub silence: Duration,
    /// The trust grant this Git was admitted with.
    pub grant: Grant,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            silence: SILENCE,
            grant: Grant::default(),
        }
    }
}

/// One trust grant. Git with the user's setup starts only before it ended, and
/// Git that still runs then is stopped.
#[derive(Clone, Default)]
pub(crate) struct Grant(Arc<GrantState>);

#[derive(Default)]
struct GrantState {
    processes: Mutex<GrantUse>,
    idle: Condvar,
}

#[derive(Default)]
struct GrantUse {
    ended: Option<GrantEnd>,
    running: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrantEnd {
    Withdrawn,
    /// The runtime ends, and with it everything of the workspace.
    Stopping,
}

impl GrantEnd {
    /// No Git runs after this, so what it left stays.
    fn error(self) -> RpcError {
        let (code, cause) = match self {
            Self::Withdrawn => (
                RpcErrorCode::Unauthorized,
                "this workspace is no longer trusted",
            ),
            Self::Stopping => (RpcErrorCode::Gone, "the workspace was closed"),
        };
        error(
            code,
            &format!(
                "Git was stopped because {cause}. An unfinished merge or other change can be left in the checkout. Check it in a terminal."
            ),
        )
    }
}

impl Grant {
    fn state(&self) -> std::sync::MutexGuard<'_, GrantUse> {
        self.0
            .processes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn ended(&self) -> Option<GrantEnd> {
        self.state().ended
    }

    /// Starts no further process and lets the running ones be stopped.
    pub(crate) fn end(&self, cause: GrantEnd) {
        self.state().ended.get_or_insert(cause);
    }

    /// Waits until the processes of an ended grant are gone.
    pub(crate) fn wait_idle(&self) {
        let limit = CLOSING * 2;
        let _ = self
            .0
            .idle
            .wait_timeout_while(self.state(), limit, |state| state.running > 0);
    }

    /// Held while one process runs.
    fn admit(&self) -> Result<Running, RpcError> {
        let mut state = self.state();
        if let Some(end) = state.ended {
            return Err(end.error());
        }
        state.running += 1;
        Ok(Running(self.clone()))
    }
}

struct Running(Grant);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.state().running -= 1;
        self.0.0.idle.notify_all();
    }
}

/// A command that runs only under its grant. One made `From` a plain command
/// is Git without the user's setup, which needs none.
pub(super) struct GitCommand {
    command: Command,
    grant: Grant,
}

impl From<Command> for GitCommand {
    fn from(command: Command) -> Self {
        Self {
            command,
            grant: Grant::default(),
        }
    }
}

impl Deref for GitCommand {
    type Target = Command;

    fn deref(&self) -> &Command {
        &self.command
    }
}

impl DerefMut for GitCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.command
    }
}

/// When one of Git's outputs last had something.
#[derive(Clone)]
struct Heard(Arc<Mutex<Instant>>);

impl Heard {
    fn now() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }

    fn last(&self) -> Instant {
        *self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Hand what `output` yields to `keep` until it ends or `keep` has enough.
    fn listen(
        &self,
        mut output: impl Read + Send + 'static,
        mut keep: impl FnMut(&[u8]) -> bool + Send + 'static,
    ) -> thread::JoinHandle<std::io::Result<()>> {
        let heard = self.clone();
        thread::spawn(move || {
            let mut part = [0; 4096];
            loop {
                let read = match output.read(&mut part) {
                    Ok(0) => return Ok(()),
                    Ok(read) => read,
                    Err(cause) if cause.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(cause) => return Err(cause),
                };
                *heard.0.lock().unwrap_or_else(|error| error.into_inner()) = Instant::now();
                if !keep(&part[..read]) {
                    return Ok(());
                }
            }
        })
    }
}

/// Bytes a listener keeps for the thread that waits.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<u8>>>);

impl Kept {
    /// Add `part` and answer how much there is now.
    fn add(&self, part: &[u8]) -> usize {
        let mut kept = self.0.lock().unwrap_or_else(|error| error.into_inner());
        kept.extend_from_slice(part);
        kept.len()
    }

    /// Leave at most `limit` bytes, the last ones when `end`.
    fn trim(&self, limit: usize, end: bool) {
        let mut kept = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let excess = kept.len().saturating_sub(limit);
        if end {
            kept.drain(..excess);
        } else {
            kept.truncate(limit);
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

/// Waits for Git and ends its whole process group when `patience` is over.
fn wait(
    mut child: Child,
    running: &Running,
    patience: &Patience,
    heard: &Heard,
) -> Result<ExitStatus, RpcError> {
    let group = rustix::process::Pid::from_child(&child);
    let problem = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if let Some(end) = running.0.ended() {
                    break end.error();
                }
                if let Some(reason) = patience.over(heard.last()) {
                    break error(RpcErrorCode::DeadlineExceeded, &reason);
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break error(RpcErrorCode::Gone, "Git operation was interrupted"),
        }
    };
    let _ = rustix::process::kill_process_group(group, rustix::process::Signal::TERM);
    let asked = Instant::now();
    while asked.elapsed() < CLOSING && matches!(child.try_wait(), Ok(None)) {
        thread::sleep(Duration::from_millis(20));
    }
    let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    let _ = child.kill();
    let _ = child.wait();
    Err(problem)
}

/// Enough for Git's own message, also after some output of a filter.
const MAX_REASON_BYTES: usize = 16 * 1024;
const MAX_REASON_CHARS: usize = 300;
const MAX_TRANSFER_CHARS: usize = 1000;

/// The line in which Git says why it stopped.
fn reason(stderr: &[u8]) -> Option<String> {
    let stderr = String::from_utf8_lossy(stderr);
    // The fatal line names the file. Errors before it can be less precise.
    ["fatal: ", "error: "]
        .iter()
        .find_map(|kind| stderr.lines().find_map(|line| line.strip_prefix(kind)))
        .map(shown)
}

/// The first line a hook wrote.
fn first_line(stderr: &[u8]) -> Option<String> {
    let stderr = String::from_utf8_lossy(stderr);
    let mut lines = stderr.lines().map(shown);
    lines.find(|line| !line.trim().is_empty())
}

fn shown(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_control())
        .take(MAX_REASON_CHARS)
        .collect()
}

/// A mutation Git did not complete, or whose hook failed.
pub(super) struct Failed {
    output: Vec<u8>,
}

impl Failed {
    pub(super) fn refusal(&self, refusal: &str) -> RpcError {
        refused(refusal, &self.output)
    }

    pub(super) fn first_line(&self) -> Option<String> {
        first_line(&self.output)
    }

    /// The last lines a transfer wrote, as `refusal` when there are none. The
    /// cause can come from SSH, a hook, the server or a merge.
    pub(super) fn everything(&self, refusal: &str) -> RpcError {
        let output = String::from_utf8_lossy(&self.output);
        let mut room = MAX_TRANSFER_CHARS;
        let mut lines: Vec<_> = output
            .lines()
            .rev()
            .filter(|line| !line.starts_with("hint:") && !line.trim().is_empty())
            .map(shown)
            .take_while(|line| {
                let length = line.chars().count() + 1;
                room = room.saturating_sub(length);
                room > 0
            })
            .collect();
        lines.reverse();
        error(
            RpcErrorCode::Conflict,
            &match lines.join("\n") {
                lines if lines.is_empty() => refusal.to_owned(),
                lines => lines,
            },
        )
    }

    /// For an operation that took effect before its hook failed.
    pub(super) fn hook(&self, done: &str) -> RpcError {
        error(
            RpcErrorCode::Conflict,
            &match self.first_line() {
                Some(line) => format!("{done}, but a hook then failed: {line}"),
                None => format!("{done}, but a hook then failed."),
            },
        )
    }
}

fn refused(refusal: &str, stderr: &[u8]) -> RpcError {
    error(
        RpcErrorCode::Conflict,
        &match reason(stderr) {
            Some(reason) => format!("{refusal} Git: {reason}"),
            None => refusal.to_owned(),
        },
    )
}

/// None on a host whose runtime has no login shell.
pub(crate) type HostedGit = Option<Arc<UserGit>>;

pub(crate) struct UserGit {
    pub executable: PathBuf,
    pub environment: BTreeMap<String, String>,
    /// The runtime's private folder, for files Git writes on the way.
    pub storage: PathBuf,
    pub limits: Limits,
}

impl UserGit {
    /// For an operation that runs hooks, signing or transfers.
    pub(super) fn patience(&self) -> Patience {
        Patience {
            deadline: Instant::now() + LONGEST,
            hooks: Some(self.limits.clone()),
        }
    }

    /// Git in `read`'s checkout. It never prompts and takes no lock it can do
    /// without. A `GIT_DIR` of the shell cannot point it at another repository.
    pub(super) fn command(&self, read: &RepositoryRead<'_>) -> GitCommand {
        self.prepare(Command::new(&self.executable), read.root)
    }

    /// Git in a folder that is not a repository yet.
    pub(super) fn command_in(&self, folder: &Path) -> GitCommand {
        self.prepare(Command::new(&self.executable), folder)
    }

    /// The same Git for `GitHubCredential::configure_git`.
    pub(super) fn authenticated_command(&self, read: &RepositoryRead<'_>) -> GitCommand {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", GIT_AUTH_WRAPPER, "cate-git"])
            .arg(&self.executable);
        self.prepare(command, read.root)
    }

    /// Another program that runs the user's Git, under the same grant.
    pub(super) fn admitted(&self, command: Command) -> GitCommand {
        GitCommand {
            command,
            grant: self.limits.grant.clone(),
        }
    }

    fn prepare(&self, mut command: Command, folder: &Path) -> GitCommand {
        command.env_clear().envs(&self.environment);
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
        ] {
            command.env_remove(name);
        }
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .current_dir(folder)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        self.admitted(command)
    }

    /// What `command` printed, at most `limit` bytes. When it failed, `refusal`
    /// with the reason Git gave.
    pub(super) fn output(
        mut command: GitCommand,
        limit: usize,
        patience: impl Into<Patience>,
        cancelled: &AtomicBool,
        refusal: &str,
    ) -> Result<Vec<u8>, RpcError> {
        let patience = patience.into();
        check_ready(patience.deadline, cancelled)?;
        let running = command.grant.admit()?;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
        let group = rustix::process::Pid::from_child(&child);
        let stdout = child.stdout.take().expect("piped Git output");
        let stderr = child.stderr.take().expect("piped Git errors");
        // Both end with the process group, which holds the pipes' other ends.
        let heard = Heard::now();
        let (errors, output) = (Kept::default(), Kept::default());
        // Git must not stall on a chatty filter or hook.
        let reasons = heard.listen(stderr, {
            let errors = errors.clone();
            move |part| {
                errors.add(part);
                errors.trim(MAX_REASON_BYTES, false);
                true
            }
        });
        let printed = heard.listen(stdout, {
            let output = output.clone();
            move |part| output.add(part) <= limit
        });
        let finished = loop {
            match child.try_wait() {
                Ok(Some(status)) if printed.is_finished() && reasons.is_finished() => {
                    break Ok(status);
                }
                Ok(_) => {}
                Err(_) => break Err(error(RpcErrorCode::Gone, "Git operation was interrupted")),
            }
            if let Some(end) = running.0.ended() {
                break Err(end.error());
            }
            if let Some(reason) = patience.over(heard.last()) {
                break Err(error(RpcErrorCode::DeadlineExceeded, &reason));
            }
            if cancelled.load(Ordering::Relaxed) {
                break Err(error(
                    RpcErrorCode::Cancelled,
                    "Git operation was cancelled",
                ));
            }
            thread::sleep(Duration::from_millis(5));
        };
        if finished.is_err() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = finished?;
        if !matches!(printed.join(), Ok(Ok(()))) {
            return Err(error(RpcErrorCode::Gone, "Git output was interrupted"));
        }
        let bytes = output.bytes();
        if bytes.len() > limit {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "Git output exceeds its size limit",
            ));
        }
        if !status.success() {
            return Err(refused(refusal, &errors.bytes()));
        }
        Ok(bytes)
    }

    /// Let `command` change the repository. Once started, only `patience` stops
    /// it. Programs its hooks leave behind keep running, also when they hold
    /// its output open.
    pub(super) fn mutate(
        command: GitCommand,
        patience: impl Into<Patience>,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Failed>, RpcError> {
        Self::change(command, false, patience.into(), cancelled)
    }

    /// `mutate` for a command that also prints why it stopped.
    pub(super) fn transfer(
        command: GitCommand,
        patience: impl Into<Patience>,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Failed>, RpcError> {
        Self::change(command, true, patience.into(), cancelled)
    }

    /// `printed` also keeps what the command prints, and the end of a long
    /// output instead of its start.
    fn change(
        mut command: GitCommand,
        printed: bool,
        patience: Patience,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Failed>, RpcError> {
        check_ready(patience.deadline, cancelled)?;
        let pipe = |_| error(RpcErrorCode::Internal, "could not read Git's output");
        let (errors, writer) = std::io::pipe().map_err(pipe)?;
        let other = if printed {
            command.stdout(writer.try_clone().map_err(pipe)?);
            None
        } else {
            let (other, writer) = std::io::pipe().map_err(pipe)?;
            command.stdout(writer);
            Some(other)
        };
        let running = command.grant.admit()?;
        let child = command
            .stderr(writer)
            .spawn()
            .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
        // It holds these ends of the pipes.
        drop(command);
        let (heard, kept) = (Heard::now(), Kept::default());
        // Both read on for a program left behind, which must not lose its output.
        let reader = heard.listen(errors, {
            let kept = kept.clone();
            move |part| {
                kept.add(part);
                kept.trim(MAX_REASON_BYTES, printed);
                true
            }
        });
        if let Some(other) = other {
            // It only shows that Git still works.
            heard.listen(other, |_| true);
        }
        if wait(child, &running, &patience, &heard)?.success() {
            return Ok(Ok(()));
        }
        let ended = Instant::now();
        while !reader.is_finished() && ended.elapsed() < LAST_WORDS {
            thread::sleep(Duration::from_millis(5));
        }
        Ok(Err(Failed {
            output: kept.bytes(),
        }))
    }

    /// The fetch mappings of every remote, with includes applied.
    pub(super) fn fetch_mappings(
        &self,
        read: &RepositoryRead<'_>,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<Vec<FetchMapping>, RpcError> {
        let mut command = self.command(read);
        command.args(["config", "--null", "--list"]);
        let config = Self::output(
            command,
            super::MAX_GIT_METADATA_BYTES as usize,
            deadline,
            cancelled,
            "Git could not read its configuration.",
        )?;
        Ok(config
            .split(|byte| *byte == 0)
            .filter_map(|entry| {
                let end = entry.iter().position(|byte| *byte == b'\n')?;
                let remote = entry[..end]
                    .strip_prefix(b"remote.")?
                    .strip_suffix(b".fetch")?;
                Some(FetchMapping {
                    remote: remote.to_vec(),
                    spec: entry[end + 1..].to_vec(),
                })
            })
            .collect())
    }

    /// The working tree's changes as `git status` reports them, so the user's
    /// conversions and ignore files decide what counts as one.
    pub(super) fn working_status(
        &self,
        read: &RepositoryRead<'_>,
        cancelled: &AtomicBool,
    ) -> Result<WorkingStatus, RpcError> {
        let mut command = self.command(read);
        command.args([
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignored=no",
            "--ignore-submodules=all",
        ]);
        let deadline = Instant::now() + STATUS_TIMEOUT;
        let output = |command| {
            Self::output(
                command,
                super::MAX_GIT_METADATA_BYTES as usize,
                deadline,
                cancelled,
                "Git could not read the status of this checkout.",
            )
        };
        let mut status = WorkingStatus {
            rows: output(command)?,
            content: None,
        };
        // Git's status also names files whose size alone changed, such as one
        // with other line endings. Its diff leaves those out, and so does
        // Cate. `git diff` would rewrite the index; `diff-files` does not.
        if status
            .rows()?
            .iter()
            .any(|row| row.change == WorkingChange::Modified { same_mode: true })
        {
            let mut command = self.command(read);
            command.args([
                "diff-files",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
            ]);
            status.content = Some(output(command)?);
        }
        Ok(status)
    }
}

/// One `remote.<name>.fetch` value.
pub(super) struct FetchMapping {
    pub remote: Vec<u8>,
    pub spec: Vec<u8>,
}

pub(super) struct WorkingStatus {
    /// `git status --porcelain=v2 -z` output without renames.
    rows: Vec<u8>,
    /// `git diff-files --numstat -z` output: the files with another content.
    content: Option<Vec<u8>>,
}

pub(super) struct WorkingRow<'a> {
    /// Relative to the checkout. An untracked repository ends in a slash.
    pub path: &'a [u8],
    pub change: WorkingChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkingChange {
    Modified {
        same_mode: bool,
    },
    TypeChanged,
    Deleted,
    /// Added without content (`git add --intent-to-add`).
    Added,
    Untracked,
    Conflicted,
}

/// The counts of a `# branch.ab +<ahead> -<behind>` row.
pub(super) fn ahead_behind(row: &[u8]) -> Option<(u32, u32)> {
    let counts = row.strip_prefix(b"# branch.ab ")?;
    let (ahead, behind) = std::str::from_utf8(counts).ok()?.split_once(' ')?;
    Some((
        ahead.strip_prefix('+')?.parse().ok()?,
        behind.strip_prefix('-')?.parse().ok()?,
    ))
}

impl WorkingStatus {
    /// Zero for a branch without an upstream.
    pub(super) fn ahead_behind(&self) -> (u32, u32) {
        self.rows
            .split(|byte| *byte == 0)
            .take_while(|row| row.starts_with(b"# "))
            .find_map(ahead_behind)
            .unwrap_or_default()
    }

    /// The rows with a working change; staged-only rows are left out.
    pub(super) fn rows(&self) -> Result<Vec<WorkingRow<'_>>, RpcError> {
        // <added> TAB <deleted> TAB <path>
        let different: Option<BTreeSet<&[u8]>> = self.content.as_ref().map(|content| {
            content
                .split(|byte| *byte == 0)
                .filter_map(|record| record.splitn(3, |byte| *byte == b'\t').nth(2))
                .collect()
        });
        let mut rows = Vec::new();
        for record in self.rows.split(|byte| *byte == 0) {
            if record.is_empty() || record.starts_with(b"# ") {
                continue;
            }
            rows.extend(row(record).ok_or_else(unverifiable)?.filter(|row| {
                row.change != WorkingChange::Modified { same_mode: true }
                    || different
                        .as_ref()
                        .is_none_or(|different| different.contains(row.path))
            }));
        }
        Ok(rows)
    }
}

/// None for output this does not know; an empty row for no working change.
fn row(record: &[u8]) -> Option<Option<WorkingRow<'_>>> {
    let fields = |count| {
        let fields: Vec<_> = record.splitn(count, |byte| *byte == b' ').collect();
        (fields.len() == count).then_some(fields)
    };
    let (path, change) = match record.first()? {
        // 1 XY sub mH mI mW hH hI path
        b'1' => {
            let fields = fields(9)?;
            let change = match fields[1].get(1)? {
                b'.' => return Some(None),
                b'M' => WorkingChange::Modified {
                    same_mode: fields[4] == fields[5],
                },
                b'T' => WorkingChange::TypeChanged,
                b'D' => WorkingChange::Deleted,
                b'A' => WorkingChange::Added,
                _ => return None,
            };
            (fields[8], change)
        }
        // u XY sub m1 m2 m3 mW h1 h2 h3 path
        b'u' => (fields(11)?[10], WorkingChange::Conflicted),
        b'?' => (fields(2)?[1], WorkingChange::Untracked),
        _ => return None,
    };
    Some(Some(WorkingRow { path, change }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_rows_keep_exact_paths_and_skip_staged_only_changes() {
        let ids =
            "1111111111111111111111111111111111111111 2222222222222222222222222222222222222222";
        let output = format!(
            "# branch.head main\0# branch.ab +2 -1\0\
             1 M. N... 100644 100644 100644 {ids} staged\0\
             1 .M N... 100644 100644 100644 {ids} a name  with spaces\0\
             1 MM N... 100644 100644 100755 {ids} mode\0\
             1 .D N... 100644 100644 000000 {ids} gone\0\
             1 .T N... 100644 100644 120000 {ids} link\0\
             1 .A N... 000000 000000 100644 {ids} later\0\
             u UU N... 100644 100644 100644 100644 {ids} 3333 both\0\
             ? line\nbreak\0? nested/\0"
        );
        let mut status = WorkingStatus {
            rows: output.into_bytes(),
            content: None,
        };
        let rows: Vec<_> = status
            .rows()
            .unwrap()
            .into_iter()
            .map(|row| (std::str::from_utf8(row.path).unwrap(), row.change))
            .collect();
        use WorkingChange::*;
        assert_eq!(
            rows,
            [
                ("a name  with spaces", Modified { same_mode: true }),
                ("mode", Modified { same_mode: false }),
                ("gone", Deleted),
                ("link", TypeChanged),
                ("later", Added),
                ("both", Conflicted),
                ("line\nbreak", Untracked),
                ("nested/", Untracked),
            ]
        );
        for unknown in ["x what", "1 .M short", "1 .X N... 1 1 1 1 1 path"] {
            let status = WorkingStatus {
                rows: unknown.into(),
                content: None,
            };
            assert!(status.rows().is_err());
        }
        // Without another content, only the mode and the other kinds stay.
        status.content = Some(b"0\t0\tmode\0".to_vec());
        assert_eq!(status.rows().unwrap().len(), 7);
    }

    #[test]
    fn calls_that_wait_for_hooks_outlast_git() {
        use cate_protocol::{RpcMethod, repository_rpc as rpc};

        fn waits<M: RpcMethod>() -> Duration {
            Duration::from_millis(M::SPEC.timeout_ms.into())
        }
        assert!(SILENCE < LONGEST);
        for waits in [
            waits::<rpc::MergeWorktree>(),
            waits::<rpc::UpdateWorktree>(),
            waits::<rpc::OpenPullRequestWorktree>(),
            waits::<rpc::ReadWorktreeBases>(),
            waits::<rpc::StartWorktree>(),
            waits::<rpc::PublishBranch>(),
            waits::<rpc::CreatePullRequest>(),
            waits::<rpc::CreateBranch>(),
            waits::<rpc::SwitchBranch>(),
            waits::<rpc::DeleteBranch>(),
            waits::<rpc::CleanupBranches>(),
            waits::<rpc::ApplyStash>(),
            waits::<rpc::FetchRemote>(),
            waits::<rpc::PullFastForward>(),
            waits::<rpc::PushBranch>(),
        ] {
            // Time to check before it and to take a merge back after it.
            assert!(waits >= LONGEST + Duration::from_secs(60));
        }
        // The hook after the commit gets its own time.
        assert!(waits::<rpc::CreateCommit>() >= 2 * LONGEST + Duration::from_secs(60));
    }
}
