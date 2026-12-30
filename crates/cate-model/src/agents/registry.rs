use serde::{Deserialize, Serialize};

/// Whether an agent CLI works with Cate.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentHookMode {
    #[default]
    On,
    Off,
}

/// The agents turned off in a computer's `agentHookInjection` setting; every
/// other one is on, and the entry of an agent Cate no longer supports says
/// nothing.
pub fn agents_off(setting: &serde_json::Value) -> Vec<AgentProvider> {
    AgentProvider::ALL
        .into_iter()
        .filter(|provider| setting[provider.as_str()] == "off")
        .collect()
}

/// `setting` with `provider` turned `mode`. On is what an absent entry means.
pub fn with_agent_hook_mode(
    setting: &serde_json::Value,
    provider: AgentProvider,
    mode: AgentHookMode,
) -> serde_json::Value {
    let mut entries = setting.as_object().cloned().unwrap_or_default();
    match mode {
        AgentHookMode::On => {
            entries.remove(provider.as_str());
        }
        AgentHookMode::Off => {
            entries.insert(provider.as_str().to_owned(), "off".into());
        }
    }
    entries.into()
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

/// What Cate's code inside a CLI does with an interrupt it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakesInterrupt {
    AtOnce,
    /// Only when the person's key did nothing: its own abort leaves a running
    /// command behind.
    AfterKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentProviderDefinition {
    pub display_name: &'static str,
    pub executable: &'static str,
    /// Some CLIs announce a session before its resume data exists.
    pub resumable_at_session_start: bool,
    /// Cate's code in it reports it at its prompt as it opens. One that says
    /// nothing until its first prompt counts as at its prompt once it has
    /// booted.
    pub reports_at_launch: bool,
    /// One PTY byte per key, in the order the provider expects.
    pub interrupt_keys: &'static [u8],
    pub project_skills: &'static str,
    pub skill_name_matches_directory: bool,
    /// The agents it starts run inside its tool calls: none outlives a turn.
    pub agents_end_with_turn: bool,
    /// Several calls of one reply ask at once, each reported right away and
    /// shown in order. The others ask one after another.
    pub asks_at_once: bool,
    /// Cate's code in it submits a prompt to its session. Everywhere else, and
    /// for the first prompt, which opens the session, it is typed.
    pub takes_prompts: bool,
    pub takes_interrupts: TakesInterrupt,
    /// The key that closes the menu of an offer its terminal leaves open when
    /// a client goes on from there; nothing where it was closed already.
    pub leftover_menu: Option<&'static [u8]>,
    resume: &'static [&'static str],
}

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
                Self::Codex => ("Codex", "codex", false, &["resume"]),
                Self::OpenCode => ("OpenCode", "opencode", true, &["--session"]),
                Self::Pi => ("Pi", "pi", false, &["--session"]),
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
            reports_at_launch: !matches!(self, Self::OpenCode),
            interrupt_keys,
            project_skills: match self {
                Self::ClaudeCode => ".claude/skills",
                Self::Codex => ".codex/skills",
                Self::OpenCode => ".opencode/skills",
                Self::Pi => ".pi/skills",
            },
            skill_name_matches_directory: matches!(self, Self::ClaudeCode),
            agents_end_with_turn: matches!(self, Self::Pi),
            asks_at_once: !matches!(self, Self::Pi),
            takes_prompts: !matches!(self, Self::ClaudeCode),
            takes_interrupts: match self {
                Self::ClaudeCode => TakesInterrupt::AfterKey,
                _ => TakesInterrupt::AtOnce,
            },
            leftover_menu: match self {
                Self::Codex => Some(b"\x1b"),
                _ => None,
            },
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
