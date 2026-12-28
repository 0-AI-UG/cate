//! An agent chat as the app shows it (Electron's `chatTimeline.ts` and
//! `agentStepGroups`): one list of items with ids that stay while the
//! conversation grows, whether a turn is open, and the prompts on their way.

use cate_model::{AgentStatus, AgentStep, AgentStepState, AgentSubagent, AgentWork};
use cate_protocol::agent_rpc::{ConversationMessage, ConversationRole, PromptState, QueuedPrompt};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How coarsely a CLI's store may date a prompt, in seconds.
const STORE_PRECISION: i64 = 60;
const NOT_TAKEN: &str = "The agent did not take it. It may still be in its terminal's input.";

/// What the runtime says of one agent right now.
#[derive(Default)]
pub(super) struct Conversation {
    /// None while the panel hosts no agent.
    pub(super) status: Option<AgentStatus>,
    /// Its messages were read; until then they say nothing of what was sent.
    pub(super) read: bool,
    /// What it asks while it waits for the person's answer.
    pub(super) asking: Option<String>,
    /// The number of `messages[0]`.
    pub(super) start: u64,
    /// The runtime left earlier messages out.
    pub(super) earlier: bool,
    pub(super) messages: Vec<ConversationMessage>,
    pub(super) steps: Vec<AgentStep>,
    pub(super) steps_since: Option<String>,
    pub(super) activity: Option<AgentWork>,
    pub(super) subagents: Vec<AgentSubagent>,
    pub(super) prompts: Vec<QueuedPrompt>,
}

/// What `MobileChat` holds beside the items.
pub(super) struct Chat {
    pub(super) head: Value,
    pub(super) items: Vec<Value>,
}

struct Held {
    id: u64,
    text: String,
}

/// Keeps what is on screen steady while the agent's state and its messages
/// arrive at their own pace.
#[derive(Default)]
pub(super) struct Timeline {
    /// A new agent's first prompt, on its way with the agent.
    first: Option<String>,
    /// The number of messages before which each step shows.
    anchors: BTreeMap<String, u64>,
    /// The prompts being sent or taken that the conversation does not show
    /// yet, oldest first: a quick turn may be over before its CLI's store has
    /// the prompt.
    held: Vec<Held>,
    /// The last prompt the conversation showed: it may still count as being
    /// sent.
    recorded: Option<u64>,
    /// The number of messages they were last compared with.
    seen: u64,
}

fn seconds(at: Option<&str>) -> Option<i64> {
    let time: jiff::Timestamp = at?.parse().ok()?;
    Some(time.as_second())
}

/// A step under its message: before which, and none for a ghost.
struct Group<'a> {
    before: u64,
    steps: Vec<(String, &'a AgentStep)>,
    ghost: bool,
}

/// Where a chat shows its steps: each under the turn it ran in, between the
/// replies it came between; an answered turn from before the runtime kept
/// steps shows a ghost.
fn step_groups(conversation: &Conversation) -> Vec<Group<'_>> {
    let Conversation {
        messages, start, ..
    } = conversation;
    let time = |message: &ConversationMessage| seconds(message.timestamp.as_deref());
    // (index into messages or -1, the turn's time, a ghost's own time)
    let mut turns: Vec<(isize, i64, Option<i64>)> = Vec::new();
    let mut last = i64::MIN;
    if conversation.earlier
        && let Some(first) = messages.first()
        && first.role == ConversationRole::Assistant
    {
        turns.push((-1, last, Some(time(first).unwrap_or(i64::MAX))));
    }
    for (index, message) in messages.iter().enumerate() {
        if message.role == ConversationRole::User {
            last = last.max(time(message).unwrap_or(last));
            turns.push((index as isize, last, None));
        }
    }
    if turns.is_empty() {
        turns.push((-1, i64::MIN, Some(i64::MAX)));
    }
    let mut steps_of: Vec<Vec<(String, &AgentStep)>> = turns.iter().map(|_| Vec::new()).collect();
    let mut same: BTreeMap<&str, u32> = BTreeMap::new();
    for step in &conversation.steps {
        let number = same.entry(&step.at).or_default();
        *number += 1;
        let Some(at) = seconds(Some(&step.at)) else {
            continue;
        };
        if let Some(turn) = turns.iter().rposition(|turn| turn.1 <= at) {
            steps_of[turn].push((format!("{}-{number}", step.at), step));
        }
    }
    let since = seconds(conversation.steps_since.as_deref()).unwrap_or(i64::MIN);
    let mut groups: Vec<Group<'_>> = Vec::new();
    for (i, steps) in steps_of.into_iter().enumerate() {
        let turn = turns[i];
        let end = turns
            .get(i + 1)
            .map_or(messages.len(), |next| next.0.max(0) as usize);
        let running = i + 1 == turns.len() && conversation.status == Some(AgentStatus::Running);
        let after = (turn.0 + 1) as usize;
        let reply = (after..end)
            .rev()
            .find(|&index| messages[index].role == ConversationRole::Assistant);
        let fallback = match reply {
            Some(reply) if !running => reply,
            _ => end,
        };
        if steps.is_empty() {
            if !running
                && reply.is_some()
                && turn.2.unwrap_or(turn.1) < since.saturating_sub(STORE_PRECISION)
            {
                groups.push(Group {
                    before: start + fallback as u64,
                    steps: Vec::new(),
                    ghost: true,
                });
            }
            continue;
        }
        for (key, step) in steps {
            let at = seconds(Some(&step.at)).unwrap_or(i64::MAX);
            let before = (after..end)
                .find(|&index| {
                    messages[index].role == ConversationRole::Assistant
                        && time(&messages[index]).is_some_and(|reply| reply > at)
                })
                .unwrap_or(fallback);
            let before = start + before as u64;
            match groups.last_mut() {
                Some(group) if group.before == before && !group.ghost => {
                    group.steps.push((key, step));
                }
                _ => groups.push(Group {
                    before,
                    steps: vec![(key, step)],
                    ghost: false,
                }),
            }
        }
    }
    groups
}

