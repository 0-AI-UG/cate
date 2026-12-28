use super::valid_file_id;
use serde::{Deserialize, Serialize};

/// The most agents an agent's conversation lists, the latest ones.
pub const MAX_SUBAGENTS: usize = 64;
pub const MAX_SUBAGENT_TITLE_CHARS: usize = 160;

/// An agent an agent started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSubagent {
    /// The CLI's id for it, which `agent.subagentConversation` takes.
    pub id: String,
    /// What it was asked to do, in a few words.
    pub title: String,
    /// Which kind of agent, as the CLI calls it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// RFC 3339, empty when its record does not say.
    pub started_at: String,
    /// Its record ends in a final answer, or in a stop.
    pub finished: bool,
    /// The tool it runs now: its name and what it works on, on one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doing: Option<String>,
}

pub const MAX_SUBAGENT_DOING_CHARS: usize = 240;

/// The most background work a conversation lists.
pub const MAX_BACKGROUND_WORK: usize = 64;

/// Work that runs beside the agent's turn, and on after it: a command it left
/// in the background, or an agent it started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentBackgroundWork {
    pub id: String,
    pub kind: AgentBackgroundKind,
    /// The command or the agent's task, in a few words.
    pub title: String,
    /// RFC 3339, empty when nothing says.
    pub started_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentBackgroundKind {
    Command,
    Agent,
}

impl AgentBackgroundWork {
    pub fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= super::MAX_STEP_ID_BYTES
            && self.title.chars().count() <= MAX_SUBAGENT_TITLE_CHARS
            && !self.title.chars().any(char::is_control)
            && self.started_at.len() <= 64
    }
}

impl AgentSubagent {
    pub fn valid(&self) -> bool {
        let line = |text: &str| {
            text.chars().count() <= MAX_SUBAGENT_TITLE_CHARS && !text.chars().any(char::is_control)
        };
        valid_file_id(&self.id)
            && line(&self.title)
            && self.kind.as_deref().is_none_or(line)
            && self.started_at.len() <= 64
            && self.doing.as_deref().is_none_or(|doing| {
                doing.chars().count() <= MAX_SUBAGENT_DOING_CHARS
                    && !doing.chars().any(char::is_control)
            })
    }
}
