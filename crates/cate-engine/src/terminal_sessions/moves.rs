//! An agent whose terminal changes checkout goes along: what ran there ends,
//! and it starts again where the panel now is, continuing its conversation
//! (Electron `switchWorktree` and the restore of a moved stamp).

use super::{Slot, TerminalSessionError, TerminalSessions, ready};
use crate::{
    AgentLaunchProfile,
    workspace::{MovingAgent, TrustedProcessId},
};
use cate_model::AgentProvider;
use cate_protocol::{notification_rpc::WorkspaceWarning, terminal_rpc as rpc};
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;

/// Its old process is waited for: two must not write one conversation.
const EXIT_WAIT: Duration = Duration::from_secs(3);
/// The launch waits this long for a busy runtime.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(50);
/// For each of OpenCode's export and import.
const RELOCATE_TIMEOUT: Duration = Duration::from_secs(15);

/// An agent on its way into the terminal of a new checkout.
pub(super) struct Moving {
    /// The process it ran in before.
    pub(super) left: TrustedProcessId,
    /// The checkout it goes to; `None` is the workspace folder.
    pub(super) to: Option<PathBuf>,
    pub(super) agent: MovingAgent,
}

impl TerminalSessions {
    pub(super) fn move_agents(&self, slots: Vec<Arc<Slot>>) {
        for slot in slots {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                slot.arrived();
                continue;
            };
            let sessions = self.clone();
            runtime.spawn(async move {
                sessions.move_agent(&slot).await;
                slot.arrived();
            });
        }
    }

    async fn move_agent(&self, slot: &Arc<Slot>) -> Option<()> {
        let trust = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state).ok()?.clone()
        };
        let (left, provider) = {
            let moving = slot.moving.lock().unwrap_or_else(|p| p.into_inner());
            let moving = moving.as_ref()?;
            (moving.left, moving.agent.provider)
        };
        let deadline = Instant::now() + EXIT_WAIT;
        while trust.cached_terminal_finished(left) != Ok(Some(true))
            && trust.cached_terminal_finished(left) != Ok(None)
            && Instant::now() < deadline
        {
            tokio::time::sleep(RETRY).await;
        }
        let (args, from, size, options, resumes) = {
            let moving = slot.moving.lock().unwrap_or_else(|p| p.into_inner());
            let agent = &moving.as_ref()?.agent;
            (
                agent
                    .conversation
                    .as_ref()
                    .map(|conversation| conversation.args.clone())
                    .unwrap_or_default(),
                agent.from.clone(),
                agent.size,
                agent.options.clone(),
                agent.conversation.is_some(),
            )
        };
        if let Some((session, to)) = self.opencode_session(slot)
            && self.relocate(&session, &to).await.is_err()
        {
            self.not_moved(provider);
            return None;
        }
        let args: Vec<String> = args
            .into_iter()
            .map(|arg| arg.into_string())
            .collect::<Result<_, _>>()
            .ok()?;
        let request = rpc::AgentLaunchRequest {
            provider,
            prompt: None,
            setup: None,
            terminal: rpc::ShellLaunchRequest {
                session: slot.id.clone(),
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: size.rows,
                    cols: size.cols,
                    pixel_width: size.pixel_width,
                    pixel_height: size.pixel_height,
                },
                history_lines: u16::try_from(options.history_lines).unwrap_or(u16::MAX),
                palette: options.palette,
            },
        };
        let deadline = Instant::now() + LAUNCH_WAIT;
        let terminal = loop {
            match self.launch_agent_with(request.clone(), args.clone()).await {
                Ok(reply) => match reply.outcome {
                    rpc::LaunchOutcome::Started { terminal } => break terminal,
                    rpc::LaunchOutcome::Rejected { .. } => return None,
                },
                Err(TerminalSessionError::Busy) if Instant::now() < deadline => {
                    tokio::time::sleep(RETRY).await;
                }
                Err(_) => {
                    self.not_moved(provider);
                    return None;
                }
            }
        };
        if resumes {
            trust
                .note_move(TrustedProcessId::from_number(terminal), from)
                .await;
        }
        Some(())
    }

    /// The session an OpenCode agent takes along, and where to.
    fn opencode_session(&self, slot: &Slot) -> Option<(String, PathBuf)> {
        let moving = slot.moving.lock().unwrap_or_else(|p| p.into_inner());
        let moving = moving.as_ref()?;
        if moving.agent.provider != AgentProvider::OpenCode {
            return None;
        }
        let session = moving.agent.conversation.as_ref()?.session.clone();
        let to = match &moving.to {
            Some(to) => to.clone(),
            None => {
                let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
                state.trust.as_ref()?.workspace_root().to_path_buf()
            }
        };
        Some((session, to))
    }

    async fn relocate(&self, session: &str, to: &Path) -> io::Result<()> {
        let profile = {
            let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
            ready(&state)
                .ok()
                .filter(|trust| trust.current().trusted)
                .and_then(|_| state.agent_profiles())
                .and_then(|profiles| profiles.get(&AgentProvider::OpenCode))
                .cloned()
        };
        let profile = profile.ok_or_else(|| io::Error::other("OpenCode is not available"))?;
        opencode_import(&profile, session, to).await
    }

    fn not_moved(&self, provider: AgentProvider) {
        let state = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(notifications) = &state.notifications {
            notifications.publish(WorkspaceWarning::AgentNotMoved { provider });
        }
    }
}

