use cate_model::{EpochId, PanelId};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU64,
};

/// The agent CLIs of the computer. `epoch` and `revision` are the computer's,
/// never a workspace's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerAgents {
    pub epoch: EpochId,
    pub revision: u64,
    /// None until the first inspection ended.
    pub agents: Option<Vec<crate::terminal_rpc::AgentSetup>>,
    /// The latest install or sign-in of each CLI, whichever workspace runs
    /// it.
    pub setups: Vec<AgentSetupRun>,
}

/// An install or sign-in of an agent CLI: one at a time for each on a
/// computer. It runs in a terminal of one of its workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSetupRun {
    pub id: u64,
    pub provider: cate_model::AgentProvider,
    pub action: crate::terminal_rpc::AgentSetupAction,
    pub status: AgentSetupStatus,
    /// Why it failed, for people.
    pub message: Option<String>,
    /// The folder of the workspace whose terminal it runs in.
    pub workspace: String,
    /// That terminal; None once it was closed.
    pub panel: Option<PanelId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentSetupStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelAgentSetupRequest {
    pub epoch: EpochId,
    pub id: u64,
}

/// An answer at most a minute old, or with `refresh` a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerLimitsQuery {
    pub refresh: bool,
}

/// The subscription limits of the accounts on the computer, under its epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComputerLimits {
    pub epoch: EpochId,
    pub limits: Vec<crate::terminal_rpc::AgentLimits>,
}

/// Where a watcher of one of the computer's answers is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerCursor {
    pub epoch: EpochId,
    pub revision: u64,
}

/// An answer at most 15 s old, or with `refresh` a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerAgentsQuery {
    pub refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeStopped {
    pub epoch: EpochId,
}

crate::rpc::methods! {
    include [];
    WorkspaceLocation, WORKSPACE_LOCATION, "runtime.workspaceLocation", () => Option<String>, Workspace, 1000;
    Machine, MACHINE, "runtime.machine", () => RuntimeMachine, Workspace, 5000;
    UpdateReadiness, UPDATE_READINESS, "runtime.updateReadiness", () => UpdateStatus, Workspace, 1000;
    CommitIdleUpdate, COMMIT_IDLE_UPDATE, "runtime.commitIdleUpdate", UpdateCommit => UpdateOutcome, Workspace, 10000;
    CommitConfirmedUpdate, COMMIT_CONFIRMED_UPDATE, "runtime.commitConfirmedUpdate", UpdateCommit => UpdateOutcome, Workspace, 10000;
    StopReadiness, STOP_READINESS, "runtime.stopReadiness", () => StopStatus, Workspace, 1000;
    CommitIdleStop, COMMIT_IDLE_STOP, "runtime.commitIdleStop", StopStatus => UpdateOutcome, Workspace, 10000;
    CommitConfirmedStop, COMMIT_CONFIRMED_STOP, "runtime.commitConfirmedStop", StopStatus => UpdateOutcome, Workspace, 10000;
    RepairReadiness, REPAIR_READINESS, "runtime.repairReadiness", () => UpdateStatus, LocalRepair, 1000;
    CommitIdleRepair, COMMIT_IDLE_REPAIR, "runtime.commitIdleRepair", UpdateCommit => UpdateOutcome, LocalRepair, 10000;
    CommitConfirmedRepair, COMMIT_CONFIRMED_REPAIR, "runtime.commitConfirmedRepair", UpdateCommit => UpdateOutcome, LocalRepair, 10000;
    WhenLeft, WHEN_LEFT, "runtime.whenLeft", () => LeaveOutcome, Workspace, 2000;
    Leave, LEAVE, "runtime.leave", () => (), Workspace, 1500;
    MachineSettings, MACHINE_SETTINGS, "runtime.machineSettings", () => MachineSettingsFeed, Workspace, 1000;
    SetMachineSetting, SET_MACHINE_SETTING, "runtime.setMachineSetting", MachineSettingChange => MachineSettingsFeed, Workspace, 5000;
    PollMachineSettings, POLL_MACHINE_SETTINGS, "runtime.pollMachineSettings", MachineSettingsCursor => MachineSettingsFeed, Workspace, 30000;
    ComputerAgentsState, COMPUTER_AGENTS, "runtime.computerAgents", ComputerAgentsQuery => ComputerAgents, Workspace, 30000;
    PollComputerAgents, POLL_COMPUTER_AGENTS, "runtime.pollComputerAgents", ComputerCursor => ComputerAgents, Workspace, 30000;
    CancelAgentSetup, CANCEL_AGENT_SETUP, "runtime.cancelAgentSetup", CancelAgentSetupRequest => ComputerAgents, Workspace, 5000;
    ComputerLimitsProbe, COMPUTER_LIMITS, "runtime.computerLimits", ComputerLimitsQuery => ComputerLimits, Workspace, 45000;
    PowerStatus, POWER_STATUS, "runtime.powerStatus", () => PowerSnapshot, Workspace, 1000;
    PollPowerStatus, POLL_POWER_STATUS, "runtime.pollPowerStatus", PowerCursor => PowerSnapshot, Workspace, 30000;
    SetKeepAwake, SET_KEEP_AWAKE, "runtime.setKeepAwake", PowerChange => PowerSnapshot, Workspace, 3000;
    SetKeepScreenOn, SET_KEEP_SCREEN_ON, "runtime.setKeepScreenOn", bool => PowerSnapshot, WorkspaceHost, 3000;
    SetLid, SET_LID, "runtime.setLid", bool => PowerSnapshot, WorkspaceHost, 3000;
    DirectNetwork, DIRECT_NETWORK, "runtime.directNetwork", () => DirectNetworkSnapshot, Workspace, 1000;
    SetDirectNetwork, SET_DIRECT_NETWORK, "runtime.setDirectNetwork", DirectNetworkChange => DirectNetworkSnapshot, Workspace, 10000;
    DirectAccess, DIRECT_ACCESS, "runtime.directAccess", () => DirectAccessSnapshot, Workspace, 1000;
    InviteDirectDevice, INVITE_DIRECT_DEVICE, "runtime.inviteDirectDevice", DirectInviteRequest => DirectInviteCode, WorkspaceHost, 5000;
    CancelDirectInvitation, CANCEL_DIRECT_INVITATION, "runtime.cancelDirectInvitation", DirectCancelInvitationRequest => bool, WorkspaceHost, 5000;
    RevokeDirectDevice, REVOKE_DIRECT_DEVICE, "runtime.revokeDirectDevice", DirectRevokeRequest => bool, WorkspaceHost, 5000;
    DevicePushStatus, DEVICE_PUSH_STATUS, "runtime.pushStatus", () => crate::push::PushStatus, Workspace, 1000;
    RegisterDevicePush, REGISTER_DEVICE_PUSH, "runtime.registerPush", crate::push::PushRegistration => crate::push::PushStatus, Workspace, 5000;
    UnregisterDevicePush, UNREGISTER_DEVICE_PUSH, "runtime.unregisterPush", () => crate::push::PushStatus, Workspace, 5000;
}

