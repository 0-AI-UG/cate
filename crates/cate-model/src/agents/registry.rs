use serde::{Deserialize, Serialize};
use std::fmt;

const TASK_PREFIX: &str = "Complete this coding task:\n\n";

/// A started agent's first prompt as the person wrote it, without the prefix
/// [`AgentProviderDefinition::launch_args`] added.
pub fn agent_task_text(text: &str) -> &str {
    text.strip_prefix(TASK_PREFIX).unwrap_or(text)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentHookMode {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentProvider {
    ClaudeCode,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Pi,
}

/// The agent a stored record names. One that Cate no longer supports keeps
/// the name it was stored with, so the record stays readable.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RecordedAgent {
    Supported(AgentProvider),
    Former(String),
}

impl RecordedAgent {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Supported(provider) => provider.as_str(),
            Self::Former(name) => name,
        }
    }

    /// A former agent shows its stored name (legacy `agentDisplayName`).
    pub fn display_name(&self) -> &str {
        match self {
            Self::Supported(provider) => provider.definition().display_name,
            Self::Former(name) => name,
        }
    }

    pub fn supported(&self) -> Option<AgentProvider> {
        match self {
            Self::Supported(provider) => Some(*provider),
            Self::Former(_) => None,
        }
    }
}

impl From<AgentProvider> for RecordedAgent {
    fn from(provider: AgentProvider) -> Self {
        Self::Supported(provider)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentProviderDefinition {
    pub display_name: &'static str,
    pub executable: &'static str,
    /// Some CLIs announce a session before its resume data exists.
    pub resumable_at_session_start: bool,
    /// One PTY byte per key, in the order the provider expects.
    pub interrupt_keys: &'static [u8],
    pub project_skills: &'static str,
    pub skill_name_matches_directory: bool,
    prompt_flag: Option<&'static str>,
    resume: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAgentPrompt;

impl fmt::Display for InvalidAgentPrompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("agent prompt must contain text and cannot contain NUL bytes")
    }
}

impl std::error::Error for InvalidAgentPrompt {}

impl AgentProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
        }
    }

    pub const ALL: [Self; 4] = [Self::ClaudeCode, Self::Codex, Self::OpenCode, Self::Pi];

    pub const fn definition(self) -> AgentProviderDefinition {
        let (display_name, executable, resumable_at_session_start, resume): (_, _, _, &[_]) =
            match self {
                Self::ClaudeCode => ("Claude Code", "claude", false, &["--resume"]),
                Self::Codex => ("Codex", "codex", true, &["resume"]),
                Self::OpenCode => ("OpenCode", "opencode", true, &["--session"]),
                Self::Pi => ("Pi", "pi", false, &["--session"]),
            };
        let prompt_flag = match self {
            Self::OpenCode => Some("--prompt"),
            _ => None,
        };
        let interrupt_keys: &[_] = match self {
            Self::Codex => b"\x03",
            Self::OpenCode => b"\x1b\x1b",
            Self::ClaudeCode | Self::Pi => b"\x1b",
        };
        AgentProviderDefinition {
            display_name,
            executable,
            resumable_at_session_start,
            interrupt_keys,
            project_skills: match self {
                Self::ClaudeCode => ".claude/skills",
                Self::Codex => ".codex/skills",
                Self::OpenCode => ".opencode/skills",
                Self::Pi => ".pi/skills",
            },
            skill_name_matches_directory: matches!(self, Self::ClaudeCode),
            prompt_flag,
            resume,
        }
    }

    /// Process-name hint for an already observed native process.
    pub fn matches_process_name(self, name: &str) -> bool {
        name.eq_ignore_ascii_case(self.definition().executable)
            || (self == Self::ClaudeCode && name.eq_ignore_ascii_case("claude-code"))
    }
}

impl AgentProviderDefinition {
    /// Arguments after the registry executable, intended for direct process launch.
    pub fn launch_args(&self, prompt: Option<&str>) -> Result<Vec<String>, InvalidAgentPrompt> {
        let mut args = Vec::new();
        if let Some(prompt) = prompt {
            let prompt = prompt.trim();
            if prompt.is_empty() || prompt.contains('\0') {
                return Err(InvalidAgentPrompt);
            }
            args.extend(self.prompt_flag.map(str::to_owned));
            args.push(format!("{TASK_PREFIX}{prompt}"));
        }
        Ok(args)
    }

    /// Only bare, bounded IDs are accepted as positional resume arguments.
    pub fn resume_args(&self, session: &str) -> Option<Vec<String>> {
        let bytes = session.as_bytes();
        if bytes.len() > 128
            || !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        let mut args: Vec<_> = self.resume.iter().map(|arg| (*arg).to_owned()).collect();
        args.push(session.to_owned());
        Some(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_of_a_former_agent_keeps_its_name() {
        for (stored, shown, supported) in [
            ("\"codex\"", "Codex", Some(AgentProvider::Codex)),
            ("\"grok\"", "grok", None),
        ] {
            let agent: RecordedAgent = serde_json::from_str(stored).unwrap();
            assert_eq!(agent.display_name(), shown);
            assert_eq!(agent.supported(), supported);
            assert_eq!(serde_json::to_string(&agent).unwrap(), stored);
        }
        assert!(serde_json::from_str::<AgentProvider>("\"grok\"").is_err());
    }

    #[test]
    fn native_provider_matching_does_not_infer_agents_from_compound_shell_text() {
        let find = |name| {
            AgentProvider::ALL
                .into_iter()
                .find(|provider| provider.matches_process_name(name))
        };
        assert_eq!(find("claude"), Some(AgentProvider::ClaudeCode));
        assert_eq!(find("codex"), Some(AgentProvider::Codex));
        assert_eq!(find("FOO=1 claude"), None);
        assert_eq!(find("npm test"), None);
    }
}
