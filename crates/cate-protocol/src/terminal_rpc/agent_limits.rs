//! The subscription limits of the accounts a workspace's agent CLIs are
//! signed in to (legacy `UsageAgentLimits`), as the runtime reads them from
//! the CLIs themselves: the account's name, plan and windows.

use super::valid_setup_text;
use cate_model::AgentProvider;
use serde::{Deserialize, Serialize};

/// The CLIs that report subscription limits, in report order.
pub const LIMIT_PROVIDERS: [AgentProvider; 2] = [AgentProvider::ClaudeCode, AgentProvider::Codex];
pub const MAX_LIMIT_WINDOWS: usize = 8;
const MAX_WINDOW_ID_BYTES: usize = 64;

/// One installed CLI's account: its windows, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentLimits {
    pub provider: AgentProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<super::AccountName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub windows: Vec<LimitWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<ResetCredits>,
    /// Set when there are no windows to draw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<LimitsUnavailable>,
}

/// A rolling quota window (Claude's five-hour session, Codex's weekly
/// allowance); `id` is stable per provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitWindow {
    pub id: String,
    pub kind: LimitWindowKind,
    pub label: String,
    /// 0..=100
    pub used_percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LimitWindowKind {
    Session,
    Weekly,
    Monthly,
    Other,
}

/// Banked resets (Codex): how many, and when the next one expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetCredits {
    pub available: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LimitsUnavailable {
    /// The account can never report windows (an API key, signed out).
    Unsupported,
    /// The CLI did not answer this time.
    ProbeFailed,
}

impl LimitWindow {
    pub fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= MAX_WINDOW_ID_BYTES
            && self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            && valid_setup_text(&self.label)
            && self.used_percent <= 100
    }
}

impl AgentLimits {
    pub fn valid(&self) -> bool {
        self.plan.as_deref().is_none_or(valid_setup_text)
            && self.windows.len() <= MAX_LIMIT_WINDOWS
            && self.windows.iter().all(LimitWindow::valid)
            && (self.unavailable.is_none() || self.windows.is_empty())
    }
}

/// At most one entry per limit provider, in `LIMIT_PROVIDERS` order; a CLI
/// that is not installed has none.
pub fn valid_agent_limits(limits: &[AgentLimits]) -> bool {
    let mut order = LIMIT_PROVIDERS.iter();
    limits
        .iter()
        .all(|entry| entry.valid() && order.any(|provider| *provider == entry.provider))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: &str, used_percent: u8) -> LimitWindow {
        LimitWindow {
            id: id.into(),
            kind: LimitWindowKind::Session,
            label: "Session".into(),
            used_percent,
            resets_at_ms: Some(1_800_000_000_000),
            window_minutes: Some(300),
        }
    }

    #[test]
    fn limit_reports_are_ordered_and_bounded() {
        let claude = AgentLimits {
            provider: AgentProvider::ClaudeCode,
            account: None,
            plan: Some("Claude Max Subscription".into()),
            windows: vec![window("five_hour", 5)],
            reset_credits: None,
            unavailable: None,
        };
        let codex = AgentLimits {
            provider: AgentProvider::Codex,
            account: None,
            plan: None,
            windows: Vec::new(),
            reset_credits: None,
            unavailable: Some(LimitsUnavailable::Unsupported),
        };
        assert!(valid_agent_limits(&[claude.clone(), codex.clone()]));
        assert!(valid_agent_limits(std::slice::from_ref(&codex)));
        assert!(valid_agent_limits(&[]));
        assert!(!valid_agent_limits(&[codex.clone(), claude.clone()]));
        assert!(!valid_agent_limits(&[claude.clone(), claude.clone()]));
        let mut over = claude.clone();
        over.windows[0].used_percent = 101;
        assert!(!valid_agent_limits(&[over]));
        let mut id = claude.clone();
        id.windows[0].id = "five hour".into();
        assert!(!valid_agent_limits(&[id]));
        let mut both = codex.clone();
        both.windows.push(window("primary", 1));
        assert!(!valid_agent_limits(&[both]));
        let mut pi = codex;
        pi.provider = AgentProvider::Pi;
        assert!(!valid_agent_limits(&[pi]));
        let json = serde_json::to_value(&claude).unwrap();
        assert_eq!(json["windows"][0]["usedPercent"], 5);
        assert_eq!(json["windows"][0]["kind"], "session");
        assert!(json.get("email").is_none());
        let unknown = serde_json::json!({
            "provider": "codex", "windows": [], "email": "a@b.c"
        });
        assert!(serde_json::from_value::<AgentLimits>(unknown).is_err());
    }
}