/// The longest machine name, in bytes.
pub const MAX_MACHINE_NAME: usize = 128;

/// The machine the runtime runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeMachine {
    /// A peer's text; [`Self::name`] checks it.
    name: Option<String>,
    /// It sleeps on its own (a laptop or desktop, not a server), so keeping
    /// it awake means something.
    pub sleeps: bool,
}

impl RuntimeMachine {
    /// Named by its host name, without the `.local` of the local network.
    pub fn new(host: &str, sleeps: bool) -> Self {
        let name = host.strip_suffix(".local").unwrap_or(host);
        Self {
            name: valid_machine_name(name).then(|| name.to_owned()),
            sleeps,
        }
    }

    /// The machine as its owner knows it, when the name can be shown.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref().filter(|name| valid_machine_name(name))
    }
}

pub fn valid_machine_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= MAX_MACHINE_NAME && !name.chars().any(char::is_control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum DirectNetworkMode {
    Off,
    Direct {
        bind: SocketAddr,
    },
    /// From anywhere, through Cate Connect.
    Connect,
}

/// How a runtime stands with Cate Connect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectState {
    /// This runtime knows no service.
    NotSetUp,
    /// Access from anywhere is off.
    #[default]
    Off,
    Registering,
    Registered,
    /// The last registration failed. The runtime keeps trying.
    Unreachable,
}

