use super::{
    AgentAsk, AgentAskContent, AgentBackgroundKind, AgentBackgroundWork, AgentDeclaredState,
    AgentHookEvent, AgentHookKind, AgentProvider, MAX_BACKGROUND_WORK, MAX_SUBAGENT_TITLE_CHARS,
    steps::{one_line, relative_subject, tool_name, tool_request, tool_subject},
    tool_uses::ended_tasks,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentStatus {
    /// The verified provider process is alive and no lifecycle hook has arrived.
    Unknown,
    Idle,
    Running,
    AwaitingApproval,
    Exited,
}

/// What a panel's agent does beyond its status, the same for every CLI. None
/// while it only thinks or waits for a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AgentWork {
    /// The call it has running.
    Tool {
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
    },
    Compacting,
    /// It, or an agent it started, waits for the person's answer.
    Asking {
        message: String,
    },
    /// How its last turn or compaction ended.
    Failed {
        message: String,
    },
    Interrupted,
}

/// The most of a failure's words kept.
pub const MAX_FAILURE_CHARS: usize = 300;
/// Calls of one turn kept while they run.
const MAX_RUNNING_TOOLS: usize = 32;
/// Sub-agents remembered as ended.
const MAX_ENDED_AGENTS: usize = 256;

impl AgentWork {
    pub fn valid(&self) -> bool {
        let line = |text: &str, max: usize| {
            !text.is_empty() && text.chars().count() <= max && !text.chars().any(char::is_control)
        };
        match self {
            Self::Tool { tool, subject } => {
                line(tool, super::steps::MAX_STEP_TOOL_CHARS)
                    && subject
                        .as_deref()
                        .is_none_or(|subject| line(subject, super::MAX_STEP_SUBJECT_CHARS))
            }
            Self::Failed { message } => line(message, MAX_FAILURE_CHARS),
            Self::Asking { message } => line(message, PERMISSION_DETAIL_CHARS),
            Self::Compacting | Self::Interrupted => true,
        }
    }
}

impl Tool {
    /// What it is, in a few words.
    fn title(&self) -> String {
        let title = self.description.as_ref().or(self.subject.as_ref());
        title
            .unwrap_or(&self.name)
            .chars()
            .take(MAX_SUBAGENT_TITLE_CHARS)
            .collect()
    }
}

/// Words from a CLI on one line, at most `max` characters.
fn shown(text: &str, max: usize) -> String {
    // A multi-line command reads as one line in a notification.
    let mut text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().count() > max {
        text = text.chars().take(max - 1).collect();
        text.push('…');
    }
    text
}

/// Legacy `PERMISSION_BODY_MAX`.
pub const PERMISSION_DETAIL_CHARS: usize = 120;

/// What an agent asks, as a person is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTold {
    pub detail: String,
    pub question: bool,
    /// On a question a typed reply answers: its id.
    pub ask_id: Option<String>,
    /// It works on without the answer.
    pub standing: bool,
}

/// What an interrupt would stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interruptible {
    Turn,
    /// A question the agent waits on, its own or a sub-agent's.
    Question,
}

/// Turn state for one verified provider process. The caller owns verification,
/// ordering of hook and terminal input events, and invalidation on process exit.
pub struct AgentActivity {
    provider: AgentProvider,
    status: AgentStatus,
    session_id: Option<String>,
    retired_session_id: Option<String>,
    active_turn: Option<String>,
    retired_turn: Option<String>,
    /// What is asked and not answered, the one on the screen first.
    asks: Vec<OpenAsk>,
    /// What it would go on with, at its prompt; until something else starts.
    offer: Option<OpenAsk>,
    /// What it asks while it works on, oldest first; until another turn starts.
    standing: Vec<OpenAsk>,
    /// What is asked now, as a notification says it.
    asked_text: Option<String>,
    /// Names what a CLI gives no id.
    next_ask: u64,
    completed_turns: u64,
    /// The running calls, oldest first, by the CLI's id.
    tools: Vec<Tool>,
    /// What calls left running, oldest first.
    background: Vec<Background>,
    /// Agents it started that ended.
    ended_agents: BTreeSet<String>,
    /// The agents that worked when the last turn ended, and those heard of
    /// since; `None` while the CLI never said.
    working_agents: Option<BTreeSet<String>>,
    /// Its context is being compacted: at work, also between turns.
    compacting: bool,
    /// The turn is a compaction the person asked for, and nothing else.
    only_compacts: bool,
    /// The turn failed or was interrupted: said before it ends, kept after.
    failure: Option<String>,
    interrupted: bool,
    /// Turns begun in this process, interrupted ones included.
    started_turns: u64,
    waiting_after_completion: bool,
    session_over: bool,
}

