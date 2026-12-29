use super::{AgentAskSource, AgentProvider, tool_uses::claude_task};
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
    /// Says what the agent does, without starting or ending a turn.
    Activity,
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
    /// The call a permission check asks about: the tool's name and input.
    pub request: Option<(&'a str, &'a Value)>,
    /// The same for a client that lets the person answer there; none when only
    /// the terminal can.
    pub ask: Option<AgentAskSource<'a>>,
    /// The CLI's id of what is asked, and with a turn that goes on of what was
    /// answered; without one, an answer is to all it asks.
    pub ask_id: Option<&'a str>,
    /// A hook reports the answer, so the Enter typed for it says nothing yet
    /// (it may only pick the first of several).
    pub answer_reported: bool,
    /// The tool call that asks, when it started already.
    pub ask_call: Option<&'a str>,
    /// A tool call that started, or ended.
    pub tool: Option<AgentHookTool<'a>>,
    /// Compaction of the context started, or ended.
    pub compacting: Option<bool>,
    /// A compaction failed, in the CLI's words; nothing for an agent that is
    /// not compacting.
    pub compaction_error: Option<&'a str>,
    /// The turn failed, in the CLI's words.
    pub error: Option<&'a str>,
    /// Neither a completion nor an interrupt: a dialog of the CLI's own
    /// closed, or it cannot say how the turn ended. No attention.
    pub silent: bool,
    /// A turn the CLI started itself (background work ended): no prompt
    /// anyone sent was taken.
    pub automatic: bool,
    /// The agent this hook is about, one this one started: its asking and its
    /// end say nothing about the turn.
    pub subagent: Option<AgentHookSubagent<'a>>,
    /// turn-end: all that still runs in the background, when the CLI says
    /// (Claude's `background_tasks`).
    pub background: Option<&'a Value>,
    /// The prompt a CLI submitted to itself to say what ended.
    pub notification: Option<&'a str>,
    /// turn-end: commands whose end the CLI did not report run on in the
    /// background.
    pub commands_run_on: bool,
    /// The runtime's clock as it took the hook, empty when it gave none.
    pub at: &'a str,
}

/// An agent the panel's agent started, as one of its hooks names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentHookSubagent<'a> {
    pub id: &'a str,
    pub started: bool,
    pub done: bool,
}

/// A tool call as a lifecycle hook reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentHookTool<'a> {
    /// The CLI's id for the call.
    pub id: &'a str,
    pub name: &'a str,
    pub input: &'a Value,
    pub done: bool,
    /// With `done`: the call returned, its work runs on under this id; true
    /// for an agent.
    pub background: Option<(&'a str, bool)>,
}

impl<'a> AgentHookEvent<'a> {
    /// A turn edge the runtime read itself, with nothing else to say.
    pub fn bare(provider: AgentProvider, kind: AgentHookKind, session_id: Option<&'a str>) -> Self {
        Self {
            provider,
            kind,
            session_id,
            turn_id: None,
            conversation_reset: false,
            reopens_cleared_session: false,
            interrupted: false,
            permission: None,
            request: None,
            ask: None,
            ask_id: None,
            answer_reported: false,
            ask_call: None,
            tool: None,
            compacting: None,
            compaction_error: None,
            error: None,
            silent: false,
            automatic: false,
            subagent: None,
            background: None,
            notification: None,
            commands_run_on: false,
            at: "",
        }
    }
}

static NO_INPUT: Value = Value::Null;

/// `value` as words a chat can show.
fn words(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The question a question tool asks first, in any CLI's spelling.
fn question(input: &Value) -> &str {
    words(&input["questions"][0]["question"]).unwrap_or("The agent asks you a question.")
}

/// A question tool that asks; its hooks report the answer.
fn questioned<'a>(event: &mut AgentHookEvent<'a>, input: &'a Value) {
    event.permission = Some(question(input));
    event.answer_reported = true;
}

