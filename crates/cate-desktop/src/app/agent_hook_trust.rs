//! Which silent Codex agents wait for the person to approve Cate's hooks,
//! read for the shown workspace and for the kept ones alike.

use crate::{AgentNotificationSnapshot, LocalReconnectSession};
use cate_model::{AgentHookMode, AgentProvider, AgentStatus};
use cate_protocol::{
    RpcErrorCode,
    agent_rpc::{AgentHookTrust, HookPolicySnapshot},
    external_api::TerminalResource,
};
use std::time::Duration;
use tokio::time::Instant;

/// How often a silent Codex agent's hook trust is read again (legacy 15 s).
const REFRESH: Duration = Duration::from_secs(15);
/// How soon a read the busy runtime refused is tried again.
const RETRY: Duration = Duration::from_secs(1);
/// A read without an answer by then is given up (its connection went).
const ABANDON: Duration = Duration::from_secs(30);

/// A provider's hook mode; one without a saved mode uses Auto.
pub fn agent_hook_mode(hooks: &HookPolicySnapshot, provider: AgentProvider) -> AgentHookMode {
    hooks.overrides.get(&provider).copied().unwrap_or_default()
}

#[derive(Default)]
pub struct AgentHookTrustReads {
    /// Silent Codex agents and when to read their trust next.
    due: Vec<(TerminalResource, Instant)>,
    /// The read in flight, given up at the instant.
    pending: Option<(TerminalResource, Instant)>,
    need_approval: Vec<TerminalResource>,
}

impl AgentHookTrustReads {
    /// Silent Codex agents whose CLI lists Cate's hooks as untrusted or
    /// modified (legacy `hooksNeedApproval`).
    pub fn need_approval(&self) -> &[TerminalResource] {
        &self.need_approval
    }

    /// When to reconcile again. While a read waits, the next one waits for
    /// its answer.
    pub fn deadline(&self) -> Option<Instant> {
        match &self.pending {
            Some((_, until)) => Some(*until),
            None => self.due.iter().map(|(_, due)| *due).min(),
        }
    }

    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Read each silent Codex agent's hook trust, one at a time, again
    /// every 15 seconds while it stays silent.
    pub fn reconcile(
        &mut self,
        client: &mut LocalReconnectSession,
        activity: Option<&AgentNotificationSnapshot>,
        hooks: Option<&HookPolicySnapshot>,
        now: Instant,
    ) {
        let silent = activity.map_or_else(Vec::new, |activity| silent_codex(activity, hooks));
        if let Some((target, result)) = client.take_agent_hook_trust() {
            if self
                .pending
                .as_ref()
                .is_some_and(|(pending, _)| *pending == target)
            {
                self.pending = None;
            }
            let retry = matches!(
                result,
                Err(RpcErrorCode::ResourceExhausted | RpcErrorCode::Conflict)
            );
            if !retry {
                // When the runtime cannot say, show no claim either way.
                self.need_approval.retain(|listed| *listed != target);
                if result == Ok(AgentHookTrust::ApprovalRequired) {
                    self.need_approval.push(target.clone());
                }
            }
            if let Some((_, due)) = self.due.iter_mut().find(|(tracked, _)| *tracked == target) {
                *due = now + if retry { RETRY } else { REFRESH };
            }
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, until)| *until <= now)
        {
            self.pending = None;
        }
        self.due.retain(|(target, _)| silent.contains(target));
        self.need_approval.retain(|target| silent.contains(target));
        for target in silent {
            if !self.due.iter().any(|(tracked, _)| *tracked == target) {
                self.due.push((target, now));
            }
        }
        if self.pending.is_some() {
            return;
        }
        let Some((target, due)) = self.due.iter_mut().find(|(_, due)| *due <= now) else {
            return;
        };
        if client.request_agent_hook_trust(target.clone()) {
            self.pending = Some((target.clone(), now + ABANDON));
            *due = now + REFRESH;
        } else {
            *due = now + RETRY;
        }
    }
}

/// Current Codex agents no hook has spoken for, in a workspace whose
/// Codex hooks are not off: the agents whose hook trust is worth reading.
fn silent_codex(
    activity: &AgentNotificationSnapshot,
    hooks: Option<&HookPolicySnapshot>,
) -> Vec<TerminalResource> {
    if hooks.is_none_or(|hooks| agent_hook_mode(hooks, AgentProvider::Codex) == AgentHookMode::Off)
    {
        return Vec::new();
    }
    activity
        .activity
        .entries
        .iter()
        .filter(|entry| {
            entry.provider == AgentProvider::Codex
                && entry.status == AgentStatus::Unknown
                && activity.sessions.sessions.iter().any(|session| {
                    session.id == entry.session && session.terminal == Some(entry.terminal)
                })
        })
        .map(|entry| TerminalResource {
            session: entry.session.clone(),
            terminal: entry.terminal,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_trust_is_read_only_for_current_silent_codex_agents_with_hooks_on() {
        use cate_model::{EpochId, PanelId};
        use cate_protocol::{
            agent_rpc::{ActivityCursor, ActivityEntry, ActivitySnapshot, HookPolicyCursor},
            terminal_rpc::{SessionCatalog, SessionId, SessionInfo, SessionState},
        };
        let epoch = EpochId::new("fixture-epoch").unwrap();
        let session = |panel: &str| SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new(panel).unwrap(),
            generation: 1,
        };
        let entry = |panel: &str, terminal, provider, status| ActivityEntry {
            session: session(panel),
            terminal,
            provider,
            status,
        };
        let snapshot = AgentNotificationSnapshot {
            activity: ActivitySnapshot {
                cursor: ActivityCursor {
                    epoch: epoch.clone(),
                    revision: 1,
                },
                entries: vec![
                    entry("silent", 1, AgentProvider::Codex, AgentStatus::Unknown),
                    entry("working", 2, AgentProvider::Codex, AgentStatus::Running),
                    entry("claude", 3, AgentProvider::ClaudeCode, AgentStatus::Unknown),
                    // A previous incarnation of a reopened terminal.
                    entry("replaced", 4, AgentProvider::Codex, AgentStatus::Unknown),
                ],
                turn_completions: Vec::new(),
                permissions: Vec::new(),
            },
            sessions: SessionCatalog {
                epoch: epoch.clone(),
                sessions: [
                    ("silent", 1),
                    ("working", 2),
                    ("claude", 3),
                    ("replaced", 5),
                ]
                .into_iter()
                .map(|(panel, terminal)| SessionInfo {
                    id: session(panel),
                    state: SessionState::Running,
                    terminal: Some(terminal),
                    launch_operation: 1,
                    stop_operation: 0,
                    continue_operation: 0,
                    can_continue: false,
                    can_resume_agent: false,
                })
                .collect(),
            },
        };
        // Without the policy, or with Codex hooks off, there is nothing to ask.
        assert!(silent_codex(&snapshot, None).is_empty());
        let mut hooks = HookPolicySnapshot {
            cursor: HookPolicyCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            overrides: [(AgentProvider::Codex, AgentHookMode::Off)].into(),
        };
        assert!(silent_codex(&snapshot, Some(&hooks)).is_empty());
        hooks.overrides.clear();
        assert_eq!(
            silent_codex(&snapshot, Some(&hooks)),
            [TerminalResource {
                session: session("silent"),
                terminal: 1,
            }]
        );
    }
}