struct Tool {
    id: String,
    name: String,
    /// What it would ask to be allowed.
    request: Option<String>,
    subject: Option<String>,
    description: Option<String>,
}

/// Work beside the turn: a command, or an agent it started.
struct Background {
    id: String,
    /// The call that left it, when known.
    call: Option<String>,
    agent: bool,
    title: String,
    started_at: String,
}

/// Something the agent, or one it started, asks and nobody answered yet.
struct OpenAsk {
    /// The CLI's own id of it, when it has one.
    id: String,
    /// The tool call that asks, when it started already.
    call: Option<String>,
    text: Option<String>,
    /// What a client can answer.
    content: Option<AgentAskContent>,
    question: bool,
    /// The agent this one started that asks. Its question neither makes the
    /// turn run nor ends it.
    by: Option<String>,
}

impl OpenAsk {
    fn shown(&self) -> String {
        shown(
            self.text.as_deref().unwrap_or("Waiting for your approval."),
            PERMISSION_DETAIL_CHARS,
        )
    }
}

/// What an event that the turn runs on says about `ask`.
fn settles(event: &AgentHookEvent<'_>, ask: &OpenAsk) -> bool {
    if let Some(id) = event.ask_id {
        return ask.id == id;
    }
    let Some(tool) = event.tool else { return true };
    // Another call may start or end beside the one that asks.
    if let Some(call) = &ask.call {
        let one_by_one = !event.provider.definition().asks_at_once;
        return call == tool.id || (!tool.done && one_by_one);
    }
    !tool.done
}

impl AgentActivity {
    pub fn new(provider: AgentProvider) -> Self {
        Self {
            provider,
            status: AgentStatus::Unknown,
            session_id: None,
            retired_session_id: None,
            active_turn: None,
            retired_turn: None,
            asks: Vec::new(),
            offer: None,
            standing: Vec::new(),
            asked_text: None,
            next_ask: 0,
            completed_turns: 0,
            tools: Vec::new(),
            background: Vec::new(),
            ended_agents: BTreeSet::new(),
            working_agents: None,
            compacting: false,
            only_compacts: false,
            failure: None,
            interrupted: false,
            started_turns: 0,
            waiting_after_completion: false,
            session_over: false,
        }
    }

    pub fn provider(&self) -> AgentProvider {
        self.provider
    }

    pub fn status(&self) -> AgentStatus {
        match self.status {
            AgentStatus::Exited => AgentStatus::Exited,
            _ if self.waits() => AgentStatus::AwaitingApproval,
            AgentStatus::Unknown | AgentStatus::Idle if self.compacting => AgentStatus::Running,
            status => status,
        }
    }

    /// What it does, with paths as they are named inside `checkouts`.
    pub fn work(&self, checkouts: &[&str]) -> Option<AgentWork> {
        // The question is what the person sees, not what runs under it.
        if self.status() == AgentStatus::AwaitingApproval {
            let message = self.permission().unwrap_or("Waiting for your approval.");
            return Some(AgentWork::Asking {
                message: message.to_owned(),
            });
        }
        if self.compacting || self.only_compacts {
            return Some(AgentWork::Compacting);
        }
        if self.turn_active() {
            return self.tools.last().map(|tool| AgentWork::Tool {
                tool: tool.name.clone(),
                subject: tool
                    .subject
                    .as_deref()
                    .map(|subject| relative_subject(subject, checkouts)),
            });
        }
        let asking = |ask: &OpenAsk| AgentWork::Asking {
            message: ask.shown(),
        };
        if let Some(offer) = &self.offer {
            return Some(asking(offer));
        }
        if let Some(message) = &self.failure {
            return Some(AgentWork::Failed {
                message: message.clone(),
            });
        }
        if self.interrupted {
            return Some(AgentWork::Interrupted);
        }
        self.standing.first().map(asking)
    }

