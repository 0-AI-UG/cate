//! Git as the user runs it in a terminal: the `git` on the login shell's PATH
//! with that shell's environment, so it reads their configuration and runs
//! their filters and hooks. Only a trusted workspace gets one.

use super::{
    RepositoryRead,
    branch_mutation::{check_ready, wait_for_mutation},
    error,
    pull_request::GIT_AUTH_WRAPPER,
    unverifiable,
};
use cate_protocol::{RpcError, RpcErrorCode};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

/// How long Git's last messages may take to arrive after it ended.
const LAST_WORDS: Duration = Duration::from_millis(50);

const STATUS_TIMEOUT: Duration = Duration::from_secs(8);

/// Enough for Git's own message, also after some output of a filter.
const MAX_REASON_BYTES: u64 = 16 * 1024;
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
}

impl UserGit {
    /// Git in `read`'s checkout. It never prompts and takes no lock it can do
    /// without. A `GIT_DIR` of the shell cannot point it at another repository.
    pub(super) fn command(&self, read: &RepositoryRead<'_>) -> Command {
        self.prepare(Command::new(&self.executable), read.root)
    }

    /// Git in a folder that is not a repository yet.
    pub(super) fn command_in(&self, folder: &Path) -> Command {
        self.prepare(Command::new(&self.executable), folder)
    }

    /// The same Git for `GitHubCredential::configure_git`.
    pub(super) fn authenticated_command(&self, read: &RepositoryRead<'_>) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", GIT_AUTH_WRAPPER, "cate-git"])
            .arg(&self.executable);
        self.prepare(command, read.root)
    }

    fn prepare(&self, mut command: Command, folder: &Path) -> Command {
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
        command
    }

    /// What `command` printed, at most `limit` bytes. When it failed, `refusal`
    /// with the reason Git gave.
    pub(super) fn output(
        mut command: Command,
        limit: usize,
        deadline: Instant,
        cancelled: &AtomicBool,
        refusal: &str,
    ) -> Result<Vec<u8>, RpcError> {
        check_ready(deadline, cancelled)?;
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
        let group = rustix::process::Pid::from_child(&child);
        let stdout = child.stdout.take().expect("piped Git output");
        let stderr = child.stderr.take().expect("piped Git errors");
        // Both end with the process group, which holds the pipes' other ends.
        let reasons = thread::spawn(move || {
            let mut kept = Vec::new();
            let mut stderr = stderr;
            let _ = stderr
                .by_ref()
                .take(MAX_REASON_BYTES)
                .read_to_end(&mut kept);
            // Git must not stall on a chatty filter or hook.
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            kept
        });
        let printed = thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        });
        let finished = loop {
            match child.try_wait() {
                Ok(Some(status)) if printed.is_finished() && reasons.is_finished() => {
                    break Ok(status);
                }
                Ok(_) => {}
                Err(_) => break Err(error(RpcErrorCode::Gone, "Git operation was interrupted")),
            }
            if let Err(stopped) = check_ready(deadline, cancelled) {
                break Err(stopped);
            }
            thread::sleep(Duration::from_millis(5));
        };
        if finished.is_err() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = finished?;
        let bytes = printed
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| error(RpcErrorCode::Gone, "Git output was interrupted"))?;
        if bytes.len() > limit {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "Git output exceeds its size limit",
            ));
        }
        if !status.success() {
            return Err(refused(refusal, &reasons.join().unwrap_or_default()));
        }
        Ok(bytes)
    }

    /// Let `command` change the repository. Once started, only the deadline
    /// stops it. Programs its hooks leave behind keep running, also when they
    /// hold its output open.
    pub(super) fn mutate(
        command: Command,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Failed>, RpcError> {
        Self::change(command, false, deadline, cancelled)
    }

    /// `mutate` for a command that also prints why it stopped.
    pub(super) fn transfer(
        command: Command,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Failed>, RpcError> {
        Self::change(command, true, deadline, cancelled)
    }

    /// `printed` also keeps what the command prints, and the end of a long
    /// output instead of its start.
    fn change(
        mut command: Command,
        printed: bool,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Failed>, RpcError> {
        check_ready(deadline, cancelled)?;
        let pipe = |_| error(RpcErrorCode::Internal, "could not read Git's output");
        let (mut output, writer) = std::io::pipe().map_err(pipe)?;
        if printed {
            command.stdout(writer.try_clone().map_err(pipe)?);
        } else {
            command.stdout(Stdio::null());
        }
        let child = command
            .stderr(writer)
            .spawn()
            .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
        // It holds this end of the pipe.
        drop(command);
        let kept = Arc::new(Mutex::new(Vec::new()));
        let writing = Arc::clone(&kept);
        // Reads on for a program left behind, which must not lose its output.
        let reader = thread::spawn(move || {
            let mut part = [0; 4096];
            while let Ok(read @ 1..) = output.read(&mut part) {
                let mut kept = writing.lock().unwrap_or_else(|error| error.into_inner());
                kept.extend_from_slice(&part[..read]);
                let excess = kept.len().saturating_sub(MAX_REASON_BYTES as usize);
                if printed {
                    kept.drain(..excess);
                } else {
                    kept.truncate(MAX_REASON_BYTES as usize);
                }
            }
        });
        if wait_for_mutation(child, deadline)?.success() {
            return Ok(Ok(()));
        }
        let ended = Instant::now();
        while !reader.is_finished() && ended.elapsed() < LAST_WORDS {
            thread::sleep(Duration::from_millis(5));
        }
        let output = kept
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        Ok(Err(Failed { output }))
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

impl WorkingStatus {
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
            if record.is_empty() {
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
            "1 M. N... 100644 100644 100644 {ids} staged\0\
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
}
