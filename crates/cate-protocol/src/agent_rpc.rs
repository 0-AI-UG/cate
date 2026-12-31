use crate::{external_api::TerminalResource, terminal_rpc::SessionId};
use cate_model::{AgentProvider, AgentStatus, EpochId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
mod conversation;
mod edits;
mod usage;
pub use conversation::*;
pub use edits::*;
pub use usage::*;

crate::rpc::methods! {
    include [];
    Activity, ACTIVITY, "agent.activity", () => ActivitySnapshot, Workspace, 5000;
    PollActivity, POLL_ACTIVITY, "agent.pollActivity", ActivityCursor => ActivitySnapshot, Workspace, 30000;
    Prompts, PROMPTS, "agent.prompts", SessionId => PromptQueue, Workspace, 5000;
    ChangePrompt, CHANGE_PROMPT, "agent.changePrompt", PromptChange => PromptQueue, Workspace, 5000;
    PollPrompts, POLL_PROMPTS, "agent.pollPrompts", PromptCursor => PromptQueue, Workspace, 30000;
    TerminalPrompts, TERMINAL_PROMPTS, "agent.terminalPrompts", TerminalResource => TerminalPromptQueue, Workspace, 5000;
    PollTerminalPrompts, POLL_TERMINAL_PROMPTS, "agent.pollTerminalPrompts", TerminalPromptCursor => TerminalPromptQueue, Workspace, 30000;
    ChangeTerminalPrompt, CHANGE_TERMINAL_PROMPT, "agent.changeTerminalPrompt", TerminalPromptChange => TerminalPromptQueue, Workspace, 5000;
    Interrupt, INTERRUPT, "agent.interrupt", crate::external_api::TerminalResource => (), Workspace, 5000;
    Answer, ANSWER, "agent.answer", AnswerRequest => (), Workspace, 60000;
    Conversation, CONVERSATION, "agent.conversation", ConversationRequest => ConversationPage, Workspace, 5000;
    SubagentConversation, SUBAGENT_CONVERSATION, "agent.subagentConversation", SubagentConversationRequest => ConversationPage, Workspace, 5000;
    Openable, OPENABLE, "agent.openable", OpenableRequest => String, Workspace, 30000;
    PollConversation, POLL_CONVERSATION, "agent.pollConversation", ConversationPoll => ConversationUpdate, Workspace, 30000;
    LiveUsage, LIVE_USAGE, "agent.liveUsage", TerminalResource => LiveUsageSnapshot, Workspace, 5000;
    HistoricalUsage, HISTORICAL_USAGE, "agent.historicalUsage", HistoricalUsageRequest => HistoricalUsageReply, Workspace, 10000;
    EditHistory, EDIT_HISTORY, "agent.editHistory", EditHistoryRequest => EditHistoryPage, Workspace, 5000;
    PollEditHistory, POLL_EDIT_HISTORY, "agent.pollEditHistory", EditHistoryPoll => EditHistoryPage, Workspace, 30000;
    ReadEditChanges, READ_EDIT_CHANGES, "agent.editChanges", EditChangesRequest => EditChanges, Workspace, 5000;
    ReadEditDiff, READ_EDIT_DIFF, "agent.editDiff", EditDiffRequest => EditDiff, Workspace, 5000;
    ReviewPrompt, REVIEW_PROMPT, "agent.reviewPrompt", ReviewPromptRequest => String, Workspace, 5000;
    PreviewContext, PREVIEW_CONTEXT, "agent.previewContext", ContextPreviewRequest => ContextPreview, Workspace, 5000;
    Types, TYPES, "agent.types", () => Vec<crate::external_api::AgentType>, Workspace, 90000;
    Start, START, "agent.start", StartRequest => cate_model::PanelId, Workspace, 90000;
    Attach, ATTACH, "agent.attach", AttachRequest => crate::BulkHandle, Workspace, 5000;
    CommitAttach, COMMIT_ATTACH, "agent.commitAttach", crate::BulkHandle => String, Workspace, 10000;
}

/// Answers what an agent asks (`ConversationSnapshot::ask`) as the person
/// would in its terminal. Refused in words when it asks something else by now,
/// or did not take the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnswerRequest {
    pub terminal: TerminalResource,
    /// The id of what is answered.
    pub ask: String,
    pub answer: cate_model::AgentAnswer,
}