/// The tool of a snake_case payload (claude, codex).
fn snake_tool(payload: &Value, done: bool) -> Option<AgentHookTool<'_>> {
    let name = words(&payload["tool_name"])?;
    Some(AgentHookTool {
        id: words(&payload["tool_use_id"]).unwrap_or(name),
        name,
        input: &payload["tool_input"],
        done,
        background: None,
    })
}

/// Interpret lifecycle evidence after the runtime has authenticated the provider and PTY.
/// The payload itself supplies no terminal or process authority.
pub fn normalize_agent_hook(
    provider: AgentProvider,
    payload: &Value,
) -> Option<AgentHookEvent<'_>> {
    use AgentProvider::*;

    let session_id = match provider {
        ClaudeCode | Codex => payload["session_id"].as_str(),
        Pi => payload["sessionId"].as_str(),
        OpenCode => payload["sessionID"].as_str(),
    };
    let mut event = AgentHookEvent::bare(provider, AgentHookKind::Activity, session_id);
    match provider {
        ClaudeCode | Codex => snake_hook(&mut event, payload)?,
        OpenCode => opencode_hook(&mut event, payload)?,
        Pi => pi_hook(&mut event, payload)?,
    }
    let projected_opencode = provider == OpenCode && payload["type"] == "session.v2.activity";
    let claude_end = provider == ClaudeCode && event.kind == AgentHookKind::SessionEnd;
    // A sub-agent's turn ids are its own.
    if !projected_opencode && !claude_end && event.subagent.is_none() {
        event.turn_id = ["turn_id", "turnId", "prompt_id", "promptId"]
            .into_iter()
            .find_map(|field| payload[field].as_str());
    }
    Some(event)
}

fn snake_hook<'a>(event: &mut AgentHookEvent<'a>, payload: &'a Value) -> Option<()> {
    use AgentHookKind::*;
    let claude = event.provider == AgentProvider::ClaudeCode;
    let name = payload["hook_event_name"].as_str()?;
    // Sub-agents inherit the terminal and post with their own id.
    if let Some(id) = payload["agent_id"].as_str().filter(|id| !id.is_empty()) {
        return child_hook(event, payload, id, name);
    }
    event.kind = match name {
        "SessionStart" => SessionStart,
        "UserPromptSubmit" => {
            // What Claude submits itself when background work ends.
            event.notification = payload["prompt"]
                .as_str()
                .filter(|prompt| claude && prompt.contains("<task-notification>"));
            event.automatic = event.notification.is_some();
            TurnStart
        }
        "PreToolUse" => {
            event.tool = snake_tool(payload, false);
            match payload["tool_name"].as_str() {
                // Both are a question to the person, told seconds before
                // Claude's notification.
                Some("AskUserQuestion") if claude => {
                    questioned(event, &payload["tool_input"]);
                    event.ask_call = words(&payload["tool_use_id"]);
                    PermissionWait
                }
                Some("ExitPlanMode") if claude => {
                    event.permission = Some("The plan is ready for your approval.");
                    PermissionWait
                }
                Some("request_user_input") if !claude => {
                    questioned(event, &payload["tool_input"]);
                    event.ask_call = words(&payload["tool_use_id"]);
                    PermissionWait
                }
                _ => TurnResume,
            }
        }
        "PostToolUse" => {
            event.tool = snake_tool(payload, true);
            if claude && let Some(tool) = &mut event.tool {
                tool.background = claude_task(payload);
            }
            TurnResume
        }
        "PostToolUseFailure" | "PermissionDenied" if claude => {
            event.tool = snake_tool(payload, true);
            TurnResume
        }
        "Stop" => {
            event.background = claude.then(|| &payload["background_tasks"]);
            // A command Codex yielded from runs on.
            event.commands_run_on = !claude;
            TurnEnd
        }
        "StopFailure" if claude => {
            event.error = words(&payload["last_assistant_message"])
                .or_else(|| words(&payload["error"]))
                .or(Some("The request failed."));
            event.background = Some(&payload["background_tasks"]);
            TurnEnd
        }
        "Interrupt" => {
            event.interrupted = true;
            event.commands_run_on = !claude;
            TurnEnd
        }
        // Claude also summarizes on its own, mostly ahead of time beside the
        // turn or while it idles, uses that at a later prompt or never, and
        // says no end: it takes prompts all along. Only what the person asked
        // for keeps it busy.
        "PreCompact" if claude && payload["trigger"] == "auto" => return None,
        "PreCompact" | "PostCompact" => {
            event.compacting = Some(name == "PreCompact");
            Activity
        }
        "SessionEnd" if claude => {
            event.conversation_reset = payload["reason"] == "clear";
            SessionEnd
        }
        // The two questions wait already.
        "PermissionRequest"
            if claude
                && matches!(
                    payload["tool_name"].as_str(),
                    Some("AskUserQuestion" | "ExitPlanMode")
                ) =>
        {
            return None;
        }
        "PermissionRequest" => {
            let tool = payload["tool_name"].as_str().unwrap_or("");
            event.request = Some((tool, &payload["tool_input"]));
            event.ask = Some(AgentAskSource::Permission(tool, &payload["tool_input"]));
            PermissionCheck
        }
        "Notification" if claude && payload["notification_type"] == "permission_prompt" => {
            event.permission = words(&payload["message"]);
            PermissionWait
        }
        _ => return None,
    };
    event.reopens_cleared_session =
        claude && event.kind == SessionStart && payload["source"] == "clear";
    Some(())
}

