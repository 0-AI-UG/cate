use super::*;
use crate::agent_rpc::{AgentHooksIssue, PromptState, valid_prompt_text};
use std::{fmt, num::NonZeroU64, str::FromStr};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AgentPromptId {
    pub epoch: EpochId,
    pub terminal: NonZeroU64,
    pub sequence: NonZeroU64,
}
impl fmt::Display for AgentPromptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}",
            self.epoch.as_str(),
            self.terminal,
            self.sequence
        )
    }
}
impl FromStr for AgentPromptId {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "invalid agent prompt ID";
        let (epoch, numbers) = value.split_once(':').ok_or(INVALID)?;
        let (terminal, sequence) = numbers.split_once(':').ok_or(INVALID)?;
        let parse = |part: &str| {
            part.parse::<NonZeroU64>()
                .ok()
                .filter(|number| number.to_string() == part)
                .ok_or(INVALID)
        };
        Ok(Self {
            epoch: EpochId::new(epoch).map_err(|_| INVALID)?,
            terminal: parse(terminal)?,
            sequence: parse(sequence)?,
        })
    }
}
impl TryFrom<String> for AgentPromptId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}
impl From<AgentPromptId> for String {
    fn from(value: AgentPromptId) -> Self {
        value.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptSend {
    pub target_panel_id: String,
    pub prompt: String,
    /// Do not wait for the turn: interrupt what the agent does and send this
    /// next.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub now: bool,
}
impl AgentPromptSend {
    pub fn valid(&self) -> bool {
        valid_selector(&self.target_panel_id) && valid_prompt_text(&self.prompt)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptReceipt {
    pub prompt_id: AgentPromptId,
    pub state: PromptSent,
}
/// What became of a prompt as it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PromptSent {
    /// It is being typed.
    Sent,
    /// The agent cannot take it yet; it goes as a turn of its own.
    Queued,
    /// The turn is being stopped, and it goes next.
    Interrupting,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptTarget {
    pub target_panel_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptEntry {
    pub prompt_id: AgentPromptId,
    pub prompt: String,
    pub state: PromptState,
    /// Why a failed prompt was not taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptList {
    pub panel_id: PanelId,
    pub prompts: Vec<AgentPromptEntry>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptWithdraw {
    pub target_panel_id: String,
    pub prompt_id: AgentPromptId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentRun {
    pub panel_id: PanelId,
    pub title: String,
    pub agent_id: cate_model::AgentProvider,
    pub state: cate_model::AgentStatus,
    pub can_receive_prompt: bool,
    /// Why no prompt goes out until a person acts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<AgentHooksIssue>,
    pub prompts: AgentPromptCounts,
}

impl AgentRun {
    pub fn ready_for_wait(&self) -> bool {
        // Nothing more to wait for: only a person can go on.
        self.blocked.is_some()
            || self.can_receive_prompt
                && (self.prompts.failed > 0 || self.prompts == AgentPromptCounts::default())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPromptCounts {
    pub queued: u16,
    pub sending: u16,
    pub awaiting_consumption: u16,
    pub failed: u16,
}

pub const AGENT_WAIT_TIMEOUT_ARG: &str = "wait-timeout";
pub const AGENT_WAIT_MIN_MS: u32 = 5_000;
pub const AGENT_WAIT_MAX_MS: u32 = 60_000;
pub const AGENT_WAIT_DEFAULT_MS: &str = "30000";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentWaitRequest {
    pub panels: Vec<String>,
    pub timeout_ms: u32,
}
impl AgentWaitRequest {
    pub fn valid(&self) -> bool {
        (AGENT_WAIT_MIN_MS..=AGENT_WAIT_MAX_MS).contains(&self.timeout_ms)
            && self.panels.len() <= crate::terminal_rpc::MAX_SESSIONS
            && self.panels.iter().all(|panel| valid_selector(panel))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentWaitReply {
    pub agents: Vec<AgentRun>,
    pub timed_out: bool,
}

pub const MAX_AGENT_START_PROMPT_BYTES: usize = 50_000;
pub const MAX_AGENT_START_TITLE_CHARS: usize = 80;
pub const AGENT_ID_ARG: &str = "agent";
pub const AGENT_TITLE_ARG: &str = "title";
pub const AGENT_WORKTREE_ARG: &str = "worktree";
pub const AGENT_NEW_WORKTREE_ARG: &str = "new-worktree";
pub const AGENT_CANVAS_ARG: &str = "canvas";

/// Start an agent CLI in a new terminal panel: next to the calling panel, or
/// on the canvas of `canvas_panel_id`. With `terminal_panel_id` it runs in
/// that idle terminal panel instead. Its prompt is queued for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentStartRequest {
    pub prompt: String,
    /// Absent: the first agent CLI found in this workspace.
    pub agent_id: Option<cate_model::AgentProvider>,
    /// The shell of this terminal panel is replaced; its title stays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_panel_id: Option<String>,
    pub title: Option<String>,
    /// Absent: the calling panel's checkout.
    pub worktree_id: Option<cate_model::WorktreeId>,
    /// Create a worktree with this name from HEAD and run in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_worktree: Option<String>,
    pub canvas_panel_id: Option<String>,
    /// Where on that canvas. Absent: the first free place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<cate_model::Point>,
}
impl AgentStartRequest {
    pub fn valid(&self) -> bool {
        self.prompt.len() <= MAX_AGENT_START_PROMPT_BYTES
            && valid_prompt_text(&self.prompt)
            && self.title.as_ref().is_none_or(|title| {
                !title.trim().is_empty()
                    && title.chars().count() <= MAX_AGENT_START_TITLE_CHARS
                    && !title.chars().any(char::is_control)
            })
            && [&self.canvas_panel_id, &self.terminal_panel_id]
                .into_iter()
                .flatten()
                .all(|panel| valid_selector(panel))
            && self.new_worktree.as_ref().is_none_or(|name| {
                !name.trim().is_empty()
                    && name.len() <= crate::repository_rpc::MAX_WORKTREE_NAME_BYTES
            })
            && !(self.worktree_id.is_some() && self.new_worktree.is_some())
            && self
                .position
                .is_none_or(|at| at.x.is_finite() && at.y.is_finite())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentStarted {
    pub panel_id: PanelId,
    pub agent_id: cate_model::AgentProvider,
}
/// One agent CLI: `ready` when it is installed where this workspace's
/// terminals run and its Cate integration is on in the workspace root, so
/// `cate agent start` can give it a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentType {
    pub agent_id: cate_model::AgentProvider,
    pub display_name: String,
    pub ready: bool,
}

pub const AGENT_START: ApiCommand = ApiCommand {
    method: StartAgent::SPEC,
    words: ["agent", "start"],
    help: "Start an agent on a prompt in a new terminal panel, or in an idle one",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::AgentStarted,
    arguments: ApiArguments::AgentStart,
};
pub const AGENT_TYPES: ApiCommand = ApiCommand {
    method: ListAgentTypes::SPEC,
    words: ["agent", "types"],
    help: "List the agent CLIs and whether each can start in this workspace",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::AgentTypes,
    arguments: ApiArguments::AgentTypes,
};
pub const AGENT_PANEL_ARG: &str = "panel";
pub const AGENT_LIST: ApiCommand = ApiCommand {
    method: ListAgents::SPEC,
    words: ["agent", "list"],
    help: "List live agent panels and summarize pending prompts",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::None,
    format: ApiFormat::AgentRuns,
    arguments: ApiArguments::AgentList,
};
pub const AGENT_READ: ApiCommand = ApiCommand {
    method: ReadAgentConversation::SPEC,
    words: ["agent", "read"],
    help: "Read the latest messages from an agent's conversation",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::AgentConversation,
    arguments: ApiArguments::AgentRead,
};
pub const AGENT_WAIT: ApiCommand = ApiCommand {
    method: WaitForAgents::SPEC,
    words: ["agent", "wait"],
    help: "Wait for agents to reach their prompts and finish delivering queued work",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::AgentWait,
    arguments: ApiArguments::AgentWait,
};
pub const AGENT_SEND: ApiCommand = ApiCommand {
    method: SendAgentPrompt::SPEC,
    words: ["agent", "send"],
    help: "Send a prompt to an agent panel: to a busy agent it is queued and runs as a turn of its own after the current one, unless --now; prints its prompt ID and which it was",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::PromptId,
    arguments: ApiArguments::AgentSend,
};
pub const AGENT_PROMPTS: ApiCommand = ApiCommand {
    method: ListAgentPrompts::SPEC,
    words: ["agent", "prompts"],
    help: "List prompts and their delivery state for an agent panel",
    access: ApiAccess::Read,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::AgentPrompts,
    arguments: ApiArguments::AgentPrompts,
};
pub const AGENT_WITHDRAW: ApiCommand = ApiCommand {
    method: WithdrawAgentPrompt::SPEC,
    words: ["agent", "withdraw"],
    help: "Withdraw a queued or failed prompt and print its text",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::WithdrawnPrompt,
    arguments: ApiArguments::AgentWithdraw,
};
pub const AGENT_INTERRUPT: ApiCommand = ApiCommand {
    method: InterruptAgent::SPEC,
    words: ["agent", "interrupt"],
    help: "Interrupt the active turn in an agent panel",
    access: ApiAccess::Control,
    opt_in: None,
    target: ApiTarget::Terminal,
    format: ApiFormat::Acknowledgement,
    arguments: ApiArguments::AgentInterrupt,
};
