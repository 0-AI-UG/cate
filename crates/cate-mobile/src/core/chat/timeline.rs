//! An agent chat as the app shows it (Electron's `chatTimeline.ts` and
//! `agentStepGroups`): one list of items with ids that stay while the
//! conversation grows, whether a turn is open, and the prompts on their way.

use cate_model::{
    AgentAsk, AgentBackgroundKind, AgentBackgroundWork, AgentStatus, AgentStep, AgentStepState,
    AgentSubagent, AgentWork, step_shown, tool_shown,
};
use cate_protocol::agent_rpc::{ConversationMessage, ConversationRole, PromptState, QueuedPrompt};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How coarsely a CLI's store may date a message, in milliseconds.
const STORE_PRECISION: i64 = 60_000;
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
    /// What it asks that can be answered in the chat.
    pub(super) ask: Option<AgentAsk>,
    pub(super) subagents: Vec<AgentSubagent>,
    /// What works beside its turn.
    pub(super) background: Vec<AgentBackgroundWork>,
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
    /// A new agent's first prompt, on its way with the agent. It shows as being
    /// sent also while the runtime still queues it; not taken or taken back,
    /// it is no message any more.
    first: Option<String>,
    /// The runtime's id for `first`, once it has it.
    first_id: Option<u64>,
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

fn millis(at: Option<&str>) -> Option<i64> {
    let time: jiff::Timestamp = at?.parse().ok()?;
    Some(time.as_millisecond())
}

/// A step under its message: before which, and none for a ghost.
struct Group<'a> {
    before: u64,
    steps: Vec<&'a AgentStep>,
    ghost: bool,
}

/// Where a chat shows its steps: each under the turn it ran in, between the
/// replies it came between, and those after the last one at the turn's end; an
/// answered turn from before the runtime kept steps shows a ghost.
fn step_groups(conversation: &Conversation) -> Vec<Group<'_>> {
    let Conversation {
        messages, start, ..
    } = conversation;
    let time = |message: &ConversationMessage| millis(message.timestamp.as_deref());
    // (index into messages or -1, the turn's time, a ghost's own time)
    let mut turns: Vec<(isize, i64, Option<i64>)> = Vec::new();
    let mut last = i64::MIN;
    if conversation.earlier
        && let Some(first) = messages.first()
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
    let mut steps_of: Vec<Vec<&AgentStep>> = turns.iter().map(|_| Vec::new()).collect();
    for step in conversation.steps.iter().filter(|step| step_shown(step)) {
        let Some(at) = millis(Some(&step.at)) else {
            continue;
        };
        if let Some(turn) = turns.iter().rposition(|turn| turn.1 <= at) {
            steps_of[turn].push(step);
        }
    }
    let since = millis(conversation.steps_since.as_deref()).unwrap_or(i64::MIN);
    let mut groups: Vec<Group<'_>> = Vec::new();
    for (i, mut steps) in steps_of.into_iter().enumerate() {
        let turn = turns[i];
        let end = turns
            .get(i + 1)
            .map_or(messages.len(), |next| next.0.max(0) as usize);
        let running = i + 1 == turns.len() && conversation.status == Some(AgentStatus::Running);
        let after = (turn.0 + 1) as usize;
        let reply = (after..end)
            .rev()
            .find(|&index| messages[index].role == ConversationRole::Assistant);
        // A last reply without an exact time says nothing against coming last.
        let replied = reply.and_then(|reply| time(&messages[reply]));
        let exact = replied.is_some_and(|replied| replied % STORE_PRECISION != 0);
        let fallback = match reply {
            Some(reply) if !running && !exact => reply,
            _ => end,
        };
        // A call may be reported after one that started later.
        steps.sort_by_key(|step| millis(Some(&step.at)));
        if steps.is_empty() {
            if let Some(reply) = reply.filter(|_| !running)
                && turn.2.unwrap_or(turn.1) < since.saturating_sub(STORE_PRECISION)
            {
                groups.push(Group {
                    before: start + reply as u64,
                    steps: Vec::new(),
                    ghost: true,
                });
            }
            continue;
        }
        for step in steps {
            let at = millis(Some(&step.at)).unwrap_or(i64::MAX);
            let before = (after..end)
                .find(|&index| {
                    messages[index].role == ConversationRole::Assistant
                        && time(&messages[index]).is_some_and(|reply| reply > at)
                })
                // A finished turn's last reply comes after a step of the
                // same instant.
                .or_else(|| reply.filter(|_| !running && replied == Some(at)))
                .unwrap_or(fallback);
            let before = start + before as u64;
            match groups.last_mut() {
                Some(group) if group.before == before && !group.ghost => {
                    group.steps.push(step);
                }
                _ => groups.push(Group {
                    before,
                    steps: vec![step],
                    ghost: false,
                }),
            }
        }
    }
    groups
}

