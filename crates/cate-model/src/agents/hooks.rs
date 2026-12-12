use super::AgentProvider;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentHookKind {
    SessionStart,
    SessionEnd,
    TurnStart,
    TurnEnd,
    TurnResume,
    PermissionCheck,
    PermissionWait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentHookEvent<'a> {
    pub provider: AgentProvider,
    pub kind: AgentHookKind,
    pub session_id: Option<&'a str>,
    pub turn_id: Option<&'a str>,
    pub conversation_reset: bool,
    pub reopens_cleared_session: bool,
    pub interrupted: bool,
    /// What a permission check or wait asks to do, in the CLI's own words
    /// (legacy `permission`): trimmed, never empty.
    pub permission: Option<&'a str>,
}

/// Interpret lifecycle evidence after the runtime has authenticated the provider and PTY.
/// The payload itself supplies no terminal or process authority.
pub fn normalize_agent_hook(
    provider: AgentProvider,
    payload: &Value,
) -> Option<AgentHookEvent<'_>> {
    use AgentHookKind::*;
    use AgentProvider::*;

    let snake = || payload["hook_event_name"].as_str();
    let projected_opencode = provider == OpenCode && payload["type"] == "session.v2.activity";
    let kind = match provider {
        ClaudeCode | Codex
            if payload["agent_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty()) =>
        {
            return None;
        }
        ClaudeCode | Codex => match snake()? {
            "SessionStart" => SessionStart,
            "UserPromptSubmit" => TurnStart,
            "PreToolUse" | "PostToolUse" => TurnResume,
            "Stop" => TurnEnd,
            "PermissionRequest" => PermissionCheck,
            "PostToolUseFailure" | "PermissionDenied" if provider == ClaudeCode => TurnResume,
            "SessionEnd" if provider == ClaudeCode => SessionEnd,
            "StopFailure" if provider == ClaudeCode => TurnEnd,
            "Interrupt" if provider == Codex => TurnEnd,
            "Notification"
                if provider == ClaudeCode
                    && payload["notification_type"] == "permission_prompt" =>
            {
                PermissionWait
            }
            _ => return None,
        },
        OpenCode => match payload["type"].as_str()? {
            "session.created" => SessionStart,
            "session.status" if payload["status"]["type"] == "busy" => TurnStart,
            "session.status" if payload["status"]["type"] == "idle" => TurnEnd,
            "session.v2.activity" => {
                let session = payload["sessionID"].as_str()?.strip_prefix("ses_")?;
                if session.is_empty() || !session.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                    return None;
                }
                match payload["status"].as_str()? {
                    "running" => TurnStart,
                    "idle" => TurnEnd,
                    _ => return None,
                }
            }
            "permission.asked" => PermissionWait,
            "permission.replied" => TurnResume,
            _ => return None,
        },
        Pi => match payload["type"].as_str()? {
            "session_tree" | "session_start" | "session_info_changed" => SessionStart,
            "session_shutdown" if payload["reason"] != "reload" => SessionEnd,
            "before_agent_start" | "session_before_compact" => TurnStart,
            "agent_settled" => TurnEnd,
            "session_compact" | "session_compact_failed" if payload["reason"] == "manual" => {
                TurnEnd
            }
            "ui_prompt_end" if payload["idle"] == true => TurnEnd,
            "session_compact"
            | "session_compact_failed"
            | "ui_prompt_end"
            | "tool_execution_end" => TurnResume,
            "ui_prompt_start" => PermissionWait,
            _ => return None,
        },
    };
    let session_id = match provider {
        ClaudeCode | Codex => payload["session_id"].as_str(),
        Pi => payload["sessionId"].as_str(),
        OpenCode => payload["sessionID"].as_str(),
    };
    let turn_id = if projected_opencode || provider == ClaudeCode && kind == SessionEnd {
        None
    } else {
        ["turn_id", "turnId", "promptId"]
            .into_iter()
            .find_map(|field| payload[field].as_str())
    };
    let conversation_reset =
        (provider == ClaudeCode && kind == SessionEnd && payload["reason"] == "clear")
            || (provider == Pi && payload["type"] == "session_tree");
    let interrupted = kind == TurnEnd
        && match provider {
            Codex => snake() == Some("Interrupt"),
            // Coordinator inactivity does not prove the turn succeeded.
            OpenCode => projected_opencode,
            Pi => payload["type"] != "agent_settled" || payload["aborted"] == true,
            _ => false,
        };
    let permission = match (provider, kind) {
        (ClaudeCode, PermissionCheck | PermissionWait) => payload["message"].as_str(),
        (Codex, PermissionCheck) => payload["tool_input"]["command"]
            .as_str()
            .or_else(|| payload["tool_name"].as_str()),
        (OpenCode, PermissionWait) => payload["metadata"]["command"].as_str(),
        (Pi, PermissionWait) => Some(
            payload["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or("Pi is waiting for your response."),
        ),
        _ => None,
    }
    .map(str::trim)
    .filter(|text| !text.is_empty());
    Some(AgentHookEvent {
        provider,
        kind,
        session_id,
        turn_id,
        conversation_reset,
        reopens_cleared_session: provider == ClaudeCode
            && kind == SessionStart
            && payload["source"] == "clear",
        interrupted,
        permission,
    })
}
