//! Git as the user runs it in a terminal: the `git` on the login shell's PATH
//! with that shell's environment, so it reads their configuration and runs
//! their filters and hooks. Only a trusted workspace gets one.

use super::{RepositoryRead, branch_mutation::check_ready, error};
use cate_protocol::{RpcError, RpcErrorCode};
use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

pub(crate) struct UserGit {
    pub executable: PathBuf,
    pub environment: BTreeMap<String, String>,
}

impl UserGit {
    /// Git in `read`'s checkout. It never prompts and takes no lock it can do
    /// without. A `GIT_DIR` of the shell cannot point it at another repository.
    pub(super) fn command(&self, read: &RepositoryRead<'_>) -> Command {
        let mut command = Command::new(&self.executable);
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
            .current_dir(read.root)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        command
    }

    /// What `command` printed, at most `limit` bytes; `refusal` when it failed.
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
            .spawn()
            .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
        let group = rustix::process::Pid::from_child(&child);
        let stdout = child.stdout.take().expect("piped Git output");
        // Ends with the process group, which holds the other end of the pipe.
        let printed = thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        });
        let finished = loop {
            match child.try_wait() {
                Ok(Some(status)) if printed.is_finished() => break Ok(status),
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
            return Err(error(RpcErrorCode::Conflict, refusal));
        }
        Ok(bytes)
    }
}