/// What an agent the panel's agent started says about itself (claude, codex):
/// what it asks, that it goes on, that it ended.
fn child_hook<'a>(
    event: &mut AgentHookEvent<'a>,
    payload: &'a Value,
    id: &'a str,
    name: &str,
) -> Option<()> {
    use AgentHookKind::*;
    let claude = event.provider == AgentProvider::ClaudeCode;
    let mut child = AgentHookSubagent {
        id,
        started: false,
        done: false,
    };
    match name {
        // Claude compacts in one, whose failure is the only word of a failed
        // compaction.
        "StopFailure" if claude => {
            event.compaction_error = words(&payload["last_assistant_message"])
                .or_else(|| words(&payload["error"]))
                .or(Some("Compaction failed."));
            return Some(());
        }
        "PermissionRequest" => {
            let tool = payload["tool_name"].as_str().unwrap_or("");
            event.request = Some((tool, &payload["tool_input"]));
            event.kind = PermissionCheck;
        }
        "SubagentStop" => child.done = true,
        "SubagentStart" => child.started = true,
        "PreToolUse" => event.tool = snake_tool(payload, false),
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
            event.tool = snake_tool(payload, true);
        }
        _ => return None,
    }
    event.subagent = Some(child);
    Some(())
}

fn opencode_hook<'a>(event: &mut AgentHookEvent<'a>, payload: &'a Value) -> Option<()> {
    use AgentHookKind::*;
    event.kind = match payload["type"].as_str()? {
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
                // Coordinator inactivity does not prove the turn succeeded.
                "idle" => {
                    event.silent = true;
                    TurnEnd
                }
                _ => return None,
            }
        }
        // Not every abort brings a session error: its message always says it.
        "message.updated" if payload["error"]["name"] == "MessageAbortedError" => {
            event.interrupted = true;
            Activity
        }
        // Said before the session goes idle. An abort is the person's interrupt.
        "session.error" => {
            let error = &payload["error"];
            if error["name"] == "MessageAbortedError" {
                event.interrupted = true;
            } else {
                event.error = words(&error["data"]["message"])
                    .or_else(|| words(&error["name"]))
                    .or(Some("The request failed."));
            }
            Activity
        }
        "session.compacted" => {
            event.compacting = Some(false);
            Activity
        }
        // A sub-agent's parts are its own.
        "message.part.updated" if payload["parentSessionID"].is_null() => {
            let part = &payload["part"];
            // The session goes busy only after this part.
            if part["type"] == "compaction" {
                event.compacting = Some(true);
                TurnStart
            } else {
                let status = part["state"]["status"].as_str()?;
                if part["type"] != "tool" || !matches!(status, "running" | "completed" | "error") {
                    return None;
                }
                let name = words(&part["tool"])?;
                event.tool = Some(AgentHookTool {
                    id: words(&part["callID"])?,
                    name,
                    input: &part["state"]["input"],
                    done: status != "running",
                    background: None,
                });
                Activity
            }
        }
        "permission.asked" => {
            let tool = words(&payload["permission"]).unwrap_or("");
            event.request = Some((tool, &payload["metadata"]));
            event.ask = Some(AgentAskSource::Permission(tool, &payload["metadata"]));
            event.answer_reported = true;
            PermissionWait
        }
        "question.asked" => {
            questioned(event, payload);
            PermissionWait
        }
        // A rejected permission ends the turn as an interrupt of the person's
        // does: the session goes idle right after, with no word of why.
        "permission.replied" => {
            event.interrupted = payload["reply"] == "reject";
            TurnResume
        }
        "question.replied" | "question.rejected" => TurnResume,
        _ => return None,
    };
    if matches!(event.kind, PermissionWait | TurnResume) {
        event.ask_id = words(&payload["requestID"]);
        event.ask_call = words(&payload["callID"]);
        // What an agent it started asks is answered in the terminal, and what
        // the plugin could not send whole.
        if payload["fromSubagent"] == true || payload["cut"] == true {
            event.ask = None;
        }
    }
    Some(())
}

