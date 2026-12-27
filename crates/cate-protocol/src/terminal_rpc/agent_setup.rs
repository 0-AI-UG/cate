//! What a workspace's runtime knows about each agent CLI before starting it
//! (legacy `AgentSetupInfo`): whether it is installed and which version, and
//! whether its own status command reports a signed-in account.

use cate_model::AgentProvider;
use serde::{Deserialize, Serialize};

pub const MAX_SETUP_TEXT_CHARS: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSetup {
    pub provider: AgentProvider,
    pub installation: AgentInstallation,
    pub sign_in: AgentSignIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentInstallation {
    /// Not on the workspace terminal's PATH.
    Missing,
    Installed {
        version: String,
    },
    /// Installed, but older than the release Cate supports.
    Outdated {
        version: String,
        minimum: String,
    },
    /// Found, but its version check failed.
    Failed,
}

/// How Codex answers its permission checks in the workspace checkout
/// (legacy `approvalDetection` from its resolved config): the mode and where
/// it came from, `<file>[ (profile: <name>)]: <field> = <value>`, or why it
/// is unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentApproval {
    pub mode: cate_model::AgentApprovalMode,
    pub detail: String,
}

pub const MAX_APPROVAL_DETAIL_CHARS: usize = 512;

impl AgentApproval {
    pub fn valid(&self) -> bool {
        self.detail.chars().count() <= MAX_APPROVAL_DETAIL_CHARS
            && !self.detail.chars().any(char::is_control)
    }
}

/// The email or name of a signed-in account, shown to the people of the
/// computer. It reaches no log, error or notification: `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountName(String);

impl AccountName {
    pub fn new(text: &str) -> Option<Self> {
        valid_setup_text(text).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for AccountName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountName")
    }
}

/// The account its status command reported: its name, plan and sign-in
/// method, never raw CLI output or tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentSignIn {
    SignedIn {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<AccountName>,
    },
    SignedOut,
    /// The CLI has no readable status, or it is not installed.
    Unknown,
}

/// A setup terminal the runtime starts for an agent CLI (legacy
/// `AgentSetupOperation.action`): its installer, or its own sign-in command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentSetupAction {
    Install,
    SignIn,
}

pub fn valid_setup_text(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= MAX_SETUP_TEXT_CHARS
        && !text.chars().any(char::is_control)
}

impl AgentSetup {
    pub fn valid(&self) -> bool {
        let installation = match &self.installation {
            AgentInstallation::Missing | AgentInstallation::Failed => true,
            AgentInstallation::Installed { version } => valid_setup_text(version),
            AgentInstallation::Outdated { version, minimum } => {
                valid_setup_text(version) && valid_setup_text(minimum)
            }
        };
        let sign_in = match &self.sign_in {
            AgentSignIn::SignedIn {
                plan,
                method,
                account,
            } if account
                .as_ref()
                .is_some_and(|name| !valid_setup_text(name.as_str())) =>
            {
                false
            }
            AgentSignIn::SignedIn { plan, method, .. } => [plan, method]
                .into_iter()
                .flatten()
                .all(|text| valid_setup_text(text)),
            AgentSignIn::SignedOut | AgentSignIn::Unknown => true,
        };
        installation && sign_in
    }
}

/// One entry per provider, in registry order.
pub fn valid_agent_setups(setups: &[AgentSetup]) -> bool {
    setups.len() == AgentProvider::ALL.len()
        && setups
            .iter()
            .zip(AgentProvider::ALL)
            .all(|(setup, provider)| setup.provider == provider && setup.valid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_reports_are_bounded_and_ordered() {
        let mut setups: Vec<_> = AgentProvider::ALL
            .into_iter()
            .map(|provider| AgentSetup {
                provider,
                installation: AgentInstallation::Missing,
                sign_in: AgentSignIn::Unknown,
            })
            .collect();
        assert!(valid_agent_setups(&setups));
        setups[0].installation = AgentInstallation::Installed {
            version: "2.1.3 (Claude Code)".into(),
        };
        setups[0].sign_in = AgentSignIn::SignedIn {
            plan: Some("max".into()),
            method: None,
            account: None,
        };
        assert!(valid_agent_setups(&setups));
        let json = serde_json::to_value(&setups[0]).unwrap();
        assert_eq!(json["installation"]["status"], "installed");
        assert_eq!(json["signIn"]["status"], "signedIn");
        setups[1].installation = AgentInstallation::Installed {
            version: "line\nbreak".into(),
        };
        assert!(!valid_agent_setups(&setups));
        setups.swap(0, 1);
        assert!(!valid_agent_setups(&setups[..]));
        assert!(!valid_agent_setups(&setups[1..]));
    }
}
