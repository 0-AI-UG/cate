//! When an agent's tool calls start and end, read the same way for every CLI.

use super::{
    AgentProvider,
    steps::{MAX_STEP_TOOL_CHARS, one_line},
};
use serde_json::Value;

/// A tool call that a hook announces or reports as over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentToolCall<'a> {
    /// The session whose hook it is. A sub-agent of OpenCode has its own.
    pub session_id: &'a str,
    /// The tool's name as the CLI calls it.
    pub tool: String,
    /// The CLI's own name for this call, the same at its start and its end.
    pub call_id: Option<&'a str>,
    pub started: bool,
    /// When it started (milliseconds of the epoch), from a CLI that does not
    /// wait for Cate.
    pub started_ms: Option<i64>,
}

impl AgentProvider {
    /// Whether the CLI's hooks tell that a tool call starts. Of the others
    /// only the turn is known to hold it.
    pub fn announces_tool_calls(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex)
    }
}

/// The tool call `payload` tells about, also one of a sub-agent.
pub fn agent_tool_call(provider: AgentProvider, payload: &Value) -> Option<AgentToolCall<'_>> {
    let (session, tool, call, started) = match provider {
        AgentProvider::ClaudeCode | AgentProvider::Codex => {
            let started = match payload["hook_event_name"].as_str()? {
                "PreToolUse" => true,
                "PostToolUse" => false,
                "PostToolUseFailure" if provider == AgentProvider::ClaudeCode => false,
                _ => return None,
            };
            (
                &payload["session_id"],
                &payload["tool_name"],
                &payload["tool_use_id"],
                started,
            )
        }
        AgentProvider::OpenCode => {
            let part = &payload["part"];
            let ended = payload["type"] == "message.part.updated"
                && part["type"] == "tool"
                && matches!(
                    part["state"]["status"].as_str(),
                    Some("completed" | "error")
                );
            ended.then_some((&payload["sessionID"], &part["tool"], &part["callID"], false))?
        }
        AgentProvider::Pi => (payload["type"] == "tool_execution_end").then_some((
            &payload["sessionId"],
            &payload["toolName"],
            &payload["toolCallId"],
            false,
        ))?,
    };
    Some(AgentToolCall {
        session_id: session.as_str().filter(|id| !id.is_empty())?,
        tool: one_line(tool.as_str()?, MAX_STEP_TOOL_CHARS)?,
        call_id: call.as_str().filter(|id| !id.is_empty()),
        started,
        started_ms: payload["started_at_ms"].as_i64().filter(|_| started),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(session: &'static str, tool: &str, started: bool) -> AgentToolCall<'static> {
        AgentToolCall {
            session_id: session,
            tool: tool.into(),
            call_id: Some("call"),
            started,
            started_ms: None,
        }
    }

    #[test]
    fn claude_and_codex_tell_when_a_call_starts_and_ends() {
        for provider in [AgentProvider::ClaudeCode, AgentProvider::Codex] {
            let hook = |event: &str| {
                json!({"hook_event_name": event, "session_id": "session", "tool_use_id": "call",
                    "tool_name": "Bash", "tool_input": {"command": "make"}})
            };
            assert_eq!(
                agent_tool_call(provider, &hook("PreToolUse")),
                Some(call("session", "Bash", true))
            );
            assert_eq!(
                agent_tool_call(provider, &hook("PostToolUse")),
                Some(call("session", "Bash", false))
            );
            assert_eq!(agent_tool_call(provider, &hook("TurnEnd")), None);
            // A sub-agent's call belongs to the session it works for.
            let mut child = hook("PreToolUse");
            child["agent_id"] = "child".into();
            assert_eq!(
                agent_tool_call(provider, &child),
                Some(call("session", "Bash", true))
            );
            assert!(provider.announces_tool_calls());
        }
        let failed = json!({"hook_event_name": "PostToolUseFailure", "session_id": "session",
            "tool_use_id": "call", "tool_name": "Bash"});
        assert_eq!(
            agent_tool_call(AgentProvider::ClaudeCode, &failed),
            Some(call("session", "Bash", false))
        );
    }

    #[test]
    fn opencode_and_pi_tell_only_when_a_call_ended() {
        let part = |status: &str| {
            json!({"type": "message.part.updated", "sessionID": "ses_1", "part": {"type": "tool",
                "tool": "bash", "callID": "call", "state": {"status": status}}})
        };
        for (status, expected) in [
            ("completed", Some(call("ses_1", "bash", false))),
            ("error", Some(call("ses_1", "bash", false))),
            ("running", None),
        ] {
            assert_eq!(
                agent_tool_call(AgentProvider::OpenCode, &part(status)),
                expected
            );
        }
        let pi = json!({"type": "tool_execution_end", "sessionId": "pi", "toolName": "edit",
            "toolCallId": "call"});
        assert_eq!(
            agent_tool_call(AgentProvider::Pi, &pi),
            Some(call("pi", "edit", false))
        );
        assert!(!AgentProvider::Pi.announces_tool_calls());
        assert!(!AgentProvider::OpenCode.announces_tool_calls());
    }

    #[test]
    fn a_call_without_a_session_or_name_is_none() {
        for payload in [
            json!({"hook_event_name": "PreToolUse", "session_id": "", "tool_name": "Bash"}),
            json!({"hook_event_name": "PreToolUse", "session_id": "session", "tool_name": " "}),
        ] {
            assert_eq!(agent_tool_call(AgentProvider::Codex, &payload), None);
        }
    }
}