fn pi_hook<'a>(event: &mut AgentHookEvent<'a>, payload: &'a Value) -> Option<()> {
    use AgentHookKind::*;
    let call = |done| {
        Some(AgentHookTool {
            id: words(&payload["toolCallId"])?,
            name: words(&payload["toolName"])?,
            input: if done { &NO_INPUT } else { &payload["input"] },
            done,
            background: None,
        })
    };
    let ended = |event: &mut AgentHookEvent<'a>| {
        if payload["aborted"] == true {
            event.interrupted = true;
        } else {
            event.error = words(&payload["error"]);
        }
    };
    event.kind = match payload["type"].as_str()? {
        "session_tree" => {
            event.conversation_reset = true;
            SessionStart
        }
        "session_start" | "session_info_changed" => SessionStart,
        // Reload replaces the extension runtime, not the persisted conversation.
        "session_shutdown" if payload["reason"] != "reload" => SessionEnd,
        "before_agent_start" => TurnStart,
        "session_before_compact" => {
            event.compacting = Some(true);
            TurnStart
        }
        "agent_settled" => {
            ended(event);
            TurnEnd
        }
        "session_compact" | "session_compact_failed" => {
            event.compacting = Some(false);
            if payload["reason"] == "manual" {
                ended(event);
                TurnEnd
            } else {
                TurnResume
            }
        }
        "ui_prompt_start" => {
            event.permission = words(&payload["title"]).or(Some("The agent asks you a question."));
            event.answer_reported = true;
            if payload["cut"] != true {
                event.ask = Some(AgentAskSource::Prompt {
                    prompt: &payload["prompt"],
                    calls: &payload["calls"],
                });
            }
            PermissionWait
        }
        "ui_prompt_end" if payload["idle"] == true => {
            event.silent = true;
            TurnEnd
        }
        "ui_prompt_end" => TurnResume,
        "tool_execution_start" => {
            event.tool = Some(call(false)?);
            Activity
        }
        "tool_execution_end" => {
            event.tool = call(true);
            TurnResume
        }
        _ => return None,
    };
    Some(())
}
