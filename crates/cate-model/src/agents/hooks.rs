//! What Cate's code inside each agent CLI posts, read into one event stream.
//! Raw payloads are read here, in `tool_uses` and in `tool_calls` alone.

use super::{
    AgentAskContent, AgentProvider,
    ask::{covers, permission_ask, plan_ask, prompt_ask, questions_ask},
    steps::{tool_name, tool_request},
    tool_uses::claude_task,
};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentHookKind {
    SessionStart,
    SessionEnd,
    TurnStart,
    TurnEnd,
    /// The turn runs: a request was answered, or a tool call started or ended.
    TurnResume,
    /// The CLI asks the person, and will say when that is answered.
    PermissionWait,
    /// Says what the agent does, without starting or ending a turn.
    Activity,
}

/// The CLI's own word on what it does now, whatever was reported before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDeclaredState {
    Working,
    Blocked,
    Idle,
    Done,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHookEvent<'a> {
    pub provider: AgentProvider,
    pub kind: AgentHookKind,
    pub session_id: Option<&'a str>,
    pub turn_id: Option<&'a str>,
    pub conversation_reset: bool,
    pub reopens_cleared_session: bool,
    pub interrupted: bool,
    /// What the agent asks, in a few words: trimmed, never empty. With a turn's
    /// end, what it offers to go on with: it is at its prompt all the same.
    /// With `Activity`, what it asks while it works on.
    pub permission: Option<String>,
    /// The same for a client that lets the person answer there; none when only
    /// the terminal can.
    pub ask: Option<AgentAskContent>,
    /// What is asked is a question, also one only the terminal can answer.
    pub question: bool,
    /// The CLI's id of what is asked, and with a turn that goes on of what was
    /// answered; without one, an answer is to all it asks.
    pub ask_id: Option<&'a str>,
    /// The tool call that asks, when it started already.
    pub ask_call: Option<&'a str>,
    /// A tool call that started, or ended.
    pub tool: Option<AgentHookTool<'a>>,
    /// Compaction of the context started, or ended.
    pub compacting: Option<bool>,
    /// A compaction failed, in the CLI's words; nothing for an agent that is
    /// not compacting.
    pub compaction_error: Option<String>,
    /// The turn failed, in the CLI's words.
    pub error: Option<String>,
    /// Neither a completion nor an interrupt: a dialog of the CLI's own
    /// closed. No attention.
    pub silent: bool,
    /// A turn the CLI started itself (background work ended): no prompt
    /// anyone sent was taken.
    pub automatic: bool,
    pub state: Option<AgentDeclaredState>,
    /// The agent this event is about, one this one started: its asking and its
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
    /// The runtime's clock as it took the event, empty when it gave none.
    pub at: &'a str,
}

/// An agent the panel's agent started, as an event names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentHookSubagent<'a> {
    pub id: &'a str,
    pub started: bool,
    /// Beside the turn that started it, and after it.
    pub runs_on: bool,
    pub done: bool,
}

/// A tool call as an event reports it.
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
    /// An event with nothing else to say.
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
            ask: None,
            question: false,
            ask_id: None,
            ask_call: None,
            tool: None,
            compacting: None,
            compaction_error: None,
            error: None,
            silent: false,
            automatic: false,
            state: None,
            subagent: None,
            background: None,
            notification: None,
            commands_run_on: false,
            at: "",
        }
    }

    /// What is asked: its words, and what a client can answer.
    fn asks(&mut self, permission: Option<String>, ask: Option<AgentAskContent>) {
        self.permission = permission;
        self.ask = ask.filter(AgentAskContent::valid);
    }

    fn questioned(&mut self, input: &Value, standing: bool) {
        let first = words(&input["questions"][0]["question"]);
        let said = first.unwrap_or("The agent asks you a question.").to_owned();
        self.asks(Some(said), questions_ask(input, standing));
        self.question = true;
    }

    fn planned(&mut self, plan: &Value, always: Option<String>) {
        let said = "The plan is ready for your approval.".to_owned();
        self.asks(Some(said), plan_ask(plan, always));
    }

    fn requested(&mut self, name: &str, input: &Value, always: Option<String>) {
        self.asks(
            tool_request(name, input),
            permission_ask(name, input, always),
        );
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

fn failed(value: &Value) -> String {
    words(value).unwrap_or("The request failed.").to_owned()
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

/// Read what was posted, once the runtime has authenticated the provider and
/// the terminal. The payload itself supplies no terminal or process authority.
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
        ClaudeCode | Codex => snake_event(&mut event, payload)?,
        OpenCode => opencode_event(&mut event, payload)?,
        Pi => pi_event(&mut event, payload)?,
    }
    let claude_end = provider == ClaudeCode && event.kind == AgentHookKind::SessionEnd;
    // A sub-agent's turn ids are its own.
    if !claude_end && event.subagent.is_none() {
        event.turn_id = ["turn_id", "turnId"]
            .into_iter()
            .find_map(|field| payload[field].as_str());
    }
    Some(event)
}

