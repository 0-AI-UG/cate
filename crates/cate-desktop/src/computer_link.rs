//! What the settings window and Share ask of one computer, this one or any
//! other: its settings, devices and network access, agent CLIs and GitHub
//! account. These are the computer's, so no workspace is involved.
//!
//! Connections apart, so that a slow question (GitHub) holds back no setting
//! and a watch of the agent CLIs holds back nothing.
use crate::{
    ComputerList, DirectAccessCommand, DirectAccessResponse,
    document_session::DirectAccessRequests, this_machine::MachineControl,
};
use cate_model::EpochId;
use cate_protocol::{
    Message, RpcError, RpcErrorCode, RpcMethod,
    github_rpc::{self, GitHubConnection, GitHubLoginOperation, GitHubLoginState},
    runtime_rpc::{
        self as rpc, AgentSetupRun, MachineSettingChange, MachineSettingsCursor,
        MachineSettingsFeed,
    },
    terminal_rpc::AgentSetup,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, mpsc};

/// How often a setting someone else may change is read again.
const REREAD: Duration = Duration::from_secs(1);

type Lane = Arc<Mutex<Option<MachineControl>>>;

enum Answer {
    Epoch(Option<EpochId>),
    Settings(u64, Result<MachineSettingsFeed, RpcError>, bool),
    Access(u64, u64, cate_protocol::Reply),
    Connection(Result<GitHubConnection, RpcErrorCode>),
    Login(Result<GitHubLoginState, RpcErrorCode>),
    Agents(Option<rpc::ComputerAgents>),
    SetupCancelled(Option<rpc::ComputerAgents>),
}

pub struct ComputerLink {
    computers: ComputerList,
    key: String,
    id: u64,
    quick: Lane,
    slow: Lane,
    watch: Lane,
    answered: mpsc::UnboundedSender<Answer>,
    answers: mpsc::UnboundedReceiver<Answer>,
    epoch: Option<EpochId>,
    asking_epoch: bool,
    settings_generation: u64,
    settings_asked: bool,
    settings: Option<(Result<MachineSettingsFeed, RpcError>, bool)>,
    access: DirectAccessRequests,
    access_generation: u64,
    connection_asked: bool,
    connection: Option<Result<GitHubConnection, RpcErrorCode>>,
    login: Option<Result<GitHubLoginState, RpcErrorCode>>,
    login_asked: bool,
    agents_asked: bool,
    /// The newest answer about the agent CLIs.
    agents: Option<rpc::ComputerAgents>,
}

fn unreachable_computer() -> RpcError {
    RpcError {
        code: RpcErrorCode::Internal,
        message: "The computer did not answer.".into(),
    }
}

/// The lane's connection, made again after one that failed.
async fn connected<'a>(
    computers: &ComputerList,
    key: &str,
    lane: &'a mut Option<MachineControl>,
) -> Option<&'a mut MachineControl> {
    if lane.is_none() {
        *lane = computers
            .connect(key)
            .await
            .ok()
            .filter(MachineControl::compatible);
        // Nothing runs on this connection, so a daemon does not wait for it
        // to come back once it is gone.
        if let Some(machine) = lane.as_mut() {
            let _ = machine.try_call::<rpc::Leave>(&()).await;
        }
    }
    lane.as_mut()
}

async fn ask<M: RpcMethod>(
    computers: &ComputerList,
    key: &str,
    lane: &Lane,
    params: &M::Params,
) -> Result<M::Output, RpcError> {
    let mut lane = lane.lock().await;
    let Some(machine) = connected(computers, key, &mut lane).await else {
        return Err(unreachable_computer());
    };
    match machine.ask::<M>(params).await {
        Ok(answer) => answer,
        Err(_) => {
            *lane = None;
            Err(unreachable_computer())
        }
    }
}