impl AnswerRequest {
    pub fn valid(&self) -> bool {
        self.terminal.valid()
            && !self.ask.is_empty()
            && self.ask.len() <= 1024
            && self.answer.valid()
    }
}

/// The most bytes of one file sent to go with a prompt.
pub const MAX_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;

/// Starts an agent CLI on a prompt in a new terminal panel a client places.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartRequest {
    pub provider: AgentProvider,
    pub prompt: String,
    /// Files that go with it; the prompt may then be empty.
    #[serde(default)]
    pub files: Vec<String>,
    /// Run it in a new worktree of this name from HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_worktree: Option<String>,
    /// The colors its screen starts with.
    pub palette: crate::terminal_rpc::LaunchPalette,
    /// Creates its terminal panel, with whatever makes room for it.
    pub placement: cate_model::Batch,
}

impl StartRequest {
    pub fn valid(&self) -> bool {
        let prompt = if self.files.is_empty() {
            &self.prompt
        } else {
            prompt_text_with_files(&self.prompt)
        };
        valid_prompt_text(prompt)
            && self.prompt.len() <= crate::external_api::MAX_AGENT_START_PROMPT_BYTES
            && (self.files.is_empty() || valid_prompt_files(&self.files))
            && self.new_worktree.as_ref().is_none_or(|name| {
                !name.trim().is_empty()
                    && name.len() <= crate::repository_rpc::MAX_WORKTREE_NAME_BYTES
            })
    }
}

/// A file a client sends for a prompt. It is stored in the workspace's data.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachRequest {
    /// Sending it again with the same number stores it once.
    pub operation: u64,
    /// Only its last part is kept.
    pub name: String,
    /// The agent's checkout, or a folder in it; none for the workspace
    /// folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<String>,
    pub length: u64,
    pub sha256: [u8; 32],
}

impl AttachRequest {
    pub fn valid(&self) -> bool {
        self.operation != 0
            && self.name.len() <= 1024
            && self.near.as_ref().is_none_or(|near| near.len() <= 4096)
            && self.length <= MAX_ATTACHMENT_BYTES
    }
}

/// The panel whose relation context to preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextPreviewRequest {
    pub panel: cate_model::PanelId,
    /// Also write it to a new draft in the panel's checkout, to open it.
    #[serde(default)]
    pub draft: bool,
}

/// The relation context the panel's graph makes, exactly as it is sent,
/// whether or not its next prompt takes it (legacy `previewContext`).
/// None: the panel has no graph, or relations are off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextPreview {
    pub text: Option<String>,
    /// The draft with it, when one was asked for.
    #[serde(default)]
    pub file: Option<cate_model::FilePath>,
}

pub const MAX_QUEUED_PROMPTS: usize = 16;
pub const MAX_PROMPT_BYTES: usize = 127 * 1024;
/// The text of all queued prompts of one agent together.
pub const MAX_QUEUED_PROMPT_BYTES: usize = 256 * 1024;
/// Legacy `MAX_PROMPT_ATTACHMENTS`.
pub const MAX_PROMPT_FILES: usize = 20;
pub const MAX_LIVE_USAGE_MODELS: usize = 64;

