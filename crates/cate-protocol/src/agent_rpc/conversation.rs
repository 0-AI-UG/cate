use crate::external_api::TerminalResource;
use cate_model::{
    AgentAsk, AgentBackgroundWork, AgentProvider, AgentStatus, AgentStep, AgentSubagent, AgentWork,
};
use serde::{Deserialize, Serialize};

pub const MAX_CONVERSATION_MESSAGES: usize = 32;
pub const MAX_CONVERSATION_MESSAGE_BYTES: usize = 16 * 1024;
pub const MAX_CONVERSATION_PAGE_BYTES: usize = 128 * 1024;
pub const MAX_CONVERSATION_MESSAGE_FILES: usize = 20;
pub const MAX_CONVERSATION_TITLE_CHARS: usize = cate_model::MAX_AGENT_TITLE_CHARS;
/// Steps a conversation carries; older ones are dropped first.
pub const MAX_CONVERSATION_STEPS: usize = 256;
/// The details and outputs of a conversation's steps together; older steps
/// lose theirs first.
pub const MAX_CONVERSATION_STEP_BYTES: usize = 384 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationCursor {
    pub generation: u64,
    pub file_id: String,
    pub before: u64,
    pub authentication: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traversal: Option<ConversationTraversal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConversationTraversal {
    Linear,
    ClaudeParent { uuid: String },
    PiParent { id: String },
    OpenCodeMessage { id: String, time_created: i64 },
    OpenCodeSequence { sequence: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationRequest {
    pub terminal: TerminalResource,
    pub older_than: Option<ConversationCursor>,
}

/// The chat of an agent this one started: its latest messages, without older
/// pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentConversationRequest {
    pub terminal: TerminalResource,
    pub id: String,
}

/// A file a conversation shows, to open in a file panel: answered with its
/// path, that of a copy in the checkout's `.cate/tmp` for one outside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenableRequest {
    pub terminal: TerminalResource,
    /// From a message's files or a step's file.
    pub id: String,
    /// The subagent whose chat shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConversationRole {
    User,
    Assistant,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationMessage {
    pub role: ConversationRole,
    pub text: String,
    pub timestamp: Option<String>,
    pub truncated: bool,
    /// The files that go with it and a chat previews, by the ids
    /// `files.readAgentFile` takes: an absolute path on the runtime's machine,
    /// or the session store's own id for an image pasted into the CLI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationPage {
    pub terminal: TerminalResource,
    pub provider: AgentProvider,
    pub provider_session: String,
    pub state: AgentStatus,
    pub generation: u64,
    pub messages: Vec<ConversationMessage>,
    pub older: Option<ConversationCursor>,
    /// Of `agent.subagentConversation` only: its steps, and the call it runs.
    /// The panel's own come with its snapshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<AgentStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<AgentWork>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationPoll {
    pub terminal: TerminalResource,
    pub after: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSnapshot {
    pub terminal: TerminalResource,
    pub provider: AgentProvider,
    pub generation: u64,
    pub state: AgentStatus,
    /// What it does beyond its state; absent while it thinks or idles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<AgentWork>,
    /// What it asks and a client can answer (`agent.answer`); absent when it
    /// asks nothing or only its terminal can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<AgentAsk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_title: Option<String>,
    pub page: Option<ConversationPage>,
    /// Tool calls the agent's hooks reported, oldest first (compatibility 208).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<AgentStep>,
    /// When the runtime began keeping steps for this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_since: Option<String>,
    /// The agents it started, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<AgentSubagent>,
    /// What works beside its turn now, commands and agents, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background: Vec<AgentBackgroundWork>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationDelta {
    pub terminal: TerminalResource,
    pub generation: u64,
    pub state: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<AgentWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<AgentAsk>,
    pub drop_front: u16,
    pub retain: u16,
    pub append: Vec<ConversationMessage>,
    pub older: Option<ConversationCursor>,
    /// The whole step list when it changed (compatibility 208).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<AgentStep>>,
    /// The whole list of subagents when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<Vec<AgentSubagent>>,
    /// The whole list of background work when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Vec<AgentBackgroundWork>>,
}

// Sent and dropped at once; boxing would only add to every client.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConversationUpdate {
    Snapshot {
        revision: u64,
        snapshot: ConversationSnapshot,
    },
    Patch {
        after: u64,
        revision: u64,
        delta: ConversationDelta,
    },
    Unchanged {
        revision: u64,
    },
}