    /// The commands that run on in the background, oldest first.
    pub fn background_commands(&self) -> Vec<AgentBackgroundWork> {
        self.background
            .iter()
            .filter(|work| !work.agent)
            .map(|work| AgentBackgroundWork {
                id: work.id.clone(),
                kind: AgentBackgroundKind::Command,
                title: work.title.clone(),
                started_at: work.started_at.clone(),
            })
            .collect()
    }

    /// Whether agents it started run on beside its turn, as the CLI says.
    pub fn agents_run_on(&self) -> bool {
        self.background.iter().any(|work| work.agent)
    }

    /// The calls that run, each with whether it does so in the background.
    pub fn running_calls(&self) -> Vec<(String, bool)> {
        let left = self.background.iter().filter_map(|work| work.call.clone());
        self.tools
            .iter()
            .map(|tool| (tool.id.clone(), false))
            .chain(left.map(|call| (call, true)))
            .collect()
    }

    /// Whether an agent this one started is known to have ended. Its session
    /// store says the rest.
    pub fn subagent_ended(&self, id: &str) -> bool {
        self.status == AgentStatus::Exited
            || self.ended_agents.contains(id)
            || self
                .working_agents
                .as_ref()
                .is_some_and(|working| !working.contains(id))
    }

    /// The completion sequence while the agent is waiting after that turn.
    pub fn waiting_completion(&self) -> Option<u64> {
        (self.waiting_after_completion && self.status() == AgentStatus::Idle)
            .then_some(self.completed_turns)
    }

    /// What the agent awaiting approval asks to do (legacy `permissionBody`),
    /// at most `PERMISSION_DETAIL_CHARS` characters.
    pub fn permission(&self) -> Option<&str> {
        self.asked_text.as_deref().filter(|_| self.waits())
    }

    /// What a person is told it asks: what it waits for, else what it offers to
    /// go on with at its prompt, else the question it asked last while it works
    /// on.
    pub fn told(&self) -> Option<AgentTold> {
        // With its id only while a typed reply answers it.
        let reply = |told: &OpenAsk| {
            (self.ask())
                .filter(|ask| ask.id == told.id && ask.content.takes_reply())
                .map(|ask| ask.id)
        };
        if self.waits() {
            let question = (self.asks.first()).filter(|ask| !self.unclear() && ask.question);
            return Some(AgentTold {
                detail: self.permission()?.to_owned(),
                question: question.is_some(),
                ask_id: question.and_then(reply),
                standing: false,
            });
        }
        if self.status == AgentStatus::Exited {
            return None;
        }
        if let Some(detail) = self.offer() {
            return Some(AgentTold {
                detail,
                question: false,
                ask_id: None,
                standing: true,
            });
        }
        let asked = self.standing.last().filter(|ask| ask.question)?;
        Some(AgentTold {
            detail: asked.shown(),
            question: true,
            ask_id: reply(asked),
            standing: true,
        })
    }

    /// What the agent asks now that a client can answer for the person; none
    /// when nothing is asked or only the terminal can.
    pub fn ask(&self) -> Option<AgentAsk> {
        let open = self.open().filter(|_| self.asked_by().is_none())?;
        if self.unclear() {
            return None;
        }
        Some(AgentAsk {
            id: open.id.clone(),
            content: open.content.clone()?,
        })
    }

    /// The id of what waits for an answer now, whoever can give it.
    pub fn open_ask(&self) -> Option<&str> {
        self.open().map(|ask| ask.id.as_str())
    }

    /// What a person can answer now, what the agent waits for first.
    fn open(&self) -> Option<&OpenAsk> {
        if self.status == AgentStatus::Exited {
            return None;
        }
        let first = self.asks.first();
        first
            .or_else(|| self.offered())
            .or_else(|| self.standing.first())
    }

    fn offered(&self) -> Option<&OpenAsk> {
        (self.offer.as_ref()).filter(|_| !self.turn_active() && !self.compacting)
    }

    /// What it offers to go on with, at its prompt.
    pub fn offer(&self) -> Option<String> {
        self.offered().map(OpenAsk::shown)
    }

    /// What it asked last without waiting for the answer, and its id.
    pub fn standing(&self) -> Option<(&str, String)> {
        self.standing
            .last()
            .map(|ask| (ask.id.as_str(), ask.shown()))
    }