fn step_value(key: &str, step: &AgentStep) -> Value {
    let mut value = json!({
        "id": key,
        "state": match step.state {
            AgentStepState::Running => "running",
            AgentStepState::Done => "done",
            AgentStepState::Failed => "failed",
            AgentStepState::Stopped => "stopped",
        },
        "tool": step.tool,
        "at": step.at,
    });
    if let Some(subject) = &step.subject {
        value["subject"] = json!(subject);
    }
    if let Some(file) = &step.file {
        value["file"] = json!(file);
    }
    value
}

/// Where each agent it started shows: before the first message dated after its
/// start.
fn subagents_by_place(conversation: &Conversation) -> BTreeMap<u64, Vec<&AgentSubagent>> {
    let messages = &conversation.messages;
    let mut places: BTreeMap<u64, Vec<&AgentSubagent>> = BTreeMap::new();
    for subagent in &conversation.subagents {
        let started = seconds(Some(&subagent.started_at));
        let next = messages.iter().position(|message| {
            let at = seconds(message.timestamp.as_deref());
            matches!((at, started), (Some(at), Some(started)) if at > started)
        });
        let place = conversation.start + next.unwrap_or(messages.len()) as u64;
        places.entry(place).or_default().push(subagent);
    }
    places
}

/// Without the pictures it shows from this computer's files: they are
/// previewed under it.
fn without_local_images(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("![") {
        let image = &rest[start..];
        let local = image.find(']').and_then(|alt| {
            let target = image[alt + 1..].strip_prefix('(')?;
            let end = target.find([')', '\n'])?;
            if !target[end..].starts_with(')') {
                return None;
            }
            let url = target[..end].trim_start_matches('<');
            let url = url.split([' ', '>']).next().unwrap_or_default();
            // A scheme has two letters or more; one is a drive.
            let scheme = url.split_once(':').is_some_and(|(scheme, _)| {
                scheme.len() > 1
                    && scheme
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
            });
            (!url.is_empty() && !scheme).then_some(alt + 2 + end + 1)
        });
        match local {
            Some(length) => {
                out.push_str(&rest[..start]);
                rest = &image[length..];
            }
            None => {
                out.push_str(&rest[..start + 2]);
                rest = &image[2..];
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// What the chat's last line says.
fn now(conversation: &Conversation, turn: Option<&str>) -> Option<Value> {
    let line = |kind: &str, text: String| Some(json!({ "kind": kind, "text": text }));
    let activity = conversation.activity.as_ref();
    match turn {
        Some("starting") => line("starting", "Starting".into()),
        Some("sending") => line("sending", "Sending".into()),
        Some(_) => match activity {
            Some(AgentWork::Compacting) => line("compacting", "Compacting context".into()),
            Some(AgentWork::Tool { tool, subject }) => line(
                "tool",
                match subject {
                    Some(subject) => format!("{tool} · {subject}"),
                    None => tool.clone(),
                },
            ),
            _ => line("thinking", "Thinking".into()),
        },
        None => match (&conversation.asking, activity) {
            (Some(message), _) => line("asking", message.clone()),
            (None, Some(AgentWork::Failed { message })) => line("failed", message.clone()),
            (None, Some(AgentWork::Interrupted)) => line("interrupted", "Interrupted".into()),
            _ => None,
        },
    }
}

fn status_name(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Running => "running",
        AgentStatus::AwaitingApproval => "waitingForInput",
        AgentStatus::Idle => "finished",
        AgentStatus::Unknown | AgentStatus::Exited => "notRunning",
    }
}

impl Timeline {
    pub(super) fn new(first: Option<String>) -> Self {
        Self {
            first,
            ..Self::default()
        }
    }

    /// The conversation was cleared or replaced.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The items from message number `from` on.
    pub(super) fn update(&mut self, conversation: &Conversation, from: u64) -> Chat {
        let messages = &conversation.messages;
        let offset = conversation.start;
        let count = offset + messages.len() as u64;
        let from = from.max(offset);
        let prompts = &conversation.prompts;
        let user = |message: &ConversationMessage| message.role == ConversationRole::User;
        if conversation.earlier || messages.iter().any(user) {
            self.first = None;
        }
        let sending = prompts.iter().find(|prompt| {
            matches!(
                prompt.state,
                PromptState::Sending | PromptState::AwaitingConsumption
            )
        });
        if conversation.read {
            // Shown in the conversation: in its own words with those before
            // it, which were never recorded; in other words, all of them. Or
            // the history they were compared with is gone.
            if count < self.seen || offset > self.seen {
                self.held.clear();
            }
            let new = self.seen.saturating_sub(offset) as usize;
            for message in messages.iter().skip(new).filter(|message| user(message)) {
                let shown = self
                    .held
                    .iter()
                    .position(|held| held.text.trim() == message.text.trim())
                    .map_or(self.held.len(), |at| at + 1);
                if let Some(last) = self.held.drain(..shown).next_back() {
                    self.recorded = Some(last.id);
                }
            }
            self.seen = count;
        }
        // Not taken (failed, or waiting again). A slash command may finish
        // without a message.
        self.held.retain(|held| {
            sending.is_some_and(|sending| sending.id == held.id)
                || !(held.text.trim_start().starts_with('/')
                    || prompts.iter().any(|prompt| prompt.id == held.id))
        });
        if conversation.read
            && let Some(sending) = sending
            && self.recorded != Some(sending.id)
            && !self.held.iter().any(|held| held.id == sending.id)
        {
            self.held.push(Held {
                id: sending.id,
                text: sending.text.clone(),
            });
        }

        let mut anchors = BTreeMap::new();
        let mut by_anchor: BTreeMap<u64, Vec<Value>> = BTreeMap::new();
        let mut ghosts = std::collections::BTreeSet::new();
        for group in step_groups(conversation) {
            if group.ghost {
                ghosts.insert(group.before);
                continue;
            }
            for (key, step) in group.steps {
                // Where it first showed, unless its own prompt was recorded since.
                let first = self.anchors.get(&key).copied().unwrap_or(group.before);
                let late = first < group.before
                    && (first.max(offset)..group.before)
                        .any(|index| user(&messages[(index - offset) as usize]));
                let before = if late { group.before } else { first }.min(count);
                if before >= from {
                    by_anchor
                        .entry(before)
                        .or_default()
                        .push(step_value(&key, step));
                }
                anchors.insert(key, before);
            }
        }
        self.anchors = anchors;

        let mut items = Vec::new();
        let mut subagents = subagents_by_place(conversation);
        let mut steps_at = |items: &mut Vec<Value>, before: u64| {
            let steps = by_anchor.remove(&before);
            let ghost = steps.is_none() && ghosts.contains(&before);
            if steps.is_some() || ghost {
                items.push(json!({
                    "kind": "steps",
                    "id": format!("s{before}"),
                    "steps": steps.unwrap_or_default(),
                    "ghost": ghost,
                }));
            }
            if let Some(started) = subagents.remove(&before) {
                items.push(json!({
                    "kind": "subagents",
                    "id": format!("a{before}"),
                    "subagents": started,
                }));
            }
        };
        for index in from..count {
            let message = &messages[(index - offset) as usize];
            steps_at(&mut items, index);
            let text = if user(message) || message.files.is_empty() {
                message.text.clone()
            } else {
                without_local_images(&message.text)
            };
            let mut item = json!({
                "kind": if user(message) { "prompt" } else { "reply" },
                "id": format!("m{index}"),
                "text": text,
            });
            if !message.files.is_empty() {
                item["files"] = json!(message.files);
            }
            if user(message) {
                item["sent"] = json!(true);
            } else if let Some(at) = &message.timestamp {
                item["createdAt"] = json!(at);
            }
            items.push(item);
        }
        steps_at(&mut items, count);
        let mut outgoing: Vec<&String> = self.held.iter().map(|held| &held.text).collect();
        if outgoing.is_empty() {
            outgoing.extend(&self.first);
        }
        for (at, text) in outgoing.iter().enumerate() {
            let id = format!("m{}", count + at as u64);
            items.push(json!({ "kind": "prompt", "id": id, "text": text, "sent": false }));
        }

        let status = conversation.status;
        let running = status == Some(AgentStatus::Running);
        let state = match status {
            _ if running => "working",
            None | Some(AgentStatus::Unknown | AgentStatus::Exited) => "starting",
            _ => "sending",
        };
        let turn = (!outgoing.is_empty() || sending.is_some() || running).then_some(state);
        let listed =
            |wanted: PromptState| prompts.iter().filter(move |prompt| prompt.state == wanted);
        let queued: Vec<Value> = listed(PromptState::Queued)
            .map(|prompt| json!({ "id": prompt.id.to_string(), "text": prompt.text }))
            .collect();
        let failed: Vec<Value> = listed(PromptState::Failed)
            .map(|prompt| {
                json!({ "id": prompt.id.to_string(), "text": prompt.text, "message": NOT_TAKEN })
            })
            .collect();
        let mut head = json!({
            "status": status.map(status_name),
            "canReceivePrompt": status == Some(AgentStatus::Idle),
            "queued": queued,
            "failed": failed,
            "turn": turn.map(|state| json!({ "state": state })),
        });
        head["now"] = json!(now(conversation, turn));
        Chat { head, items }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_stays_on_screen_from_sending_until_the_conversation_has_it() {
        let prompt = |state| QueuedPrompt {
            id: 1,
            text: "go".into(),
            state,
            files: 0,
            paths: Vec::new(),
        };
        let mut conversation = Conversation {
            status: Some(AgentStatus::Idle),
            read: true,
            prompts: vec![prompt(PromptState::Sending)],
            ..Conversation::default()
        };
        let mut timeline = Timeline::default();
        let shown = |chat: Chat| {
            chat.items
                .iter()
                .filter(|item| item["text"] == "go")
                .count()
        };
        assert_eq!(shown(timeline.update(&conversation, 0)), 1);
        // Taken by the agent, not yet in its session store.
        conversation.prompts.clear();
        assert_eq!(shown(timeline.update(&conversation, 0)), 1);
        // Not taken: it is listed as failed instead.
        conversation.prompts = vec![prompt(PromptState::Failed)];
        let chat = timeline.update(&conversation, 0);
        assert_eq!(chat.head["failed"][0]["text"], "go");
        assert_eq!(shown(chat), 0);
    }

    #[test]
    fn prompts_sent_quickly_and_read_late_all_stay_until_the_conversation_has_them() {
        let sending = |id, text: &str| {
            vec![QueuedPrompt {
                id,
                text: text.into(),
                state: PromptState::Sending,
                files: 0,
                paths: Vec::new(),
            }]
        };
        let message = |role, text: &str| ConversationMessage {
            role,
            text: text.into(),
            timestamp: None,
            truncated: false,
            files: Vec::new(),
        };
        let mut conversation = Conversation {
            status: Some(AgentStatus::Idle),
            read: true,
            messages: vec![message(ConversationRole::User, "before")],
            ..Conversation::default()
        };
        let mut timeline = Timeline::default();
        let waiting = |timeline: &mut Timeline, conversation: &Conversation| {
            let items = timeline.update(conversation, 0).items;
            items
                .iter()
                .filter(|item| item["sent"] == false)
                .map(|item| item["text"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        timeline.update(&conversation, 0);
        conversation.prompts = sending(1, "one");
        assert_eq!(waiting(&mut timeline, &conversation), ["one"]);
        conversation.prompts = sending(2, "two");
        assert_eq!(waiting(&mut timeline, &conversation), ["one", "two"]);
        // The reply before them is read late.
        let reply = message(ConversationRole::Assistant, "done");
        conversation.messages.push(reply);
        conversation.prompts.clear();
        assert_eq!(waiting(&mut timeline, &conversation), ["one", "two"]);
        conversation
            .messages
            .push(message(ConversationRole::User, "one"));
        assert_eq!(waiting(&mut timeline, &conversation), ["two"]);
        // It still counts as being sent once it is shown.
        conversation.prompts = sending(2, "two");
        conversation
            .messages
            .push(message(ConversationRole::User, "two"));
        assert!(waiting(&mut timeline, &conversation).is_empty());
    }
}
