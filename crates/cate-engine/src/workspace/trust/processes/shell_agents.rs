//! Agents a person starts by hand in a document shell (legacy `presence.ts`).
//! The agent's own hook proves it: a hook admitted from a job of the shell
//! opens the agent, and it ends with that job. The job is the one in the
//! terminal's foreground; nothing is guessed from process names.
use super::{
    AgentEntry, Entry, State, TrustedProcessError, TrustedProcessSpec, boot, conversation,
    prompts, step_time,
};
use crate::workspace::trust::{HookPeer, hook_peer::leads_job};
use cate_model::{AgentHookMode, AgentProvider};
use cate_protocol::terminal_rpc::SessionId;
use rustix::process::Pid;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;

pub(super) struct ShellAgents {
    session: SessionId,
    /// Whose hooks were in the checkout when the shell opened.
    installed: Vec<AgentProvider>,
    environment: BTreeMap<OsString, OsString>,
    cwd: PathBuf,
    /// The job that runs the open agent.
    job: Option<Pid>,
}

impl ShellAgents {
    pub(super) fn new(
        session: SessionId,
        installed: Vec<AgentProvider>,
        environment: &BTreeMap<OsString, OsString>,
        cwd: &Path,
    ) -> Self {
        Self {
            session,
            installed,
            environment: environment.clone(),
            cwd: cwd.to_owned(),
            job: None,
        }
    }
}

/// The provider a hook names itself. Cate's CLI adds it where no launch fixed
/// the provider.
pub(super) fn reported_provider(payload: &serde_json::Value) -> Option<AgentProvider> {
    let reported = payload[cate_protocol::external_api::HOOK_PROVIDER_FIELD].as_str()?;
    AgentProvider::ALL
        .into_iter()
        .find(|provider| provider.as_str() == reported)
}

/// Writes the hooks of every agent used here into the checkout, as each new
/// terminal does (legacy `prepareWorkspace`). A file that cannot be written
/// never keeps the shell from opening.
pub(super) fn prepare(
    state: &State,
    bridge: Option<&Path>,
    spec: &mut TrustedProcessSpec,
    (root, cwd): (&Path, &Path),
    identity: (u64, u64),
) -> Vec<AgentProvider> {
    let mut installed = Vec::new();
    for provider in AgentProvider::ALL {
        let Ok(mode) = state.agent_hooks.mode(provider) else {
            continue;
        };
        let folder = crate::agent_hooks::folder(provider);
        let bridge = match mode {
            AgentHookMode::Off => None,
            AgentHookMode::Auto if ![root, cwd].iter().any(|at| at.join(folder).is_dir()) => {
                continue;
            }
            _ if bridge.is_none() => continue,
            _ => bridge,
        };
        let written = crate::agent_hooks::configure_matching(cwd, identity, provider, bridge);
        if written.is_ok() && bridge.is_some() {
            if provider == AgentProvider::Codex {
                spec.environment
                    .entry("CODEX_EXEC_SERVER_URL".into())
                    .or_default();
            }
            installed.push(provider);
        }
    }
    installed
}

impl Entry {
    /// Whether a hook may speak for an agent in this shell: it comes from a
    /// job of the shell, and while an agent is open, from that agent.
    pub(super) fn admits_shell_agent(
        &self,
        peer: HookPeer,
        shell: Pid,
        reported: Option<AgentProvider>,
    ) -> bool {
        let Some(shell_agents) = &self.shell_agents else {
            return false;
        };
        let open = shell_agents.job.filter(|job| leads_job(shell, *job));
        let Some(job) = open.or_else(|| self.foreground_job()) else {
            return false;
        };
        if !peer.runs_in(shell, job) {
            return false;
        }
        let Some(reported) = reported else {
            // Admission comes before the payload; every hook is checked again.
            return true;
        };
        shell_agents.installed.contains(&reported)
            && (open.is_none() || self.agent_provider() == Some(reported))
    }

    /// The process group in the terminal's foreground: what the person runs.
    fn foreground_job(&self) -> Option<Pid> {
        self.pty
            .as_ref()?
            .foreground_process_group()
            .and_then(|group| Pid::from_raw(i32::try_from(group).ok()?))
    }

    pub(super) fn open_shell_agent(
        &mut self,
        provider: AgentProvider,
        changes: watch::Sender<()>,
    ) -> Result<(), TrustedProcessError> {
        let shell = self
            .child
            .as_ref()
            .map(Pid::from_child)
            .ok_or(TrustedProcessError::Unknown)?;
        let foreground = self.foreground_job();
        let shell_agents = self
            .shell_agents
            .as_mut()
            .ok_or(TrustedProcessError::Unknown)?;
        if self.agent.is_some() && shell_agents.job.is_some_and(|job| leads_job(shell, job)) {
            return Ok(());
        }
        let job = foreground.ok_or(TrustedProcessError::Unknown)?;
        let mut spec = TrustedProcessSpec {
            program: PathBuf::new(),
            args: Vec::new(),
            environment: shell_agents.environment.clone(),
        };
        let codex_hooks = (provider == AgentProvider::Codex)
            .then(|| {
                spec.program = crate::terminal_sessions::find_program(
                    spec.environment.get(OsStr::new("PATH"))?.to_str()?,
                    provider.definition().executable,
                )?;
                Some(Arc::new(super::codex_hook_probe(&spec, &shell_agents.cwd)))
            })
            .flatten();
        shell_agents.job = Some(job);
        self.agent = Some(AgentEntry {
            session: shell_agents.session.clone(),
            activity: cate_model::AgentActivity::new(provider),
            prompts: prompts::Queue::new(
                changes,
                Some(&shell_agents.cwd),
                prompts::FileRoute::of(provider, true),
            ),
            boot: boot::Boot::new(provider, true, None),
            receivable: false,
            confirm_interrupt: None,
            transcript: conversation::Transcript::configured(provider, &spec, &shell_agents.cwd),
            resume_binding: None,
            steps: Default::default(),
            steps_since: step_time(),
            codex_hooks,
        });
        Ok(())
    }

    /// The agent of a shell ends with the job that ran it.
    pub(super) fn retire_shell_agent(&mut self) {
        let Some(shell_agents) = &mut self.shell_agents else {
            return;
        };
        let Some(job) = shell_agents.job else {
            return;
        };
        let open = !self.finished
            && self
                .child
                .as_ref()
                .is_some_and(|child| leads_job(Pid::from_child(child), job));
        if !open {
            shell_agents.job = None;
            self.agent = None;
        }
    }
}