    /// Which turn of this process the agent is in or ended last, from 1.
    /// It names a turn whose hooks carry no turn ID.
    pub fn turn_ordinal(&self) -> u64 {
        self.started_turns
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// `None` while it is at its prompt, starts or only compacts.
    pub fn interruptible(&self) -> Option<Interruptible> {
        match self.status() {
            AgentStatus::Exited => None,
            AgentStatus::AwaitingApproval => Some(Interruptible::Question),
            _ => (self.turn_active() && !self.compacting && !self.only_compacts)
                .then_some(Interruptible::Turn),
        }
    }

    /// It would take what is typed as a prompt, at once or after its turn: it is
    /// up, and no question is open that the Enter would answer.
    pub fn takes_typing(&self) -> bool {
        !self.waits() && !matches!(self.status, AgentStatus::Unknown | AgentStatus::Exited)
    }

    /// What must have happened when the CLI declares `state` and its events
    /// left it otherwise; none when they agree. That it works says nothing
    /// about a turn: Claude Code says so too while only a command it left runs
    /// on.
    pub fn contradicts(&self, state: AgentDeclaredState) -> Option<AgentHookEvent<'static>> {
        use AgentDeclaredState as State;
        if self.status == AgentStatus::Exited {
            return None;
        }
        let event = |kind| Some(AgentHookEvent::bare(self.provider, kind, None));
        let own = self.asks.iter().any(|ask| ask.by.is_none());
        match state {
            State::Blocked if self.asks.is_empty() => event(AgentHookKind::PermissionWait),
            State::Working if own && self.asked_by().is_none() => event(AgentHookKind::TurnResume),
            State::Blocked | State::Working => None,
            _ if !self.turn_active() && !self.compacting && !own => None,
            _ => event(AgentHookKind::TurnEnd).map(|mut ended| {
                ended.interrupted = state == State::Idle;
                ended.error = (state == State::Error).then(|| "The request failed.".into());
                ended
            }),
        }
    }

    pub fn can_receive_prompt(&self) -> bool {
        self.status() == AgentStatus::Idle && !self.session_over
    }

    /// An approval wait is still within a turn, but only running work retains
    /// the runtime through the agent activity policy.
    pub fn is_running(&self) -> bool {
        self.status() == AgentStatus::Running
    }

    /// Apply one ordered hook. Returns whether the conversation projection
    /// needs a new generation, including resets that preserve the session ID.
    pub fn observe(&mut self, event: AgentHookEvent<'_>) -> bool {
        self.observe_hook(event) == Some(true)
    }