impl ConnectState {
    /// Why nobody can join from another network right now, for people.
    pub const fn problem(self) -> Option<&'static str> {
        match self {
            Self::NotSetUp => {
                Some("Anywhere is not set up. This Cate knows no Cate Connect service.")
            }
            Self::Unreachable => {
                Some("Cate Connect is unreachable. Check your internet connection.")
            }
            Self::Off | Self::Registering | Self::Registered => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectNetworkSnapshot {
    pub epoch: EpochId,
    pub revision: u64,
    pub mode: DirectNetworkMode,
    pub bound: Option<SocketAddr>,
    pub can_change: bool,
    pub unavailable: bool,
    pub connect: ConnectState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectNetworkChange {
    pub epoch: EpochId,
    pub expected_revision: u64,
    pub mode: DirectNetworkMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectAccessSnapshot {
    pub epoch: EpochId,
    pub bound: Option<SocketAddr>,
    pub can_manage: bool,
    /// The network grants of the running listener.
    pub approved_devices: Vec<String>,
    /// Every device that has opened this workspace, also with access off.
    pub devices: Vec<WorkspaceDevice>,
    pub pending_invitation_id: Option<NonZeroU64>,
}

/// A device that has opened this workspace, or paired to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceDevice {
    pub device_key: String,
    /// What the device called itself last; empty before it first connects.
    pub name: String,
    /// It paired with a code; otherwise it joined as the machine's user.
    pub paired: bool,
    pub last_seen_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectInviteRequest {
    pub epoch: EpochId,
    /// The person sharing confirmed, this time, that whoever joins can use
    /// the host machine as its user. The runtime refuses the request without it.
    pub acknowledged: bool,
    pub advertised_ip: Option<IpAddr>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectInviteCode {
    pub id: NonZeroU64,
    pub code: String,
    /// Why another device on the same network will not reach this invitation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_network_problem: Option<SameNetworkProblem>,
}

/// A same-network invitation that other devices cannot use, judged on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SameNetworkProblem {
    /// The host has a public IPv4 address, so its network keeps devices apart.
    PublicNetwork,
    /// The invitation advertises no address on a local network.
    NoPrivateAddress,
}

impl SameNetworkProblem {
    /// What to tell the person about a same-network invitation that will not work.
    pub const fn message(self) -> &'static str {
        match self {
            Self::PublicNetwork => "This network keeps devices apart.",
            Self::NoPrivateAddress => "This machine has no local network address.",
        }
    }
}

impl Drop for DirectInviteCode {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.code);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectCancelInvitationRequest {
    pub epoch: EpochId,
    pub id: NonZeroU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectRevokeRequest {
    pub epoch: EpochId,
    pub device_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum KeepAwake {
    Off,
    Timed { seconds: u32 },
    UntilStopped,
}

pub const MAX_KEEP_AWAKE_SECONDS: u32 = 5 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PowerSnapshot {
    pub epoch: EpochId,
    pub revision: u64,
    pub supported: bool,
    pub mode: KeepAwake,
    /// Scheduled end of a timed manual assertion, in runtime-machine Unix milliseconds.
    pub expires_at_ms: Option<u64>,
    pub automatic: bool,
    /// A keep-awake request also keeps the computer's screen on.
    pub keep_screen_on: bool,
    pub can_keep_screen_on: bool,
    /// None on a computer without a lid, or one that cannot run with it closed.
    pub lid: Option<LidState>,
    /// Why the last change of the lid did not happen.
    pub lid_refusal: Option<String>,
}

/// Whether the computer runs on with its lid closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LidState {
    Off,
    /// Its password prompt shows.
    Asking,
    On,
    /// A restart cut a request off, and the computer still does not sleep.
    Left,
}

impl PowerSnapshot {
    pub fn cursor(&self) -> PowerCursor {
        PowerCursor {
            epoch: self.epoch.clone(),
            revision: self.revision,
            automatic: self.automatic,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PowerCursor {
    pub epoch: EpochId,
    /// Revision of the manual request. Automatic assertions leave it unchanged.
    pub revision: u64,
    pub automatic: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PowerChange {
    pub epoch: EpochId,
    pub expected_revision: u64,
    pub mode: KeepAwake,
}

/// A kind of running work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkKind {
    /// An agent in a turn.
    Agents,
    /// A program in a terminal other than its shell.
    Commands,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunningWork {
    pub kind: WorkKind,
    /// The panel title of an agent, or the program's name.
    pub label: String,
    pub panel: Option<PanelId>,
}

/// What happens to the runtime once every connection of the caller's device
/// is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeaveOutcome {
    /// No other device is connected and nothing keeps the runtime running.
    pub stops: bool,
    /// Names of the other devices connected now.
    pub other_devices: Vec<String>,
    /// What runs now; it ends when the runtime stops.
    pub work: Vec<RunningWork>,
}

/// One reply of the machine settings. Keys and values are
/// the cate-model settings catalog's; the runtime validates every write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum MachineSettingsFeed {
    /// Every value the service owns at `revision`.
    #[serde(rename_all = "camelCase")]
    Snapshot {
        epoch: EpochId,
        revision: u64,
        values: serde_json::Map<String, serde_json::Value>,
    },
    /// The keys that moved from `revision - 1` to `revision`.
    #[serde(rename_all = "camelCase")]
    Change {
        epoch: EpochId,
        revision: u64,
        patch: serde_json::Map<String, serde_json::Value>,
    },
}

impl MachineSettingsFeed {
    pub fn cursor(&self) -> MachineSettingsCursor {
        let (Self::Snapshot {
            epoch, revision, ..
        }
        | Self::Change {
            epoch, revision, ..
        }) = self;
        MachineSettingsCursor {
            epoch: epoch.clone(),
            revision: *revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineSettingsCursor {
    pub epoch: EpochId,
    pub revision: u64,
}

/// Set one catalog key. The reply is the change it made, or an empty change
/// at the current revision when the value already held.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MachineSettingChange {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Readiness {
    Idle,
    Busy,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateStatus {
    pub epoch: EpochId,
    pub readiness: Readiness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopStatus {
    pub epoch: EpochId,
    pub readiness: Readiness,
    pub clients: u32,
    pub membership_revision: u64,
    /// Processes run or texts are open. In a confirmed stop, whether running
    /// work may end: without it the runtime answers busy when work runs.
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateCommit {
    pub expected_epoch: EpochId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateOutcome {
    Committed,
    StaleEpoch,
    Busy,
    Shared,
}
