//! The agents an agent started, and their own chats. Each CLI keeps them its
//! own way: Claude Code in files beside the session, Codex and OpenCode as
//! sessions of their own in their database, Pi in the results of its
//! `subagent` calls. Everything read here is the CLI's: ids, sizes and counts
//! are bounded, and no link is followed out of the session store.

use super::{
    Code, HEADER_BYTES, PAGE_BYTES, ReadPlan, RpcError, SCAN_BYTES, Value, bounded_message, claude,
    codex, error, first_record, opencode, pi, read_codex, rpc, stream::utc_millis,
    transcript_directory,
};
use cate_foundation::ConfinedDirectory;
use cate_model::{AgentProvider, AgentSubagent};
use std::path::{Path, PathBuf};

/// The latest agents listed.
pub(super) const MAX_SUBAGENTS: usize = cate_model::MAX_SUBAGENTS;
/// The most of a subagent's record read to see how it ended.
const TAIL_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 1024;
const MAX_NAME_BYTES: usize = 128 * 1024;
const META_BYTES: usize = 64 * 1024;

fn unavailable() -> RpcError {
    error(Code::Gone, "the subagent is unavailable")
}

/// A Claude or Codex id: it goes into a file name.
fn safe(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn title(text: &str, otherwise: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    let line = if line.is_empty() { otherwise } else { line };
    line.chars()
        .filter(|c| !c.is_control())
        .take(cate_model::MAX_SUBAGENT_TITLE_CHARS)
        .collect()
}

/// Newest last, at most `MAX_SUBAGENTS`.
fn latest(mut agents: Vec<AgentSubagent>) -> Vec<AgentSubagent> {
    agents.sort_by(|a, b| (&a.started_at, &a.id).cmp(&(&b.started_at, &b.id)));
    agents.drain(..agents.len().saturating_sub(MAX_SUBAGENTS));
    agents.retain(AgentSubagent::valid);
    agents
}

/// The end of a session file, whole records only.
fn tail(directory: &ConfinedDirectory, file: &Path, bytes: usize) -> Option<(Vec<u8>, Vec<Value>)> {
    let window = directory
        .read_append_window(file, HEADER_BYTES, bytes, None)
        .ok()?;
    let mut lines = window.bytes.split(|byte| *byte == b'\n');
    if window.offset > 0 {
        lines.next();
    }
    let records = lines
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect();
    Some((window.head, records))
}

/// What running Pi `subagent` calls last reported, by call.
pub(in crate::workspace::trust::processes) type PiProgress =
    std::sync::Arc<std::collections::BTreeMap<String, std::sync::Arc<Value>>>;

pub(super) fn list(plan: &ReadPlan, progress: &PiProgress) -> Result<Vec<AgentSubagent>, RpcError> {
    let directory = transcript_directory(plan)?;
    Ok(latest(match plan.provider {
        AgentProvider::ClaudeCode => claude_list(&directory, plan),
        AgentProvider::Codex => codex::subagents(plan)?
            .into_iter()
            .map(|child| {
                let finished = codex_finished(&directory, &child.rollout);
                AgentSubagent {
                    title: title(&child.title, "Agent"),
                    id: child.id,
                    kind: child.kind,
                    started_at: child.started_at,
                    finished,
                    doing: None,
                }
            })
            .collect(),
        AgentProvider::OpenCode => opencode::subagents(&directory, plan)?,
        AgentProvider::Pi => pi_agents(&directory, plan, progress)
            .into_iter()
            .map(|agent| agent.shown)
            .collect(),
    }))
}

/// What a subagent said, the latest of it, and the plan its images are read
/// with. A subagent has no older pages.
pub(super) fn chat(
    plan: &ReadPlan,
    id: &str,
    progress: &PiProgress,
) -> Result<(ReadPlan, Vec<rpc::ConversationMessage>), RpcError> {
    let directory = transcript_directory(plan)?;
    let mut own = plan.clone();
    own.parent = Some(plan.source.session.clone());
    own.source.session = id.to_owned();
    // A proof that the session was archived says nothing of its subagents.
    own.archive_proof = None;
    let messages = match plan.provider {
        AgentProvider::ClaudeCode => {
            if !safe(id) {
                return Err(unavailable());
            }
            own.source.relative = claude_directory(plan).join(format!("agent-{id}.jsonl"));
            let (_, records) =
                tail(&directory, &own.source.relative, SCAN_BYTES).ok_or_else(unavailable)?;
            claude::subagent_messages(&records, &plan.source.session)
        }
        AgentProvider::Codex => {
            let child = codex::subagents(plan)?
                .into_iter()
                .find(|child| child.id == id)
                .ok_or_else(unavailable)?;
            own.source.relative = child.rollout;
            let window = directory
                .read_append_window(&own.source.relative, HEADER_BYTES, SCAN_BYTES + 1, None)
                .map_err(|_| unavailable())?;
            read_codex(&window, id)?.0
        }
        AgentProvider::OpenCode => {
            let stamp = opencode::stamp(&directory, &own.source.relative)?;
            opencode::read(&directory, &own, stamp, None)?.0.0
        }
        AgentProvider::Pi => {
            let agent = pi_agents(&directory, plan, progress)
                .into_iter()
                .find(|agent| agent.shown.id == id)
                .ok_or_else(unavailable)?;
            own = plan.clone();
            agent.messages()
        }
    };
    Ok((own, bounded(messages)))
}

/// The latest of `messages` that fit one page.
fn bounded(mut messages: Vec<rpc::ConversationMessage>) -> Vec<rpc::ConversationMessage> {
    let mut bytes = 0;
    let mut kept = 0;
    for message in messages.iter().rev() {
        bytes += message.text.len();
        if bytes > PAGE_BYTES || kept == rpc::MAX_CONVERSATION_MESSAGES {
            break;
        }
        kept += 1;
    }
    messages.drain(..messages.len() - kept);
    messages
}

/// `<session>/subagents` beside the session's transcript.
fn claude_directory(plan: &ReadPlan) -> PathBuf {
    plan.source.relative.with_extension("").join("subagents")
}

fn claude_list(directory: &ConfinedDirectory, plan: &ReadPlan) -> Vec<AgentSubagent> {
    let folder = claude_directory(plan);
    let Ok(page) = directory
        .list_unaliased(&folder)
        .and_then(|mut list| list.next_page(MAX_ENTRIES, MAX_NAME_BYTES))
    else {
        return Vec::new();
    };
    page.entries
        .iter()
        .filter_map(|entry| {
            let id = entry
                .name
                .to_str()?
                .strip_prefix("agent-")?
                .strip_suffix(".meta.json")?;
            if !safe(id) {
                return None;
            }
            let meta = directory
                .read_unaliased(&folder.join(&entry.name), META_BYTES)
                .ok()?;
            let meta: Value = serde_json::from_slice(&meta).ok()?;
            let file = folder.join(format!("agent-{id}.jsonl"));
            let (head, records) = tail(directory, &file, TAIL_BYTES)?;
            let kind = meta["agentType"].as_str().map(|kind| title(kind, "Agent"));
            Some(AgentSubagent {
                id: id.to_owned(),
                title: title(
                    meta["description"].as_str().unwrap_or_default(),
                    kind.as_deref().unwrap_or("Agent"),
                ),
                started_at: first_record(&head)
                    .and_then(|record| record["timestamp"].as_str().map(str::to_owned))
                    .unwrap_or_default(),
                finished: claude::subagent_finished(&records),
                doing: None,
                kind,
            })
        })
        .collect()
}

/// A Codex subagent ended when its last turn event did.
fn codex_finished(directory: &ConfinedDirectory, rollout: &Path) -> bool {
    tail(directory, rollout, TAIL_BYTES).is_some_and(|(_, records)| {
        records
            .iter()
            .rev()
            .filter(|record| record["type"] == "event_msg")
            .find_map(|record| match record["payload"]["type"].as_str()? {
                "task_complete" | "turn_aborted" => Some(true),
                "task_started" => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    })
}

struct PiAgent {
    shown: AgentSubagent,
    task: String,
    messages: Vec<Value>,
    error: Option<String>,
}

impl PiAgent {
    /// Its task, what it said and why it failed.
    fn messages(&self) -> Vec<rpc::ConversationMessage> {
        use rpc::ConversationRole::{Assistant, User};
        let started = serde_json::json!({ "timestamp": self.shown.started_at });
        let mut messages = vec![bounded_message(User, self.task.trim(), &started)];
        for message in &self.messages {
            // The task is its first message already.
            if message["role"] != "assistant" {
                continue;
            }
            let record = serde_json::json!({ "type": "message", "message": message });
            if let Some(mut visible) = pi::visible_message(&record) {
                visible.timestamp = message["timestamp"].as_f64().and_then(utc_millis);
                debug_assert!(visible.role == Assistant);
                messages.push(visible);
            }
        }
        if let Some(error) = &self.error {
            messages.push(bounded_message(Assistant, error, &Value::Null));
        }
        messages
    }
}

/// The agents the `subagent` calls of this branch started, from the latest
/// part of the session.
fn pi_agents(
    directory: &ConfinedDirectory,
    plan: &ReadPlan,
    progress: &PiProgress,
) -> Vec<PiAgent> {
    let Some((_, records)) = tail(directory, &plan.source.relative, SCAN_BYTES) else {
        return Vec::new();
    };
    // Follow the parents back from the last entry: what was left behind on
    // another branch started nothing here.
    let mut branch = Vec::new();
    let mut wanted = records
        .iter()
        .rev()
        .find_map(|record| record["id"].as_str());
    for record in records.iter().rev() {
        if wanted.is_some() && record["id"].as_str() == wanted {
            branch.push(record);
            wanted = record["parentId"].as_str();
        }
    }
    branch.reverse();
    let result_of = |call: &str| {
        branch
            .iter()
            .map(|entry| &entry["message"])
            .find(|message| message["role"] == "toolResult" && message["toolCallId"] == call)
    };
    let last_prompt = branch
        .iter()
        .rposition(|entry| entry["message"]["role"] == "user")
        .unwrap_or(0);
    let mut agents = Vec::new();
    for (at, entry) in branch.iter().enumerate() {
        let message = &entry["message"];
        if message["role"] != "assistant" {
            continue;
        }
        let calls = message["content"].as_array().into_iter().flatten();
        for call in calls.filter(|part| part["type"] == "toolCall" && part["name"] == "subagent") {
            let Some(id) = call["id"].as_str().filter(|id| safe(id)) else {
                continue;
            };
            let started = entry["timestamp"].as_str().unwrap_or_default();
            // The person went on without its result: the call was cut off.
            pi_call(
                &mut agents,
                id,
                started,
                &call["arguments"],
                result_of(id),
                progress.get(id).map(|details| &details["results"]),
                at < last_prompt,
            );
        }
        agents.drain(..agents.len().saturating_sub(MAX_SUBAGENTS));
    }
    agents
}

fn says_aborted(content: &Value) -> bool {
    let blocks = content.as_array().into_iter().flatten();
    let said = blocks.filter_map(|block| block["text"].as_str());
    said.chain(content.as_str())
        .any(|text| text.to_lowercase().contains("aborted"))
}

fn pi_call(
    agents: &mut Vec<PiAgent>,
    call: &str,
    started: &str,
    input: &Value,
    result: Option<&Value>,
    running: Option<&Value>,
    cut_off: bool,
) {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let chain = list(&input["chain"]);
    let parallel = list(&input["tasks"]);
    let asked = if !chain.is_empty() {
        chain.clone()
    } else if !parallel.is_empty() {
        parallel
    } else {
        vec![input.clone()]
    };
    let done = result.map(|result| list(&result["details"]["results"]));
    // A running call says what its agents did so far.
    let running = running
        .filter(|_| result.is_none())
        .map(list)
        .unwrap_or_default();
    // One aborted says nothing of its agents.
    let aborted = done.as_ref().is_some_and(Vec::is_empty)
        && result.is_some_and(|result| says_aborted(&result["content"]));
    let count = match &done {
        Some(done) if !aborted => done.len(),
        _ if !chain.is_empty() => running.len().max(1),
        _ => asked.len(),
    };
    let parallel_runs = !list(&input["tasks"]).is_empty();
    for index in 0..count.min(MAX_SUBAGENTS) {
        let run = done.as_ref().unwrap_or(&running).get(index);
        let field = |name: &str| {
            run.and_then(|run| run[name].as_str())
                .or_else(|| asked.get(index)?[name].as_str())
        };
        let (Some(kind), Some(task)) = (field("agent"), field("task")) else {
            continue;
        };
        let exit = run.and_then(|run| run["exitCode"].as_i64());
        // A running chain's earlier agents ended; a parallel one's exit code
        // says.
        let finished = result.is_some()
            || if !chain.is_empty() {
                index + 1 < count
            } else {
                parallel_runs && exit.is_some_and(|code| code != -1)
            };
        let failed = finished && exit.is_some_and(|code| code != 0);
        let error = run.filter(|_| failed).and_then(|run| {
            ["errorMessage", "stderr"]
                .into_iter()
                .find_map(|name| run[name].as_str().filter(|text| !text.trim().is_empty()))
                .map(str::to_owned)
        });
        agents.push(PiAgent {
            shown: AgentSubagent {
                id: format!("{call}:{index}"),
                title: title(task, kind),
                kind: Some(title(kind, "Agent")),
                started_at: started.to_owned(),
                finished: finished || cut_off,
                doing: None,
            },
            task: task.to_owned(),
            messages: run.map_or_else(Vec::new, |run| list(&run["messages"])),
            error,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_aborted_pi_call_keeps_the_agents_it_asked_for() {
        let input =
            json!({"tasks": [{"agent": "a", "task": "One"}, {"agent": "b", "task": "Two"}]});
        for (said, count) in [("Subagent was aborted", 2), ("No agents", 0)] {
            let result = json!({"content": [{"type": "text", "text": said}], "details": {}});
            let mut agents = Vec::new();
            pi_call(&mut agents, "c", "", &input, Some(&result), None, false);
            assert_eq!(agents.len(), count);
            assert!(agents.iter().all(|agent| agent.shown.finished));
        }
    }
}