    /// Returns a reset flag for accepted events. Rejected hooks cannot update
    /// projections that share the provider lifecycle.
    pub fn observe_hook(&mut self, event: AgentHookEvent<'_>) -> Option<bool> {
        use AgentHookKind as Hook;
        use AgentStatus as Status;

        if event.provider != self.provider || self.status == Status::Exited {
            return None;
        }
        if let Some(state) = event.state {
            let mut said = self.contradicts(state)?;
            said.session_id = event.session_id;
            said.at = event.at;
            return self.observe_hook(said);
        }
        let beginning = matches!(event.kind, Hook::SessionStart | Hook::TurnStart);
        let different_session = self
            .session_id()
            .zip(event.session_id)
            .is_some_and(|(current, incoming)| current != incoming);
        let exact_session_end =
            event.kind == Hook::SessionEnd && self.provider == AgentProvider::ClaudeCode;
        if exact_session_end
            && (event.session_id.is_none_or(str::is_empty) || self.session_id() != event.session_id)
        {
            return None;
        }
        if self.session_over && !(event.kind == Hook::SessionStart && different_session) {
            return None;
        }
        if (different_session && !beginning)
            || (event.session_id.is_some()
                && event.session_id == self.retired_session_id.as_deref()
                && !event.conversation_reset)
        {
            return None;
        }
        if different_session || event.conversation_reset {
            self.waiting_after_completion = false;
            if different_session {
                self.retired_session_id =
                    std::mem::replace(&mut self.session_id, event.session_id.map(str::to_owned));
                self.retired_turn = None;
            } else if let Some(discarded) = self.active_turn.take() {
                self.retired_turn = Some(discarded);
            }
            self.active_turn = None;
            self.now_asks(Vec::new());
            self.clear_work();
            self.forget_background();
            self.status = Status::Idle;
        }
        if self.session_id.is_none() {
            self.session_id = event.session_id.map(str::to_owned);
        }

        // What a sub-agent says is no turn edge.
        if let Some(child) = event.subagent {
            self.note_subagent(&event, child);
            return Some(different_session || event.conversation_reset);
        }
        if event.kind != Hook::SessionStart
            && !event.conversation_reset
            && !self.accepts_turn(&event)
            // The CLI confirms the question of an agent that works on.
            && !(event.kind == Hook::PermissionWait && self.asked_by().is_some())
        {
            return self.ended_late(&event).then_some(false);
        }
        if event.kind == Hook::SessionStart {
            self.session_over = false;
        }
        // Opened again.
        if event.turn_id.is_some() && event.turn_id == self.retired_turn.as_deref() {
            self.retired_turn = None;
        }
        // What the turn does, ahead of the edge it may bring with it.
        match event.kind {
            // A CLI may say again that a running turn runs. Another turn: the
            // end of the last one never came.
            Hook::TurnStart
                if !self.turn_active()
                    || event
                        .turn_id
                        .zip(self.active_turn.as_deref())
                        .is_some_and(|(new, old)| new != old) =>
            {
                self.clear_work()
            }
            Hook::TurnResume | Hook::PermissionWait => {
                self.failure = None;
                self.interrupted = false;
            }
            _ => {}
        }
        self.note_work(&event);
        match event.kind {
            Hook::Activity => {
                if event.ask.is_some()
                    && let Some(id) = event.ask_id
                    && !self.standing.iter().any(|ask| ask.id == id)
                    && self.standing.len() < MAX_RUNNING_TOOLS
                {
                    let asked = self.asked(&event, None);
                    self.standing.push(asked);
                }
                if event.compacting == Some(false) && !self.turn_active() {
                    self.only_compacts = false;
                }
                if self.status == Status::Unknown {
                    self.status = Status::Idle;
                }
            }
            Hook::SessionStart if self.status == Status::Unknown => self.status = Status::Idle,
            Hook::SessionStart => {}
            Hook::SessionEnd | Hook::TurnEnd => {
                if event.kind == Hook::SessionEnd {
                    self.waiting_after_completion = false;
                    self.clear_work();
                    self.now_asks(Vec::new());
                    self.forget_background();
                    self.session_over = exact_session_end;
                } else {
                    // An interrupt and a compaction are silent: no work of
                    // the agent's finished.
                    // So is a denied permission, which already asked for
                    // the person.
                    let denied = self.waits() && self.asked_by().is_none();
                    let silent = event.silent || self.interrupted || self.only_compacts || denied;
                    self.settle(|ask| ask.by.is_none());
                    self.tools.clear();
                    self.compacting = false;
                    self.only_compacts = false;
                    self.offer = event.ask.is_some().then(|| self.asked(&event, None));
                    if !self.turn_active() {
                        // Ended all the same: what comes late of it is old.
                        if let Some(ended) = self
                            .active_turn
                            .take()
                            .or_else(|| event.turn_id.map(str::to_owned))
                        {
                            self.retired_turn = Some(ended);
                        }
                        self.status = Status::Idle;
                        return Some(different_session || event.conversation_reset);
                    }
                    self.waiting_after_completion = !silent;
                    if self.waiting_after_completion {
                        self.completed_turns = self.completed_turns.saturating_add(1);
                    }
                }
                if let Some(ended) = self
                    .active_turn
                    .take()
                    .or_else(|| event.turn_id.map(str::to_owned))
                {
                    self.retired_turn = Some(ended);
                }
                self.status = Status::Idle;
            }
            Hook::TurnStart => {
                let repeats = self.turn_active()
                    && (event.turn_id.is_some() && event.turn_id == self.active_turn.as_deref()
                        || event.turn_id.is_none() && self.provider == AgentProvider::OpenCode);
                if !repeats {
                    if let Some(previous) = self.active_turn.take() {
                        self.retired_turn = Some(previous);
                    }
                    self.active_turn = event.turn_id.map(str::to_owned);
                    self.started_turns = self.started_turns.saturating_add(1);
                    self.status = Status::Running;
                    self.settle(|ask| ask.by.is_none());
                }
            }
            Hook::TurnResume => {
                self.adopt_turn(event.turn_id);
                self.status = Status::Running;
                self.settle(|ask| ask.by.is_none() && settles(&event, ask));
                self.standing
                    .retain(|ask| Some(ask.id.as_str()) != event.ask_id);
            }
            Hook::PermissionWait => {
                if self.asked_by().is_none() {
                    self.adopt_turn(event.turn_id);
                    self.status = Status::Running;
                }
                self.note_ask(&event, None);
            }
        }
        if self.turn_active() {
            self.waiting_after_completion = false;
        }
        Some(different_session || event.conversation_reset)
    }