fn snake_event<'a>(event: &mut AgentHookEvent<'a>, payload: &'a Value) -> Option<()> {
    use AgentHookKind::*;
    let claude = event.provider == AgentProvider::ClaudeCode;
    let name = payload["hook_event_name"].as_str()?;
    // Sub-agents post with their own id.
    if let Some(id) = payload["agent_id"].as_str().filter(|id| !id.is_empty()) {
        return child_event(event, payload, id, name);
    }
    event.kind = match name {
        "SessionStart" => SessionStart,
        "TurnStart" => {
            // A turn nobody's prompt started: background work ended, or it
            // goes on.
            event.automatic =
                claude && words(&payload["prompt"]).is_none_or(|said| said.contains(NOTIFICATION));
            TurnStart
        }
        "TurnEnd" => {
            event.interrupted = payload["interrupted"] == true;
            if !event.interrupted && !payload["error"].is_null() {
                event.error = Some(match claude {
                    true => failed(&payload["error"]),
                    false => provider_failure(&payload["error"]),
                });
            }
            event.background = claude.then(|| &payload["background_tasks"]);
            // A command Codex yielded from runs on.
            event.commands_run_on = !claude;
            // Its plan mode ends with the turn, and a menu of the terminal's.
            if !claude && words(&payload["plan"]).is_some() {
                event.planned(&payload["plan"], None);
                event.ask_id = words(&payload["ask_id"]);
            }
            TurnEnd
        }
        "State" if claude => {
            event.state = Some(match payload["state"].as_str()? {
                "working" => AgentDeclaredState::Working,
                "blocked" => AgentDeclaredState::Blocked,
                "idle" => AgentDeclaredState::Idle,
                _ => return None,
            });
            Activity
        }
        "Ask" => {
            let always = match claude {
                true => claude_always(payload),
                false => codex_always(payload),
            };
            let standing = !claude && payload["standing"] == true;
            asked(event, payload, always, standing);
            if !standing {
                PermissionWait
            } else if matches!(event.ask, Some(AgentAskContent::Questions { .. })) {
                Activity
            } else {
                return None;
            }
        }
        "AskEnd" => {
            event.ask_id = words(&payload["ask_id"]);
            TurnResume
        }
        // What Claude submits itself when background work ends.
        "UserPromptSubmit" if claude => {
            event.notification = Some(
                payload["prompt"]
                    .as_str()
                    .filter(|prompt| prompt.contains(NOTIFICATION))?,
            );
            Activity
        }
        "PreToolUse" => {
            event.tool = snake_tool(payload, false);
            TurnResume
        }
        "PostToolUse" => {
            event.tool = snake_tool(payload, true);
            if claude && let Some(tool) = &mut event.tool {
                tool.background = claude_task(payload);
            }
            // One of Codex's that ends after its turn says nothing about the
            // turn that runs.
            if claude || !payload["turn_id"].is_null() {
                TurnResume
            } else {
                Activity
            }
        }
        "PostToolUseFailure" | "PermissionDenied" if claude => {
            event.tool = snake_tool(payload, true);
            TurnResume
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
        _ => return None,
    };
    event.reopens_cleared_session =
        claude && event.kind == SessionStart && payload["source"] == "clear";
    Some(())
}