/// Where each agent it started shows: before the first message dated after its
/// start.
fn subagents_by_place(conversation: &Conversation) -> BTreeMap<u64, Vec<&AgentSubagent>> {
    let messages = &conversation.messages;
    let mut places: BTreeMap<u64, Vec<&AgentSubagent>> = BTreeMap::new();
    let mut started: Vec<_> = conversation.subagents.iter().collect();
    started.sort_by_key(|subagent| millis(Some(&subagent.started_at)));
    for subagent in started {
        let started = millis(Some(&subagent.started_at));
        let next = messages.iter().position(|message| {
            let at = millis(message.timestamp.as_deref());
            matches!((at, started), (Some(at), Some(started)) if at > started)
        });
        let place = conversation.start + next.unwrap_or(messages.len()) as u64;
        places.entry(place).or_default().push(subagent);
    }
    places
}

/// The steps and the agents that show before message `before`, by when they
/// started: together as far as nothing of the other kind lies between.
fn in_order(before: u64, steps: Vec<&AgentStep>, subagents: Vec<&AgentSubagent>) -> Vec<Value> {
    let mut work: Vec<(Option<i64>, &str, Value)> = steps
        .into_iter()
        .map(|step| (millis(Some(&step.at)), "steps", json!(step)))
        .chain(subagents.into_iter().map(|agent| {
            let at = millis(Some(&agent.started_at));
            (at, "subagents", json!(agent))
        }))
        .collect();
    work.sort_by_key(|(at, ..)| *at);
    let mut counts = BTreeMap::new();
    work.chunk_by(|(_, a, _), (_, b, _)| a == b)
        .map(|part| {
            let kind = part[0].1;
            let nth = counts.entry(kind).and_modify(|nth| *nth += 1).or_insert(0);
            let prefix = if kind == "steps" { "s" } else { "a" };
            let id = match nth {
                0 => format!("{prefix}{before}"),
                nth => format!("{prefix}{before}.{nth}"),
            };
            let work: Vec<_> = part.iter().map(|(_, _, one)| one).collect();
            let mut item = json!({ "kind": kind, "id": id });
            item[kind] = json!(work);
            if kind == "steps" {
                item["ghost"] = json!(false);
            }
            item
        })
        .collect()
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

fn counted(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// What works beside the turn, in words.
fn background_text(work: &[AgentBackgroundWork]) -> String {
    if let [one] = work {
        let what = match one.kind {
            AgentBackgroundKind::Agent => "Agent working",
            AgentBackgroundKind::Command => "Running in background",
        };
        return format!("{what} · {}", one.title);
    }
    let agents = work
        .iter()
        .filter(|work| work.kind == AgentBackgroundKind::Agent)
        .count();
    let commands = work.len() - agents;
    let parts: Vec<String> = [(agents, "agent"), (commands, "command")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, word)| counted(count, word))
        .collect();
    format!("{} running in background", parts.join(" and "))
}

/// A call that starts an agent, which shows on its own.
const AGENT: &str = "Agent";

/// What the chat's last line says (Electron's `nowOf`).
fn now(conversation: &Conversation, turn: Option<&str>) -> Option<Value> {
    let line = |kind: &str, text: String| Some(json!({ "kind": kind, "text": text }));
    let since = |kind: &str, text: String, since: Option<&str>| {
        let mut now = json!({ "kind": kind, "text": text });
        if let Some(since) = since.filter(|since| !since.is_empty()) {
            now["since"] = json!(since);
        }
        Some(now)
    };
    let activity = conversation.activity.as_ref();
    let background = &conversation.background;
    match turn {
        Some("starting") => line("starting", "Starting".into()),
        Some("sending") => line("sending", "Sending".into()),
        Some(_) => match activity {
            Some(AgentWork::Compacting) => line("compacting", "Compacting context".into()),
            Some(AgentWork::Tool { tool, subject }) => {
                let running: Vec<&AgentStep> = conversation
                    .steps
                    .iter()
                    .filter(|step| step.state == AgentStepState::Running && !step.background)
                    // It may wait for an agent it started, which is no step.
                    .filter(|step| step_shown(step) || step.tool == AGENT)
                    .collect();
                let step = running
                    .iter()
                    .rfind(|step| step.tool == *tool && step.subject == *subject);
                // Of a tool the chat does not show, nothing; what runs beside
                // it, though.
                let shown = step.is_some() || tool == AGENT || tool_shown(tool);
                let (tool, subject) = match running.last() {
                    _ if shown => (tool, subject),
                    Some(beside) => (&beside.tool, &beside.subject),
                    None => return line("thinking", "Thinking".into()),
                };
                let about = step
                    .and_then(|step| step.description.as_ref())
                    .or(subject.as_ref());
                let mut what = match about {
                    Some(about) => format!("{tool} · {about}"),
                    None => tool.clone(),
                };
                if running.len() > 1 {
                    what = format!("{what} (+{})", running.len() - 1);
                }
                since("tool", what, step.map(|step| step.at.as_str()))
            }
            _ => line("thinking", "Thinking".into()),
        },
        None => match activity {
            Some(AgentWork::Asking { message }) => line("asking", message.clone()),
            // An approval the runtime knows of without saying what it does.
            _ if conversation.asking.is_some() => line("asking", conversation.asking.clone()?),
            Some(AgentWork::Failed { message }) => line("failed", message.clone()),
            Some(AgentWork::Interrupted) if background.is_empty() => {
                line("interrupted", "Interrupted".into())
            }
            Some(AgentWork::Interrupted) => line(
                "interrupted",
                format!("Interrupted. {}", background_text(background)),
            ),
            _ if background.is_empty() => None,
            _ => since(
                "background",
                background_text(background),
                background.first().map(|work| work.started_at.as_str()),
            ),
        },
    }
}

/// `MobileChat.ask`: its content beside its id.
fn shown_ask(ask: &AgentAsk) -> Value {
    let mut shown = json!(ask.content);
    shown["id"] = json!(ask.id);
    shown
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
        if let Some(first) = &self.first {
            let listed = || {
                prompts
                    .iter()
                    .find(|prompt| prompt.text.trim() == first.trim())
            };
            self.first_id = self.first_id.or_else(|| listed().map(|prompt| prompt.id));
            let own = prompts
                .iter()
                .find(|prompt| Some(prompt.id) == self.first_id);
            // Once it was sent, `held` has it until the conversation does,
            // which takes the conversation to be read.
            if own.map_or(self.first_id.is_some() && conversation.read, |own| {
                own.state == PromptState::Failed
            }) {
                self.first = None;
            }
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

        let mut by_anchor: BTreeMap<u64, Vec<&AgentStep>> = BTreeMap::new();
        let mut ghosts = std::collections::BTreeSet::new();
        for group in step_groups(conversation) {
            if group.ghost {
                ghosts.insert(group.before);
            } else {
                by_anchor.insert(group.before, group.steps);
            }
        }

        let mut items = Vec::new();
        let mut subagents = subagents_by_place(conversation);
        let mut steps_at = |items: &mut Vec<Value>, before: u64| {
            let steps = by_anchor.remove(&before);
            if steps.is_none() && ghosts.contains(&before) {
                let id = format!("s{before}");
                items.push(json!({ "kind": "steps", "id": id, "steps": [], "ghost": true }));
            }
            let started = subagents.remove(&before).unwrap_or_default();
            items.extend(in_order(before, steps.unwrap_or_default(), started));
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
        let first_id = self.first_id.filter(|_| self.first.is_some());
        let queued: Vec<Value> = listed(PromptState::Queued)
            .filter(|prompt| Some(prompt.id) != first_id)
            .map(|prompt| {
                json!({ "id": prompt.id.to_string(), "text": prompt.text, "now": prompt.now })
            })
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
        // One the agent does not wait for shows while it works, too.
        let asks =
            turn.is_none() && matches!(conversation.activity, Some(AgentWork::Asking { .. }));
        let ask = conversation.ask.as_ref();
        let ask = ask.filter(|ask| asks || ask.content.standing());
        head["ask"] = json!(ask.map(shown_ask));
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
            now: false,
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
    fn a_new_agents_first_prompt_shows_once_from_waiting_for_the_agent_to_its_turn() {
        use AgentStatus::{Exited, Idle, Running};
        let prompt = |id, state| QueuedPrompt {
            id,
            text: "go".into(),
            state,
            files: 0,
            paths: Vec::new(),
            now: false,
        };
        let chat = |status, prompts: Vec<QueuedPrompt>| Conversation {
            status: Some(status),
            read: true,
            prompts,
            ..Conversation::default()
        };
        let waiting = json!([{ "kind": "prompt", "id": "m0", "text": "go", "sent": false }]);
        let mut timeline = Timeline::new(Some("go".into()));
        let mut shows = |conversation: &Conversation, queued: &[&str]| {
            let shown = timeline.update(conversation, 0);
            assert_eq!(json!(shown.items), waiting);
            let ids = shown.head["queued"].as_array().unwrap().iter();
            assert_eq!(ids.map(|row| &row["id"]).collect::<Vec<_>>(), queued);
        };
        // The runtime holds it until the CLI is up; a second one waits behind.
        shows(&chat(Exited, vec![]), &[]);
        shows(&chat(Exited, vec![prompt(1, PromptState::Queued)]), &[]);
        let both = vec![
            prompt(1, PromptState::Queued),
            prompt(2, PromptState::Queued),
        ];
        shows(&chat(Exited, both), &["2"]);
        shows(&chat(Idle, vec![prompt(1, PromptState::Sending)]), &[]);
        // Refused untyped, it waits again.
        shows(&chat(Idle, vec![prompt(1, PromptState::Queued)]), &[]);
        shows(&chat(Idle, vec![prompt(1, PromptState::Sending)]), &[]);
        shows(&chat(Running, vec![]), &[]);

        // Not taken it shows only as failed, and taken back not at all.
        let gone = chat(Idle, vec![]);
        let failed = chat(Idle, vec![prompt(1, PromptState::Failed)]);
        for (before, after, failures) in [
            (PromptState::Sending, failed, 1),
            (PromptState::Queued, gone, 0),
        ] {
            let mut timeline = Timeline::new(Some("go".into()));
            timeline.update(&chat(Idle, vec![prompt(1, before)]), 0);
            let shown = timeline.update(&after, 0);
            assert_eq!(json!(shown.items), json!([]));
            assert_eq!(shown.head["turn"], Value::Null);
            assert_eq!(shown.head["queued"], json!([]));
            assert_eq!(shown.head["failed"].as_array().unwrap().len(), failures);
        }
    }

    #[test]
    fn a_question_shows_until_the_turn_goes_on() {
        let mut conversation = Conversation {
            status: Some(AgentStatus::AwaitingApproval),
            read: true,
            activity: Some(AgentWork::Asking {
                message: "Run: ls".into(),
            }),
            ask: Some(AgentAsk {
                id: "7".into(),
                content: cate_model::AgentAskContent::Permission {
                    request: "ls".into(),
                    detail: None,
                    always: None,
                },
            }),
            ..Conversation::default()
        };
        let mut timeline = Timeline::default();
        assert_eq!(
            timeline.update(&conversation, 0).head["ask"],
            json!({ "id": "7", "kind": "permission", "request": "ls" })
        );
        conversation.status = Some(AgentStatus::Running);
        assert_eq!(timeline.update(&conversation, 0).head["ask"], Value::Null);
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
                now: false,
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

    #[test]
    fn calls_and_agents_show_in_the_order_they_happened() {
        let step = |id: &str, tool: &str, at: &str| AgentStep {
            id: id.into(),
            state: AgentStepState::Done,
            background: false,
            tool: tool.into(),
            subject: None,
            description: None,
            detail: None,
            output: None,
            edits: Vec::new(),
            file: None,
            at: format!("2026-01-01T00:{at}Z"),
            ended_at: None,
        };
        let message = |role, at: &str| ConversationMessage {
            role,
            text: "text".into(),
            timestamp: Some(format!("2026-01-01T00:{at}Z")),
            truncated: false,
            files: Vec::new(),
        };
        let agent = AgentSubagent {
            started_at: "2026-01-01T00:01:03Z".into(),
            ..serde_json::from_value(json!({
                "id": "a", "title": "Look", "finished": true, "startedAt": ""
            }))
            .unwrap()
        };
        let mut conversation = Conversation {
            status: Some(AgentStatus::Idle),
            read: true,
            messages: vec![
                message(ConversationRole::User, "01:00"),
                message(ConversationRole::Assistant, "01:10.5"),
            ],
            // Reported late, and one of the agent's own housekeeping.
            steps: vec![
                step("4", "Bash", "01:11"),
                step("2", "Bash", "01:04"),
                step("1", "Bash", "01:02"),
                step("3", "ToolSearch", "01:05"),
            ],
            subagents: vec![agent],
            ..Conversation::default()
        };
        let shown = |conversation: &Conversation| {
            let items = Timeline::default().update(conversation, 0).items;
            let ids = items.iter().map(|item| item["id"].as_str().unwrap());
            ids.map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(shown(&conversation), ["m0", "s1", "a1", "s1.1", "m1", "s2"]);
        // Nor does a call of the same instant come after a finished turn's end.
        conversation.steps[0].at = "2026-01-01T00:01:10.5Z".into();
        assert_eq!(shown(&conversation), ["m0", "s1", "a1", "s1.1", "m1"]);
        // A store that dates to the minute does not say that calls came after
        // the last reply.
        conversation.messages[1].timestamp = Some("2026-01-01T00:01:00Z".into());
        assert_eq!(shown(&conversation), ["m0", "s1", "m1", "a2"]);
    }

    #[test]
    fn the_last_line_says_what_runs_in_the_turn_and_beside_it() {
        let step = |id: &str, description: &str| AgentStep {
            id: id.into(),
            state: AgentStepState::Running,
            background: false,
            tool: "Bash".into(),
            subject: Some("npm test".into()),
            description: Some(description.into()),
            detail: None,
            output: None,
            edits: Vec::new(),
            file: None,
            at: "2026-01-01T00:00:00Z".into(),
            ended_at: None,
        };
        let work = |kind| AgentBackgroundWork {
            id: "b".into(),
            kind,
            title: "Serve".into(),
            started_at: "2026-01-01T00:00:01Z".into(),
        };
        let mut conversation = Conversation {
            steps: vec![step("1", "Lint"), step("2", "Test")],
            activity: Some(AgentWork::Tool {
                tool: "Bash".into(),
                subject: Some("npm test".into()),
            }),
            ..Conversation::default()
        };
        let line = now(&conversation, Some("working")).unwrap();
        assert_eq!(line["text"], "Bash · Test (+1)");
        assert_eq!(line["since"], "2026-01-01T00:00:00Z");

        conversation.activity = Some(AgentWork::Interrupted);
        conversation.background = vec![work(AgentBackgroundKind::Command)];
        assert_eq!(
            now(&conversation, None).unwrap()["text"],
            "Interrupted. Running in background · Serve"
        );
        conversation.activity = None;
        conversation
            .background
            .push(work(AgentBackgroundKind::Agent));
        let line = now(&conversation, None).unwrap();
        assert_eq!(line["text"], "1 agent and 1 command running in background");
        assert_eq!(line["since"], "2026-01-01T00:00:01Z");
        conversation.activity = Some(AgentWork::Asking {
            message: "Run it?".into(),
        });
        assert_eq!(now(&conversation, None).unwrap()["kind"], "asking");
    }
}
