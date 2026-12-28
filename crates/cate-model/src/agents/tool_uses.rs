//! A tool call as a chat follows it, read the same way for every CLI: it
//! starts, may go on in the background, and ends.

use super::AgentProvider;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentToolPhase {
    Start,
    /// The call returned and its work runs on.
    Background,
    End,
}

/// What a hook or a CLI's record says about a tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentToolUse {
    pub phase: AgentToolPhase,
    /// The CLI's id for the call; `None` when only `task` says which.
    pub call_id: Option<String>,
    /// The background work it became.
    pub task: Option<String>,
    pub name: Option<String>,
    pub input: Value,
    /// The raw result, and what it reads as.
    pub result: Value,
    pub output: Option<String>,
    pub failed: bool,
    /// Where the hook ran.
    pub cwd: Option<String>,
    /// The agent that made the call, when one the panel's agent started did.
    pub subagent: Option<String>,
}

impl AgentToolUse {
    /// The end of the call `call_id`, or of the work `task`, alone.
    pub fn ended(call_id: Option<String>, task: Option<String>) -> Self {
        Self {
            phase: AgentToolPhase::End,
            call_id,
            task,
            name: None,
            input: Value::Null,
            result: Value::Null,
            output: None,
            failed: false,
            cwd: None,
            subagent: None,
        }
    }
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn owned(value: &Value) -> Option<String> {
    text(value).map(str::to_owned)
}

/// What a tool's result reads as, in any CLI's shape.
fn output_text(result: &Value) -> Option<String> {
    match result {
        Value::String(_) => owned(result),
        Value::Array(blocks) => {
            let text = blocks
                .iter()
                .filter_map(|block| block.as_str().or_else(|| text(&block["text"])))
                .collect::<Vec<_>>()
                .join("\n");
            (!text.is_empty()).then_some(text)
        }
        Value::Object(_) => {
            let streams = [&result["stdout"], &result["stderr"]]
                .into_iter()
                .filter_map(text)
                .collect::<Vec<_>>()
                .join("\n");
            if !streams.is_empty() {
                return Some(streams);
            }
            ["output", "content", "result", "text", "message", "error"]
                .into_iter()
                .find_map(|field| output_text(&result[field]))
        }
        _ => None,
    }
}

/// Whether the CLI marked the call failed, on its result or the payload
/// itself.
fn marked_failed(payload: &Value, result: &Value) -> bool {
    result["is_error"] == true
        || result["success"] == false
        || payload["success"] == false
        || text(&payload["error_type"]).is_some()
        || matches!(
            result["status"].as_str().or(payload["status"].as_str()),
            Some("error" | "failed" | "declined")
        )
}

/// The background work a Claude tool's result says it became.
pub(super) fn claude_task(payload: &Value) -> Option<(&str, bool)> {
    let response = &payload["tool_response"];
    if let Some(command) = text(&response["backgroundTaskId"]) {
        return Some((command, false));
    }
    let agent = (response["isAsync"] == true).then(|| text(&response["agentId"]))??;
    Some((agent, true))
}

/// Background work Claude says ended, in the prompt it submits to itself:
/// its id, whether it failed, and the summary.
pub(super) fn ended_tasks(prompt: &str) -> Vec<(&str, bool, Option<&str>)> {
    prompt
        .split("<task-notification>")
        .skip(1)
        .filter_map(|rest| {
            let block = rest.split("</task-notification>").next()?;
            let said = |tag: &str| {
                let after = block.split_once(&format!("<{tag}>"))?.1;
                Some(after.split_once(&format!("</{tag}>"))?.0.trim())
            };
            let id = said("task-id").filter(|id| !id.is_empty())?;
            Some((id, said("status") == Some("failed"), said("summary")))
        })
        .collect()
}

/// The tool use of a snake_case payload (claude, codex).
fn snake(payload: &Value, phase: AgentToolPhase) -> Option<AgentToolUse> {
    let name = payload["tool_name"].as_str()?.to_owned();
    let result = match phase {
        AgentToolPhase::Start => Value::Null,
        _ => payload["tool_response"].clone(),
    };
    Some(AgentToolUse {
        phase,
        call_id: owned(&payload["tool_use_id"]).or_else(|| Some(name.clone())),
        task: None,
        name: Some(name),
        input: payload["tool_input"].clone(),
        output: output_text(&result),
        failed: phase == AgentToolPhase::End && marked_failed(payload, &result),
        result,
        cwd: owned(&payload["cwd"]),
        subagent: owned(&payload["agent_id"]),
    })
}

fn claude(payload: &Value) -> Vec<AgentToolUse> {
    use AgentToolPhase::*;
    let failed = |output: Option<String>| {
        snake(payload, End).map(|mut used| {
            used.failed = true;
            used.output = output.or(used.output);
            used
        })
    };
    let used = match payload["hook_event_name"].as_str() {
        Some("PreToolUse") => snake(payload, Start),
        Some("PostToolUse") => match claude_task(payload) {
            Some((task, _)) => snake(payload, Background).map(|mut used| {
                used.task = Some(task.to_owned());
                used.output = None;
                used
            }),
            None => snake(payload, End),
        },
        Some("PostToolUseFailure") => failed(output_text(&payload["error"])),
        Some("PermissionDenied") => {
            failed(output_text(&payload["reason"]).or_else(|| Some("Not allowed.".into())))
        }
        Some("UserPromptSubmit") => {
            return ended_tasks(payload["prompt"].as_str().unwrap_or_default())
                .into_iter()
                .map(|(task, failed, summary)| AgentToolUse {
                    failed,
                    output: summary.map(str::to_owned),
                    ..AgentToolUse::ended(None, Some(task.to_owned()))
                })
                .collect();
        }
        Some("SubagentStop") => {
            owned(&payload["agent_id"]).map(|agent| AgentToolUse::ended(None, Some(agent)))
        }
        _ => None,
    };
    used.into_iter().collect()
}

fn codex(payload: &Value) -> Vec<AgentToolUse> {
    let used = match payload["hook_event_name"].as_str() {
        Some("PreToolUse") => snake(payload, AgentToolPhase::Start),
        Some("PostToolUse") => snake(payload, AgentToolPhase::End),
        _ => None,
    };
    used.into_iter().collect()
}

fn opencode(payload: &Value) -> Vec<AgentToolUse> {
    let part = &payload["part"];
    let state = &part["state"];
    let phase = match state["status"].as_str() {
        Some("running") => AgentToolPhase::Start,
        Some("completed" | "error") => AgentToolPhase::End,
        _ => return Vec::new(),
    };
    let (Some(call), Some(name)) = (owned(&part["callID"]), owned(&part["tool"])) else {
        return Vec::new();
    };
    if payload["type"] != "message.part.updated" || part["type"] != "tool" {
        return Vec::new();
    }
    let ended = phase == AgentToolPhase::End;
    let exit = state["metadata"]["exit"].as_i64();
    vec![AgentToolUse {
        phase,
        call_id: Some(call),
        task: None,
        name: Some(name),
        input: state["input"].clone(),
        result: state["metadata"].clone(),
        output: ended
            .then(|| output_text(&state["error"]).or_else(|| output_text(&state["output"])))
            .flatten(),
        failed: ended && (state["status"] == "error" || exit.is_some_and(|exit| exit != 0)),
        cwd: owned(&payload["directory"]),
        subagent: owned(&payload["parentSessionID"]).and_then(|_| owned(&payload["sessionID"])),
    }]
}

/// The calls of the agents a Pi `subagent` call runs, as it reports them; an
/// agent goes by its call and place.
fn pi_subagents(call: &str, details: &Value, ended: bool) -> Vec<AgentToolUse> {
    let mut uses = Vec::new();
    let results = details["results"].as_array().into_iter().flatten();
    for (index, result) in results.enumerate() {
        let messages = || result["messages"].as_array().into_iter().flatten();
        for block in messages()
            .filter(|message| message["role"] == "assistant")
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
        {
            let (Some(id), Some(name)) = (owned(&block["id"]), owned(&block["name"])) else {
                continue;
            };
            if block["type"] != "toolCall" {
                continue;
            }
            let answer = messages()
                .find(|message| message["role"] == "toolResult" && message["toolCallId"] == *id);
            let phase = match answer {
                Some(_) => AgentToolPhase::End,
                None if ended => continue,
                None => AgentToolPhase::Start,
            };
            uses.push(AgentToolUse {
                phase,
                call_id: Some(id),
                task: None,
                name: Some(name),
                input: block["arguments"].clone(),
                result: Value::Null,
                output: answer.and_then(|answer| output_text(&answer["content"])),
                failed: answer.is_some_and(|answer| answer["isError"] == true),
                cwd: None,
                subagent: Some(format!("{call}:{index}")),
            });
        }
    }
    uses
}

fn pi(payload: &Value) -> Vec<AgentToolUse> {
    let Some(call) = owned(&payload["toolCallId"]).or_else(|| owned(&payload["toolName"])) else {
        return Vec::new();
    };
    let phase = match payload["type"].as_str() {
        Some("tool_execution_update") => {
            return pi_subagents(&call, &payload["details"], false);
        }
        Some("tool_execution_start") => AgentToolPhase::Start,
        Some("tool_execution_end") => AgentToolPhase::End,
        _ => return Vec::new(),
    };
    let Some(name) = owned(&payload["toolName"]) else {
        return Vec::new();
    };
    let ended = phase == AgentToolPhase::End;
    // One Pi turned down never ran.
    if ended && payload["executed"] == false {
        return Vec::new();
    }
    let mut uses = match ended && name == "subagent" {
        true => pi_subagents(&call, &payload["result"]["details"], true),
        false => Vec::new(),
    };
    uses.push(AgentToolUse {
        phase,
        call_id: Some(call),
        task: None,
        name: Some(name),
        input: payload["input"].clone(),
        result: payload["result"].clone(),
        output: ended.then(|| output_text(&payload["result"])).flatten(),
        failed: ended && payload["isError"] == true,
        cwd: owned(&payload["cwd"]),
        subagent: None,
    });
    uses
}

/// What `payload` says about tool calls.
pub fn agent_tool_uses(provider: AgentProvider, payload: &Value) -> Vec<AgentToolUse> {
    match provider {
        AgentProvider::ClaudeCode => claude(payload),
        AgentProvider::Codex => codex(payload),
        AgentProvider::OpenCode => opencode(payload),
        AgentProvider::Pi => pi(payload),
    }
}

/// The command a line of a Codex rollout says ended. The rollout records
/// every command's end with its exit code, also of one left in the
/// background, whose end no hook reports.
pub fn codex_ended_command(record: &Value) -> Option<AgentToolUse> {
    let payload = &record["payload"];
    let item = &payload["item"];
    if payload["type"] != "item_completed" || item["type"] != "CommandExecution" {
        return None;
    }
    let call = owned(&item["id"])?;
    let declined = item["status"] == "declined";
    Some(AgentToolUse {
        output: output_text(&item["aggregated_output"])
            .or_else(|| declined.then(|| "Not allowed.".into())),
        failed: declined
            || item["status"] == "failed"
            || item["exit_code"].as_i64().is_some_and(|code| code != 0),
        ..AgentToolUse::ended(Some(call), None)
    })
}
