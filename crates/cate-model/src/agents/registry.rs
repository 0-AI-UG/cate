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
    Cursor,
    Grok,
    Kiro,
    #[serde(rename = "opencode")]
    OpenCode,
    Pi,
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
    start: &'static [&'static str],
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
            Self::Cursor => "cursor",
            Self::Grok => "grok",
            Self::Kiro => "kiro",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
        }
    }

    pub const ALL: [Self; 7] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Cursor,
        Self::Grok,
        Self::OpenCode,
        Self::Pi,
        Self::Kiro,
    ];

    pub const fn definition(self) -> AgentProviderDefinition {
        let (display_name, executable, resumable_at_session_start, resume): (_, _, _, &[_]) =
            match self {
                Self::ClaudeCode => ("Claude Code", "claude", false, &["--resume"]),
                Self::Codex => ("Codex", "codex", true, &["resume"]),
                Self::Cursor => ("Cursor", "cursor-agent", true, &["--resume"]),
                Self::Grok => ("Grok", "grok", true, &["--resume"]),
                Self::OpenCode => ("OpenCode", "opencode", true, &["--session"]),
                Self::Pi => ("Pi", "pi", false, &["--session"]),
                Self::Kiro => ("Kiro", "kiro-cli", false, &["chat", "--v3", "--resume-id"]),
            };
        let start: &[_] = match self {
            Self::Kiro => &["chat", "--v3"],
            _ => &[],
        };
        let prompt_flag = match self {
            Self::OpenCode => Some("--prompt"),
            _ => None,
        };
        let interrupt_keys: &[_] = match self {
            Self::Codex | Self::Grok | Self::Kiro => b"\x03",
            Self::OpenCode => b"\x1b\x1b",
            Self::ClaudeCode | Self::Cursor | Self::Pi => b"\x1b",
        };
        AgentProviderDefinition {
            display_name,
            executable,
            resumable_at_session_start,
            interrupt_keys,
            project_skills: match self {
                Self::ClaudeCode => ".claude/skills",
                Self::Codex => ".codex/skills",
                Self::Cursor => ".cursor/skills",
                Self::Grok => ".grok/skills",
                Self::OpenCode => ".opencode/skills",
                Self::Pi => ".pi/skills",
                Self::Kiro => ".kiro/skills",
            },
            skill_name_matches_directory: matches!(self, Self::ClaudeCode | Self::Kiro),
            start,
            prompt_flag,
            resume,
        }
    }

    /// Process-name hint for an already observed native process.
    pub fn matches_process_name(self, name: &str) -> bool {
        name.eq_ignore_ascii_case(self.definition().executable)
            || match self {
                Self::ClaudeCode => name.eq_ignore_ascii_case("claude-code"),
                Self::Cursor => name.eq_ignore_ascii_case("cursor"),
                Self::Grok => {
                    let name = name.as_bytes();
                    name.get(..5)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"grok-"))
                        && name.get(5).is_some_and(u8::is_ascii_digit)
                }
                _ => false,
            }
    }
}

impl AgentProviderDefinition {
    /// Arguments after the registry executable, intended for direct process launch.
    pub fn launch_args(&self, prompt: Option<&str>) -> Result<Vec<String>, InvalidAgentPrompt> {
        let mut args = self
            .start
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect::<Vec<_>>();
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