    pub fn process_exited(&mut self) {
        self.active_turn = None;
        self.now_asks(Vec::new());
        self.clear_work();
        self.session_id = None;
        self.retired_session_id = None;
        self.retired_turn = None;
        self.waiting_after_completion = false;
        self.session_over = false;
        self.forget_background();
        self.status = AgentStatus::Exited;
    }

    fn accepts_turn(&self, event: &AgentHookEvent<'_>) -> bool {
        if let Some(turn) = event.turn_id {
            // Only a tool that starts in an ended turn opens it again (a stop
            // hook of the person's sent the agent on), never after an
            // interrupt.
            let goes_on = event.kind == AgentHookKind::TurnResume
                && event.tool.is_some_and(|tool| !tool.done)
                && !self.interrupted;
            if self.retired_turn.as_deref() == Some(turn) && !goes_on {
                return false;
            }
            if event.kind != AgentHookKind::TurnStart
                && self
                    .active_turn
                    .as_deref()
                    .is_some_and(|current| current != turn)
            {
                return false;
            }
        }
        true
    }

    fn note_subagent(&mut self, event: &AgentHookEvent<'_>, child: super::AgentHookSubagent<'_>) {
        if child.done {
            self.agent_ended(child.id);
        } else if child.started {
            self.ended_agents.remove(child.id);
            if let Some(working) = &mut self.working_agents {
                working.insert(child.id.to_owned());
            }
            if child.runs_on {
                self.leave_running(Background {
                    id: child.id.to_owned(),
                    call: None,
                    agent: true,
                    title: "Agent".into(),
                    started_at: event.at.to_owned(),
                });
            }
        }
        if event.kind == AgentHookKind::PermissionWait {
            self.note_ask(event, Some(child.id));
        } else {
            // It goes on, or ended: its question was answered.
            self.settle(|ask| {
                ask.by.as_deref() == Some(child.id) && (child.done || settles(event, ask))
            });
        }
    }

    /// Whether it is the end of a command that seemed to run on after its turn,
    /// which ended with it: only the word of it came late.
    fn ended_late(&mut self, event: &AgentHookEvent<'_>) -> bool {
        let Some(call) = event
            .tool
            .filter(|call| call.done && call.background.is_none())
        else {
            return false;
        };
        let before = self.background.len();
        self.background
            .retain(|work| work.call.as_deref() != Some(call.id));
        self.background.len() < before
    }

    fn agent_ended(&mut self, id: &str) {
        if self.ended_agents.len() == MAX_ENDED_AGENTS {
            self.ended_agents.pop_first();
        }
        self.ended_agents.insert(id.to_owned());
        if let Some(working) = &mut self.working_agents {
            working.remove(id);
        }
        self.background.retain(|work| work.id != id);
    }

    /// The process, or its session, is gone and what it ran with it.
    fn forget_background(&mut self) {
        self.background.clear();
        self.ended_agents.clear();
        self.working_agents = None;
    }

    fn leave_running(&mut self, work: Background) {
        self.background.retain(|other| other.id != work.id);
        if self.background.len() == MAX_BACKGROUND_WORK {
            self.background.remove(0);
        }
        self.background.push(work);
    }