/// Exports the conversation and imports it from the new checkout, which
/// gives it that directory and keeps its id (Electron `relocate`). Neither
/// command gets the person's config or plugins: with them it installs their
/// dependencies, exits meanwhile and leaves a lock behind.
async fn opencode_import(profile: &AgentLaunchProfile, session: &str, to: &Path) -> io::Result<()> {
    let private = Private::new()?;
    let file = private.0.join("session.json");
    let run = async |args: [&std::ffi::OsStr; 2], output: Stdio| {
        let mut command = tokio::process::Command::new(&profile.executable);
        command
            .args(args)
            .current_dir(to)
            .env_clear()
            .envs(&profile.environment)
            .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
            .env("XDG_CONFIG_HOME", private.0.join("config"))
            .env("XDG_STATE_HOME", private.0.join("state"))
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let status = tokio::time::timeout(RELOCATE_TIMEOUT, command.status()).await??;
        match status.success() {
            true => Ok(()),
            false => Err(io::Error::other(format!("opencode exited with {status}"))),
        }
    };
    // Straight to a file: OpenCode cuts a large export short in a pipe.
    let output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)?;
    run(["export".as_ref(), session.as_ref()], output.into()).await?;
    run(["import".as_ref(), file.as_os_str()], Stdio::null()).await
}

/// A directory only this user reads, gone with its holder: it holds a
/// conversation.
struct Private(PathBuf);

impl Private {
    fn new() -> io::Result<Self> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let name = format!("cate-opencode-{}-{}", std::process::id(), now.as_nanos());
        let path = std::env::temp_dir().join(name);
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Slot {
    /// The terminal is an ordinary one again.
    fn arrived(&self) {
        *self.moving.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.agent_reserved.store(false, Ordering::Release);
    }

    pub(super) fn is_moving(&self) -> bool {
        self.moving
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn an_opencode_session_is_exported_and_imported_from_the_new_checkout() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let program = root.join("opencode");
        // Records where it ran, its arguments and whose config it would read.
        fs::write(
            &program,
            "#!/bin/sh\n\
             printf '%s|%s|%s\\n' \"$PWD\" \"$1\" \"$OPENCODE_DISABLE_PROJECT_CONFIG\" >> \"$LOG\"\n\
             case $1 in\n\
             export) printf 'conversation %s' \"$2\" ;;\n\
             import) /bin/cat \"$2\" > \"$LOG.imported\"; printf '%s' \"$2\" > \"$LOG.file\" ;;\n\
             esac\n",
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let log = root.join("log");
        let profile = AgentLaunchProfile {
            executable: program,
            environment: [("LOG".to_owned(), log.to_str().unwrap().to_owned())].into(),
            hook_bridge: None,
        };

        opencode_import(&profile, "ses_1", &root).await.unwrap();
        let ran = fs::read_to_string(&log).unwrap();
        let here = root.display();
        assert_eq!(ran, format!("{here}|export|1\n{here}|import|1\n"));
        let imported = fs::read_to_string(root.join("log.imported")).unwrap();
        assert_eq!(imported, "conversation ses_1");
        let file = fs::read_to_string(root.join("log.file")).unwrap();
        assert!(!Path::new(&file).exists(), "the conversation stays behind");

        let gone = AgentLaunchProfile {
            executable: root.join("missing"),
            ..profile
        };
        assert!(opencode_import(&gone, "ses_1", &root).await.is_err());
    }
}