const NOTIFICATION: &str = "<task-notification>";

/// What a payload of Cate's code in the CLI asks (claude, codex).
fn asked<'a>(
    event: &mut AgentHookEvent<'a>,
    payload: &'a Value,
    always: Option<String>,
    standing: bool,
) {
    let (name, input) = (words(&payload["tool_name"]), &payload["tool_input"]);
    let name = name.unwrap_or_default();
    if tool_name(name) == "Question" {
        event.questioned(input, standing);
    } else if name == "ExitPlanMode" {
        event.planned(&input["plan"], always);
    } else {
        event.requested(name, input, always);
    }
    if payload["answerable"] == false {
        event.ask = None;
    }
    event.ask_id = words(&payload["ask_id"]);
    event.ask_call = words(&payload["tool_use_id"]);
}

/// What an agent the panel's agent started says about itself (claude, codex):
/// what it asks, that it goes on, that it ended.
fn child_event<'a>(
    event: &mut AgentHookEvent<'a>,
    payload: &'a Value,
    id: &'a str,
    name: &str,
) -> Option<()> {
    let claude = event.provider == AgentProvider::ClaudeCode;
    let mut child = AgentHookSubagent {
        id,
        started: false,
        runs_on: false,
        done: false,
    };
    match name {
        // Claude compacts in one, whose failure is the only word of a failed
        // compaction.
        "StopFailure" if claude => {
            event.compaction_error = words(&payload["last_assistant_message"])
                .or_else(|| words(&payload["error"]))
                .or(Some("Compaction failed."))
                .map(str::to_owned);
            return Some(());
        }
        // Answered in the terminal.
        "Ask" => {
            asked(event, payload, None, false);
            event.ask = None;
            event.kind = AgentHookKind::PermissionWait;
        }
        "AskEnd" => event.ask_id = words(&payload["ask_id"]),
        "SubagentStop" => child.done = true,
        "SubagentStart" => {
            child.started = true;
            child.runs_on = !claude;
        }
        "PreToolUse" => event.tool = snake_tool(payload, false),
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
            event.tool = snake_tool(payload, true);
        }
        _ => return None,
    }
    event.subagent = Some(child);
    Some(())
}

/// What Claude's own "don't ask again" changes (`suggestions`); nothing when
/// Cate cannot tell all of it.
fn claude_always(payload: &Value) -> Option<String> {
    if payload["tool_name"] == "ExitPlanMode" {
        return Some("Edits to files, until this session ends".into());
    }
    let updates = payload["suggestions"]
        .as_array()?
        .iter()
        .map(|update| {
            let scope = match update["destination"].as_str()? {
                "session" => "until this session ends",
                "localSettings" | "projectSettings" => "in this project",
                "userSettings" => "in every project",
                _ => return None,
            };
            let what = match update["type"].as_str()? {
                "setMode" if update["mode"] == "acceptEdits" => "Edits to files".to_owned(),
                "addDirectories" => {
                    let folders = (update["directories"].as_array()?.iter())
                        .map(Value::as_str)
                        .collect::<Option<Vec<_>>>()?;
                    format!("Work in {}", folders.join(", "))
                }
                "addRules" if update["behavior"] == "allow" => {
                    let rules = update["rules"].as_array()?.iter().map(|rule| {
                        covers(
                            rule["toolName"].as_str().unwrap_or("Tool"),
                            rule["ruleContent"].as_str(),
                        )
                    });
                    rules.collect::<Vec<_>>().join("; ")
                }
                _ => return None,
            };
            Some(format!("{what}, {scope}"))
        })
        .collect::<Option<Vec<_>>>()?;
    (!updates.is_empty()).then(|| updates.join(". "))
}