pub fn supports_live_usage(provider: AgentProvider) -> bool {
    matches!(
        provider,
        AgentProvider::Codex | AgentProvider::ClaudeCode | AgentProvider::OpenCode
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveUsageSnapshot {
    pub generation: u64,
    pub models: Vec<LiveUsageModel>,
}

impl LiveUsageSnapshot {
    pub fn valid(&self) -> bool {
        self.generation != 0
            && self.models.len() <= MAX_LIVE_USAGE_MODELS
            && self
                .models
                .windows(2)
                .all(|pair| pair[0].model < pair[1].model)
            && self.models.iter().all(LiveUsageModel::valid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveUsageModel {
    pub model: String,
    pub uncached_input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub reasoning: u64,
}

impl LiveUsageModel {
    pub fn valid(&self) -> bool {
        !self.model.trim().is_empty()
            && self.model.len() <= 256
            && !self.model.chars().any(char::is_control)
            && self.reasoning <= self.output
    }
}

pub fn valid_prompt_text(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= MAX_PROMPT_BYTES
        && text
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
}

/// Queued for a prompt that is only files (legacy `ATTACHMENTS_ONLY_PROMPT`).
pub const FILES_ONLY_PROMPT: &str = "See the attached files.";

/// The text queued for a prompt that goes with files.
pub fn prompt_text_with_files(text: &str) -> &str {
    if text.trim().is_empty() {
        FILES_ONLY_PROMPT
    } else {
        text
    }
}

/// Paths in the checkout, or absolute ones on the runtime's machine.
pub fn valid_prompt_files(files: &[String]) -> bool {
    !files.is_empty()
        && files.len() <= MAX_PROMPT_FILES
        && files.iter().enumerate().all(|(index, path)| {
            path.len() <= 1024
                && !path.contains('\\')
                && !path.chars().any(char::is_control)
                && path
                    .strip_prefix('/')
                    .unwrap_or(path)
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | ".."))
                && !files[..index].contains(path)
        })
}

pub fn valid_prompt_attachment_checkout(path: &str) -> bool {
    path.len() <= 4096
        && !path.chars().any(char::is_control)
        && path.strip_prefix('/').is_some_and(|relative| {
            relative.is_empty()
                || relative
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | ".."))
        })
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptCursor {
    pub session: SessionId,
    pub revision: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptQueue {
    pub session: SessionId,
    pub revision: u64,
    pub prompts: Vec<QueuedPrompt>,
    pub text_files: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_checkout: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalPromptCursor {
    pub terminal: TerminalResource,
    pub revision: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalPromptQueue {
    pub terminal: TerminalResource,
    pub revision: u64,
    pub prompts: Vec<QueuedPrompt>,
    pub text_files: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_checkout: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalPromptChange {
    pub terminal: TerminalResource,
    pub expected_revision: u64,
    pub action: PromptAction,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueuedPrompt {
    pub id: u64,
    pub text: String,
    pub state: PromptState,
    pub files: u8,
    /// Where those files are, to take the prompt back with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// It does not wait for the turn: the turn is interrupted for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub now: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PromptState {
    Queued,
    Sending,
    AwaitingConsumption,
    Failed,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptChange {
    pub session: SessionId,
    pub expected_revision: u64,
    pub action: PromptAction,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PromptAction {
    /// `now`: a running turn is interrupted for it, and it goes before what
    /// is queued.
    Enqueue {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        now: bool,
    },
    EnqueueWithFiles {
        text: String,
        files: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        now: bool,
    },
    Edit {
        id: u64,
        text: String,
    },
    Withdraw {
        id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityCursor {
    pub epoch: EpochId,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivitySnapshot {
    pub cursor: ActivityCursor,
    pub entries: Vec<ActivityEntry>,
    pub turn_completions: Vec<AgentTurnCompletion>,
    /// What each agent awaiting approval asks to do, when its CLI said, and
    /// the question one asked while it works on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<AgentPermission>,
    /// The agents that take no prompt until a person acts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks_issues: Vec<AgentHooksNotice>,
}

impl ActivityEntry {
    /// The status a person is shown: at its prompt while something it started
    /// runs on, it still works.
    pub fn shown_status(&self) -> AgentStatus {
        match self.status {
            AgentStatus::Idle if self.background => AgentStatus::Running,
            status => status,
        }
    }
}

impl ActivitySnapshot {
    /// Why the agent of `entry` takes no prompt until a person acts.
    pub fn hooks_issue(&self, entry: &ActivityEntry) -> Option<AgentHooksIssue> {
        self.hooks_issues
            .iter()
            .find(|notice| {
                notice.terminal.session == entry.session
                    && notice.terminal.terminal == entry.terminal
            })
            .map(|notice| notice.issue)
    }

    pub fn valid(&self) -> bool {
        let mut terminals = BTreeSet::new();
        let mut completed = BTreeSet::new();
        let mut asked = BTreeSet::new();
        let mut silent = BTreeSet::new();
        self.entries.len() <= crate::terminal_rpc::MAX_SESSIONS
            && self.turn_completions.len() <= self.entries.len()
            && self.entries.iter().all(|entry| {
                entry.session.epoch == self.cursor.epoch
                    && entry.session.valid()
                    && entry.terminal != 0
                    && terminals.insert(entry.terminal)
                    && (!entry.background || entry.status == AgentStatus::Idle)
            })
            && self.turn_completions.iter().all(|completion| {
                completion.sequence != 0
                    && completed.insert(completion.terminal.terminal)
                    && self.entries.iter().any(|entry| {
                        entry.terminal == completion.terminal.terminal
                            && entry.session == completion.terminal.session
                            && entry.status == AgentStatus::Idle
                    })
            })
            && self.hooks_issues.iter().all(|notice| {
                silent.insert(notice.terminal.terminal)
                    && self.entries.iter().any(|entry| {
                        entry.terminal == notice.terminal.terminal
                            && entry.session == notice.terminal.session
                            && entry.status == AgentStatus::Unknown
                    })
            })
            && self.permissions.iter().all(|permission| {
                permission.valid()
                    && asked.insert(permission.terminal.terminal)
                    && self.entries.iter().any(|entry| {
                        entry.terminal == permission.terminal.terminal
                            && entry.session == permission.terminal.session
                            && match permission.standing {
                                false => entry.status == AgentStatus::AwaitingApproval,
                                true => entry.status != AgentStatus::Exited,
                            }
                    })
            })
    }
}

/// Why no hook of a live agent reaches Cate (legacy `agentHooksIssue`). Without
/// them no prompt could be confirmed, so none is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentHooksIssue {
    /// It runs without Cate's code.
    Off,
    /// It opened and has said nothing: it may be showing a question of its
    /// own, or need an update.
    Unconfirmed,
}

impl AgentHooksIssue {
    /// The code `cate agent` shows for it.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Off => "agent-integration-off",
            Self::Unconfirmed => "agent-integration-unconfirmed",
        }
    }

    /// A few words, as every client labels it (Electron `AGENT_HOOKS_LABELS`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Cate integration off",
            Self::Unconfirmed => "Cate integration not confirmed",
        }
    }

    /// What it means for the agent named `agent`, in a sentence.
    pub fn describe(self, agent: &str) -> String {
        match self {
            Self::Off => format!(
                "{agent} runs without Cate integration, so its status and connected panels do not reach Cate."
            ),
            Self::Unconfirmed => format!(
                "{agent} has not confirmed Cate integration yet. It may be asking something in its terminal, or need an update."
            ),
        }
    }

    /// What to do about it, for who prompts the agent.
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Off => {
                "turn on its Cate integration (Settings), or type into it with cate terminal type"
            }
            Self::Unconfirmed => {
                "it may be showing a question, or need an update; check its screen with cate terminal read"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHooksNotice {
    pub terminal: TerminalResource,
    pub issue: AgentHooksIssue,
}

/// What an agent awaiting approval asks to do, in its CLI's words (legacy
/// `permissionBody`): one line of at most `PERMISSION_DETAIL_CHARS`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPermission {
    pub terminal: TerminalResource,
    pub detail: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub question: bool,
    /// On a question a typed reply answers: its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
    /// A question it asked without waiting for the answer, or what it offers
    /// to go on with at its prompt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub standing: bool,
}

impl AgentPermission {
    pub fn valid(&self) -> bool {
        !self.detail.trim().is_empty()
            && self.detail.chars().count() <= cate_model::PERMISSION_DETAIL_CHARS
            && !self.detail.chars().any(char::is_control)
            && (self.question || self.ask_id.is_none())
            && self
                .ask_id
                .as_ref()
                .is_none_or(|id| !id.is_empty() && id.len() <= cate_model::MAX_ASK_ID_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTurnCompletion {
    pub terminal: TerminalResource,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityEntry {
    pub session: SessionId,
    pub terminal: u64,
    pub provider: AgentProvider,
    pub status: AgentStatus,
    /// It is at its prompt, and a command or an agent it started runs on. It
    /// takes prompts meanwhile, but is not done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// What is connected to its panel goes with its next prompt.
    #[serde(default)]
    pub context_pending: bool,
    /// When context last went with a prompt, in milliseconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_sent_at: Option<u64>,
}
