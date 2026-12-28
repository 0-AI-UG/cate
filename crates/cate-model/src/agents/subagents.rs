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
    }
}