/// What accepting for the session, or the rule Codex proposes, allows from now
/// on.
fn codex_always(payload: &Value) -> Option<String> {
    if let Some(rule) = payload["rule"].as_array() {
        let rule = rule
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?
            .join(" ");
        return Some(format!("Commands that start with {rule}, in every project"));
    }
    (payload["for_session"] == true).then(|| {
        match payload["tool_name"] == "apply_patch" {
            true => "Edits to these files, until this session ends",
            false => "This command, until this session ends",
        }
        .to_owned()
    })
}

/// What OpenCode's "always" allows: the patterns it names, while its server
/// runs.
fn opencode_always(payload: &Value) -> Option<String> {
    let tool = payload["permission"].as_str().unwrap_or("Tool");
    let patterns = (payload["always"].as_array()?.iter())
        .filter_map(Value::as_str)
        .map(|pattern| covers(tool, Some(pattern)))
        .collect::<Vec<_>>();
    (!patterns.is_empty()).then(|| format!("{}, until OpenCode closes", patterns.join("; ")))
}

/// Why a turn of Codex's failed, in the provider's own words when they come as
/// its JSON.
fn provider_failure(error: &Value) -> String {
    let said = error
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|error| words(&error["error"]["message"]).map(str::to_owned));
    said.unwrap_or_else(|| failed(error))
}

fn opencode_event<'a>(event: &mut AgentHookEvent<'a>, payload: &'a Value) -> Option<()> {
    use AgentHookKind::*;
    // An agent it started: its calls are its own.
    if words(&payload["parentID"]).is_some() {
        return None;
    }
    event.kind = match payload["type"].as_str()? {
        "session.created" => SessionStart,
        "session.status" if payload["status"]["type"] == "busy" => TurnStart,
        "session.status" if payload["status"]["type"] == "idle" => TurnEnd,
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
                let said = words(&error["data"]["message"]).map(str::to_owned);
                event.error = Some(said.unwrap_or_else(|| failed(&error["name"])));
            }
            Activity
        }
        "session.compacted" => {
            event.compacting = Some(false);
            Activity
        }
        "message.part.updated" => {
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
                event.tool = Some(AgentHookTool {
                    id: words(&part["callID"])?,
                    name: words(&part["tool"])?,
                    input: &part["state"]["input"],
                    done: status != "running",
                    background: None,
                });
                Activity
            }
        }
        "permission.asked" => {
            let tool = words(&payload["permission"]).unwrap_or_default();
            event.requested(tool, &payload["metadata"], opencode_always(payload));
            PermissionWait
        }
        "question.asked" => {
            event.questioned(payload, false);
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
        // What an agent it started asks is answered in the terminal.
        if payload["fromSubagent"] == true {
            event.ask = None;
        }
    }
    Some(())
}

fn pi_event<'a>(event: &mut AgentHookEvent<'a>, payload: &'a Value) -> Option<()> {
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
            event.error = words(&payload["error"]).map(str::to_owned);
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
            // It is about the call that started last.
            let about = payload["calls"].as_array().and_then(|calls| calls.last());
            let ask = prompt_ask(&payload["prompt"], about);
            let said = match &ask {
                Some(AgentAskContent::Permission { request, .. }) => Some(request.clone()),
                Some(AgentAskContent::Questions { questions, .. }) => {
                    questions.first().map(|asked| asked.question.clone())
                }
                _ => words(&payload["title"]).map(str::to_owned),
            };
            event.question = !matches!(ask, Some(AgentAskContent::Permission { .. }))
                && payload["prompt"]["kind"] != "confirm";
            event.asks(
                said.or_else(|| Some("The agent asks you a question.".into())),
                ask,
            );
            event.ask_id = words(&payload["prompt"]["id"]);
            event.ask_call = about.and_then(|call| words(&call["id"]));
            PermissionWait
        }
        "ui_prompt_end" if payload["idle"] == true => {
            event.silent = true;
            TurnEnd
        }
        "ui_prompt_end" => {
            event.ask_id = words(&payload["prompt"]["id"]);
            TurnResume
        }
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