impl ComputerLink {
    /// A link to the computer `key`; nothing is asked before the first call.
    pub fn new(computers: ComputerList, key: String) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (answered, answers) = mpsc::unbounded_channel();
        Self {
            computers,
            key,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            quick: Lane::default(),
            slow: Lane::default(),
            watch: Lane::default(),
            answered,
            answers,
            epoch: None,
            asking_epoch: false,
            settings_generation: 0,
            settings_asked: false,
            settings: None,
            access: DirectAccessRequests::default(),
            access_generation: 0,
            connection_asked: false,
            connection: None,
            login: None,
            login_asked: false,
            agents_asked: false,
            agents: None,
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// This link and the daemon it reached; a change of either starts over.
    pub fn binding(&self) -> Option<(u64, &EpochId)> {
        self.epoch.as_ref().map(|epoch| (self.id, epoch))
    }

    fn spawn<F>(&self, lane: &Lane, work: impl FnOnce(ComputerList, String, Lane) -> F)
    where
        F: Future<Output = Answer> + Send + 'static,
    {
        let work = work(self.computers.clone(), self.key.clone(), Arc::clone(lane));
        let answered = self.answered.clone();
        tokio::spawn(async move {
            let _ = answered.send(work.await);
        });
    }

    /// Learns the daemon's epoch, which devices and network access are asked
    /// under.
    pub fn ask_epoch(&mut self) {
        if self.asking_epoch || self.epoch.is_some() {
            return;
        }
        self.asking_epoch = true;
        self.spawn(&self.quick, |computers, key, lane| async move {
            let network = ask::<rpc::DirectNetwork>(&computers, &key, &lane, &()).await;
            Answer::Epoch(network.ok().map(|network| network.epoch))
        });
    }

    /// Waits for the next answer and keeps it for whoever takes it.
    pub async fn wait(&mut self) {
        let Some(answer) = self.answers.recv().await else {
            return std::future::pending().await;
        };
        match answer {
            Answer::Epoch(epoch) => {
                self.asking_epoch = false;
                self.epoch = epoch;
            }
            Answer::Settings(generation, reply, observed) => {
                if generation == self.settings_generation {
                    self.settings_asked = false;
                    self.settings = Some((reply, observed));
                }
            }
            Answer::Access(generation, id, reply) => {
                if generation == self.access_generation {
                    self.access.receive(id, reply);
                }
            }
            Answer::Connection(connection) => {
                self.connection_asked = false;
                self.connection = Some(connection);
            }
            Answer::Login(login) => {
                self.login_asked = false;
                self.login = Some(login);
            }
            Answer::Agents(agents) => {
                self.agents_asked = false;
                match agents {
                    Some(agents) => self.keep_agents(agents),
                    // Asked from the start again, also of another daemon.
                    None => {
                        if let Some(last) = &mut self.agents {
                            last.revision = u64::MAX;
                        }
                    }
                }
            }
            Answer::SetupCancelled(agents) => {
                if let Some(agents) = agents {
                    self.keep_agents(agents);
                }
            }
        }
    }

    pub fn observe_machine_settings(&mut self, after: Option<MachineSettingsCursor>) -> bool {
        if self.settings_asked || self.settings.is_some() {
            return false;
        }
        self.settings_asked = true;
        let generation = self.settings_generation;
        let wait = after.map(|_| REREAD);
        self.spawn(&self.quick, move |computers, key, lane| async move {
            if let Some(wait) = wait {
                tokio::time::sleep(wait).await;
            }
            let reply = ask::<rpc::MachineSettings>(&computers, &key, &lane, &()).await;
            Answer::Settings(generation, reply, true)
        });
        true
    }

    pub fn set_machine_setting(&mut self, change: &MachineSettingChange) -> bool {
        // A read still out is of the value before this.
        self.settings_generation += 1;
        self.settings = None;
        self.settings_asked = true;
        let generation = self.settings_generation;
        let change = change.clone();
        self.spawn(&self.quick, move |computers, key, lane| async move {
            let reply = ask::<rpc::SetMachineSetting>(&computers, &key, &lane, &change).await;
            Answer::Settings(generation, reply, false)
        });
        true
    }

    #[allow(clippy::type_complexity)]
    pub fn take_machine_settings_reply(
        &mut self,
    ) -> Option<(Result<MachineSettingsFeed, RpcError>, bool)> {
        self.settings.take()
    }

    pub fn request_direct_access(&mut self, command: DirectAccessCommand) -> bool {
        let Some(epoch) = self.epoch.clone() else {
            return false;
        };
        if !self.access.queue(command, &epoch) {
            return false;
        }
        let Some(message @ Message::Request { id, .. }) = self.access.take_request() else {
            return false;
        };
        let generation = self.access_generation;
        self.spawn(&self.quick, move |computers, key, lane| async move {
            let mut lane = lane.lock().await;
            let mut reply = None;
            if let Some(machine) = connected(&computers, &key, &mut lane).await {
                // Longer than any of these methods may take.
                reply = machine.exchange(message, 10_000).await.ok();
                if reply.is_none() {
                    *lane = None;
                }
            }
            let reply =
                reply.unwrap_or_else(|| cate_protocol::Reply::Error(unreachable_computer()));
            Answer::Access(generation, id, reply)
        });
        true
    }

    pub fn cancel_direct_access(&mut self) {
        self.access_generation += 1;
        self.access.cancel();
        // The answer of what was cancelled is not waited for.
        let _ = self.access.take_request();
    }

    pub fn take_direct_access_reply(&mut self) -> Option<Result<DirectAccessResponse, RpcError>> {
        self.access.take_result()
    }

    pub fn request_connection(&mut self) -> bool {
        if self.connection_asked {
            return false;
        }
        self.connection_asked = true;
        self.spawn(&self.slow, |computers, key, lane| async move {
            let answer = ask::<github_rpc::Connection>(&computers, &key, &lane, &()).await;
            Answer::Connection(answer.map_err(|error| error.code))
        });
        true
    }

    pub fn connection_requested(&self) -> bool {
        self.connection_asked || self.connection.is_some()
    }

    pub fn take_connection(&mut self) -> Option<Result<GitHubConnection, RpcErrorCode>> {
        self.connection.take()
    }

    pub fn request_login(&mut self, operation: GitHubLoginOperation) -> bool {
        if self.login_asked {
            return false;
        }
        self.login_asked = true;
        self.spawn(&self.quick, move |computers, key, lane| async move {
            let request = github_rpc::GitHubLoginRequest { operation };
            let answer = ask::<github_rpc::Login>(&computers, &key, &lane, &request).await;
            Answer::Login(answer.map_err(|error| error.code))
        });
        true
    }

    pub fn take_login(&mut self) -> Option<Result<GitHubLoginState, RpcErrorCode>> {
        self.login.take()
    }

    fn keep_agents(&mut self, mut agents: rpc::ComputerAgents) {
        if let Some(last) = &self.agents
            && last.epoch == agents.epoch
            && last.revision != u64::MAX
            && last.revision > agents.revision
        {
            return;
        }
        // The CLIs stay shown while the computer inspects them again.
        if agents.agents.is_none() {
            agents.agents = self.agents.take().and_then(|last| last.agents);
        }
        self.agents = Some(agents);
    }

    /// Asks for the agent CLIs unless that question is still out: at first as
    /// they are, then for the next change.
    pub fn request_agents(&mut self) {
        if self.agents_asked {
            return;
        }
        self.agents_asked = true;
        let cursor = self
            .agents
            .as_ref()
            .filter(|last| last.revision != u64::MAX)
            .map(|last| rpc::ComputerCursor {
                epoch: last.epoch.clone(),
                revision: last.revision,
            });
        self.spawn(&self.watch, |computers, key, lane| async move {
            let answer = match cursor {
                Some(cursor) => {
                    ask::<rpc::PollComputerAgents>(&computers, &key, &lane, &cursor).await
                }
                None => {
                    let query = rpc::ComputerAgentsQuery { refresh: false };
                    ask::<rpc::ComputerAgentsState>(&computers, &key, &lane, &query).await
                }
            };
            Answer::Agents(answer.ok())
        });
    }

    /// The agent CLIs as the computer last said; None until it did.
    pub fn agents(&self) -> Option<&Vec<AgentSetup>> {
        self.agents.as_ref()?.agents.as_ref()
    }

    /// The installs and sign-ins the computer runs or ran last.
    pub fn agent_setups(&self) -> &[AgentSetupRun] {
        self.agents.as_ref().map_or(&[], |agents| &agents.setups)
    }

    /// Cancels the install or sign-in `id`.
    pub fn cancel_agent_setup(&mut self, id: u64) {
        let Some(epoch) = self.agents.as_ref().map(|agents| agents.epoch.clone()) else {
            return;
        };
        let request = rpc::CancelAgentSetupRequest { epoch, id };
        self.spawn(&self.quick, |computers, key, lane| async move {
            let answer = ask::<rpc::CancelAgentSetup>(&computers, &key, &lane, &request).await;
            Answer::SetupCancelled(answer.ok())
        });
    }
}

/// Toggles keep awake of the computer `key` (the shortcut while no workspace
/// shows): a request of a person ends, else it stays awake until Cate stops.
/// Returns what holds then.
pub async fn toggle_keep_awake(
    computers: ComputerList,
    key: String,
) -> Result<rpc::KeepAwake, RpcError> {
    let _launching = computers.hold(&key).await;
    let lane = Lane::default();
    let mut power = ask::<rpc::PowerStatus>(&computers, &key, &lane, &()).await?;
    if power.supported {
        let change = rpc::PowerChange {
            epoch: power.epoch,
            expected_revision: power.revision,
            mode: match power.mode {
                rpc::KeepAwake::Off => rpc::KeepAwake::UntilStopped,
                _ => rpc::KeepAwake::Off,
            },
        };
        power = ask::<rpc::SetKeepAwake>(&computers, &key, &lane, &change).await?;
    }
    if let Some(machine) = lane.lock().await.take() {
        machine.leave().await;
    }
    Ok(power.mode)
}