    /// A tool call that started or ended, and what it left running.
    fn note_tool(&mut self, call: super::AgentHookTool<'_>, at: &str) {
        let index = self.tools.iter().position(|tool| tool.id == call.id);
        let tool = Tool {
            id: call.id.to_owned(),
            name: tool_name(call.name),
            request: tool_request(call.name, call.input),
            subject: tool_subject(call.input),
            description: call.input["description"]
                .as_str()
                .and_then(|said| one_line(said, MAX_SUBAGENT_TITLE_CHARS)),
        };
        if !call.done {
            match index {
                Some(index) => self.tools[index] = tool,
                None => {
                    if self.tools.len() == MAX_RUNNING_TOOLS {
                        self.tools.remove(0);
                    }
                    self.tools.push(tool);
                }
            }
            return;
        }
        let tool = index.map_or(tool, |index| self.tools.remove(index));
        self.background
            .retain(|work| work.call.as_deref() != Some(call.id));
        if let Some((task, agent)) = call.background
            && !self.ended_agents.contains(task)
        {
            if agent && let Some(working) = &mut self.working_agents {
                working.insert(task.to_owned());
            }
            self.leave_running(Background {
                id: task.to_owned(),
                call: Some(tool.id.clone()),
                agent,
                title: tool.title(),
                started_at: at.to_owned(),
            });
        }
    }

    /// All that still runs as a turn ends, as the CLI lists it.
    fn note_background(&mut self, listed: &Value, at: &str) {
        let Some(listed) = listed.as_array() else {
            return;
        };
        let running: Vec<(&str, &Value)> = listed
            .iter()
            .filter(|task| task["status"].is_null() || task["status"] == "running")
            .filter_map(|task| Some((task["id"].as_str().filter(|id| !id.is_empty())?, task)))
            .collect();
        self.background
            .retain(|work| running.iter().any(|(id, _)| *id == work.id));
        let mut agents = BTreeSet::new();
        for (id, task) in running {
            let agent = task["type"] == "subagent";
            if agent {
                agents.insert(id.to_owned());
            }
            if !self.background.iter().any(|work| work.id == id) {
                let title = ["description", "command"]
                    .into_iter()
                    .filter_map(|field| task[field].as_str())
                    .find_map(|said| one_line(said, MAX_SUBAGENT_TITLE_CHARS))
                    .unwrap_or_else(|| if agent { "Agent" } else { "Bash" }.into());
                self.leave_running(Background {
                    id: id.to_owned(),
                    call: None,
                    agent,
                    title,
                    started_at: at.to_owned(),
                });
            }
        }
        self.settle(|ask| ask.by.as_ref().is_some_and(|by| !agents.contains(by)));
        self.working_agents = Some(agents);
    }

    fn adopt_turn(&mut self, turn: Option<&str>) {
        if self.active_turn.is_none() {
            self.active_turn = turn.map(str::to_owned);
        }
    }

    /// Its own turn runs, or asks: not a question of an agent it started.
    pub fn turn_runs(&self) -> bool {
        self.turn_active()
    }

    /// The turns begun and completed so far: another pair, another end.
    pub fn turns(&self) -> (u64, u64) {
        (self.started_turns, self.completed_turns)
    }

    /// At work or asking, a compaction between turns included.
    pub fn in_turn(&self) -> bool {
        matches!(
            self.status(),
            AgentStatus::Running | AgentStatus::AwaitingApproval
        )
    }

    fn turn_active(&self) -> bool {
        self.status == AgentStatus::Running
    }

    /// What a turn did and how it ended, forgotten as the next one starts.
    fn clear_work(&mut self) {
        self.tools.clear();
        self.compacting = false;
        self.only_compacts = false;
        self.failure = None;
        self.interrupted = false;
        self.offer = None;
        self.standing.clear();
    }

    fn note_work(&mut self, event: &AgentHookEvent<'_>) {
        if let Some(call) = event.tool {
            self.only_compacts = false;
            // It works on after what looked like the end.
            if !call.done && self.turn_active() {
                self.interrupted = false;
            }
            self.note_tool(call, event.at);
        }
        if event.commands_run_on {
            let commands: Vec<Background> = self
                .tools
                .iter()
                .filter(|tool| tool.name == "Bash")
                // One still asked for never ran.
                .filter(|tool| {
                    let asked = |ask: &OpenAsk| ask.call.as_deref() == Some(&tool.id);
                    !self.asks.iter().any(asked)
                })
                .map(|tool| Background {
                    id: tool.id.clone(),
                    call: Some(tool.id.clone()),
                    agent: false,
                    title: tool.title(),
                    started_at: event.at.to_owned(),
                })
                .collect();
            for command in commands {
                self.tools.retain(|tool| tool.id != command.id);
                self.leave_running(command);
            }
        }
        if let Some(listed) = event.background {
            self.note_background(listed, event.at);
        }
        if let Some(notification) = event.notification {
            for (task, ..) in ended_tasks(notification) {
                if self
                    .working_agents
                    .as_ref()
                    .is_some_and(|working| working.contains(task))
                {
                    self.agent_ended(task);
                } else {
                    self.background.retain(|work| work.id != task);
                }
            }
        }
        if event.compacting == Some(true) {
            // A new compaction: how what came before it ended is old news.
            self.failure = None;
            self.interrupted = false;
            self.waiting_after_completion = false;
            self.only_compacts |= !self.turn_active();
        }
        if let Some(compacting) = event.compacting {
            self.compacting = compacting;
        }
        if let Some(error) = &event.compaction_error
            && self.compacting
        {
            self.compacting = false;
            self.only_compacts = false;
            self.failure = Some(shown(error, MAX_FAILURE_CHARS));
        }
        if let Some(error) = &event.error {
            self.failure = Some(shown(error, MAX_FAILURE_CHARS));
        }
        self.interrupted |= event.interrupted;
    }

    fn waits(&self) -> bool {
        !self.asks.is_empty()
    }

    /// The agent this one started that asks, when it is not the turn.
    fn asked_by(&self) -> Option<&str> {
        self.asks.first()?.by.as_deref()
    }

    /// Which one is on the screen is not known when different agents ask.
    fn unclear(&self) -> bool {
        self.asks.iter().any(|ask| ask.by != self.asks[0].by)
    }

    /// What is asked from now on, the one on the screen first.
    fn now_asks(&mut self, asks: Vec<OpenAsk>) {
        self.asks = asks;
        self.asked_text = if self.unclear() {
            Some(format!(
                "{} requests wait for your approval.",
                self.asks.len()
            ))
        } else {
            let text = self.asks.first().and_then(|ask| ask.text.as_deref());
            text.map(|text| shown(text, PERMISSION_DETAIL_CHARS))
        };
    }

    /// Those `over` says are answered go; the next one is asked.
    fn settle(&mut self, over: impl Fn(&OpenAsk) -> bool) {
        let mut left = std::mem::take(&mut self.asks);
        left.retain(|ask| !over(ask));
        self.now_asks(left);
    }

    /// What `event` asks, `by` an agent this one started.
    fn asked(&mut self, event: &AgentHookEvent<'_>, by: Option<&str>) -> OpenAsk {
        let id = event.ask_id.map_or_else(
            || {
                self.next_ask = self.next_ask.wrapping_add(1);
                format!("cate-{}", self.next_ask)
            },
            str::to_owned,
        );
        OpenAsk {
            id,
            call: event.ask_call.map(str::to_owned),
            text: event.permission.clone(),
            content: event.ask.clone(),
            question: event.question,
            by: by.map(str::to_owned),
        }
    }

    /// Something is asked, `by` an agent this one started. Beside what the same
    /// agent asks already only when the CLI asks several at once: any other
    /// asks again, or the last answer was not seen.
    fn note_ask(&mut self, event: &AgentHookEvent<'_>, by: Option<&str>) {
        let at_once = self.provider.definition().asks_at_once;
        let mut asks = std::mem::take(&mut self.asks);
        asks.retain(|ask| ask.by.as_deref() != by || at_once);
        let mut ask = self.asked(event, by);
        if asks.len() < MAX_RUNNING_TOOLS && !asks.iter().any(|other| other.id == ask.id) {
            if ask.call.is_none() {
                // Of two calls alike each asks for itself.
                let asking = |tool: &&Tool| {
                    let taken = |other: &OpenAsk| other.call.as_deref() == Some(&tool.id);
                    tool.request.is_some() && tool.request == ask.text && !asks.iter().any(taken)
                };
                let tool = self.tools.iter().rfind(asking);
                ask.call = tool.map(|tool| tool.id.clone());
            }
            asks.push(ask);
        }
        self.now_asks(asks);
    }
}
