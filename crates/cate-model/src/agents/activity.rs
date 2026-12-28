use super::{
    AgentBackgroundKind, AgentBackgroundWork, AgentHookEvent, AgentHookKind, AgentProvider,
    MAX_BACKGROUND_WORK, MAX_SUBAGENT_TITLE_CHARS,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentApprovalMode {
    #[default]
    Unknown,
    Automatic,
    Manual,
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

enum SessionFence {
    DistinctStart,
    ClaudeClear,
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
    permission_check: bool,
    /// What the pending approval asks to do, when the CLI said.
    permission: Option<String>,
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
    session_fence: Option<SessionFence>,
    /// What an agent this one started asks the person.
    asked: Option<Asked>,
}

struct Tool {
    id: String,
    name: String,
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

/// A question of a sub-agent. It neither makes the turn run nor ends it.
struct Asked {
    by: String,
    /// A person answers it: confirmed, or a check of a CLI that says so.
    waits: bool,
    detail: Option<String>,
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
            permission_check: false,
            permission: None,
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
            session_fence: None,
            asked: None,
        }
    }

    pub fn provider(&self) -> AgentProvider {
        self.provider
    }

    pub fn status(&self) -> AgentStatus {
        match self.status {
            status
                if status != AgentStatus::Exited
                    && self.asked.as_ref().is_some_and(|asked| asked.waits) =>
            {
                AgentStatus::AwaitingApproval
            }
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
        if let Some(message) = &self.failure {
            return Some(AgentWork::Failed {
                message: message.clone(),
            });
        }
        self.interrupted.then_some(AgentWork::Interrupted)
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

    /// A call the CLI's record says ended, which no hook told.
    pub fn call_ended(&mut self, call: &str) {
        self.tools.retain(|tool| tool.id != call);
        self.background
            .retain(|work| work.call.as_deref() != Some(call));
    }

    /// The completion sequence while the agent is waiting after that turn.
    pub fn waiting_completion(&self) -> Option<u64> {
        self.waiting_after_completion
            .then_some(self.completed_turns)
    }

    /// What the agent awaiting approval asks to do (legacy `permissionBody`),
    /// at most `PERMISSION_DETAIL_CHARS` characters.
    pub fn permission(&self) -> Option<&str> {
        if self.status == AgentStatus::AwaitingApproval {
            return self.permission.as_deref();
        }
        let asked = self.asked.as_ref().filter(|asked| asked.waits)?;
        asked.detail.as_deref()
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

    pub fn can_receive_prompt(&self) -> bool {
        self.status() == AgentStatus::Idle && self.session_fence.is_none()
    }

    /// An approval wait is still within a turn, but only running work retains
    /// the runtime through the agent activity policy.
    pub fn is_running(&self) -> bool {
        self.status() == AgentStatus::Running
    }

    /// Apply one ordered hook. Returns whether the conversation projection
    /// needs a new generation, including resets that preserve the session ID.
    pub fn observe(&mut self, event: AgentHookEvent<'_>, approvals: AgentApprovalMode) -> bool {
        self.observe_hook(event, approvals) == Some(true)
    }

    /// Returns a reset flag for accepted events. Rejected hooks cannot update
    /// projections that share the provider lifecycle.
    pub fn observe_hook(
        &mut self,
        event: AgentHookEvent<'_>,
        approvals: AgentApprovalMode,
    ) -> Option<bool> {
        use AgentHookKind as Hook;
        use AgentStatus as Status;

        if event.provider != self.provider || self.status == Status::Exited {
            return None;
        }
        // Claude names a prompt entered as a turn ends after that turn: its
        // own has an id not known yet, and any end is its.
        let mut event = event;
        if self.provider == AgentProvider::ClaudeCode
            && event.kind == Hook::TurnStart
            && !self.turn_active()
            && event.turn_id.is_some()
            && event.turn_id == self.retired_turn.as_deref()
        {
            event.turn_id = None;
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
        if let Some(fence) = &self.session_fence
            && !(event.kind == Hook::SessionStart
                && (different_session
                    || (matches!(fence, SessionFence::ClaudeClear)
                        && event.reopens_cleared_session
                        && event.session_id == self.session_id())))
        {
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
            self.clear_turn();
            self.clear_work();
            self.asked = None;
            self.forget_background();
            self.status = Status::Idle;
        }
        if self.session_id.is_none() {
            self.session_id = event.session_id.map(str::to_owned);
        }

        // What a sub-agent says, and the CLI confirming its question, are
        // no turn edges.
        if let Some(child) = event.subagent {
            self.note_subagent(event, child, approvals);
            return Some(different_session || event.conversation_reset);
        }
        if event.kind == Hook::PermissionWait
            && let Some(asked) = &mut self.asked
        {
            asked.waits = true;
            if asked.detail.is_none() {
                asked.detail = event
                    .permission
                    .map(|text| shown(text, PERMISSION_DETAIL_CHARS));
            }
            return Some(different_session || event.conversation_reset);
        }
        if event.kind != Hook::SessionStart
            && !event.conversation_reset
            && !self.accepts_turn(event)
        {
            return None;
        }
        if event.kind == Hook::SessionStart {
            self.session_fence = None;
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
        self.note_work(event);
        match event.kind {
            Hook::Activity => {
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
                    self.asked = None;
                    self.forget_background();
                    if exact_session_end {
                        self.session_fence = Some(if event.conversation_reset {
                            SessionFence::ClaudeClear
                        } else {
                            SessionFence::DistinctStart
                        });
                    }
                } else {
                    // An interrupt and a compaction are silent: no work of
                    // the agent's finished.
                    let silent = event.silent || self.interrupted || self.only_compacts;
                    self.tools.clear();
                    self.compacting = false;
                    self.only_compacts = false;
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
                self.clear_turn();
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
                    self.resume();
                }
            }
            Hook::TurnResume => {
                self.adopt_turn(event.turn_id);
                self.resume();
            }
            Hook::PermissionCheck => {
                self.adopt_turn(event.turn_id);
                self.asked = None;
                self.permission_check = true;
                // A question already asked in its own words stays.
                let asked = self.status == Status::AwaitingApproval
                    && event.request.is_some_and(|(tool, _)| {
                        matches!(
                            tool,
                            "AskUserQuestion" | "ExitPlanMode" | "request_user_input"
                        )
                    });
                if !asked {
                    self.note_permission(event);
                }
                if self.status != Status::AwaitingApproval {
                    self.status = if self.provider == AgentProvider::Codex
                        && approvals == AgentApprovalMode::Manual
                    {
                        Status::AwaitingApproval
                    } else {
                        Status::Running
                    };
                }
            }
            Hook::PermissionWait => {
                self.adopt_turn(event.turn_id);
                // It may confirm a check, which said what for in the words of
                // the call; a repeated wait keeps what was said first.
                let said = self.permission.is_some()
                    && (self.permission_check || self.status == Status::AwaitingApproval);
                if !said {
                    self.note_permission(event);
                }
                self.status = Status::AwaitingApproval;
            }
        }
        if self.in_turn() {
            self.waiting_after_completion = false;
        }
        Some(different_session || event.conversation_reset)
    }

    /// An ordered PTY submission can resume a turn with pending approval.
    pub fn input_submitted(&mut self) {
        if self.permission_check || self.status == AgentStatus::AwaitingApproval {
            self.resume();
        }
        // The answer to a sub-agent's question leaves the turn as it was.
        if self.asked.as_ref().is_some_and(|asked| asked.waits) {
            self.asked = None;
        }
    }

    /// Esc or Ctrl-C alone ends a compaction no hook ends; a turn's interrupt
    /// has its own report, also when the CLI compacts in a turn.
    pub fn input_cancelled(&mut self) {
        if self.compacting && !self.turn_active() {
            self.compacting = false;
            self.only_compacts = false;
            self.interrupted = true;
        }
    }

    pub fn process_exited(&mut self) {
        self.clear_turn();
        self.clear_work();
        self.session_id = None;
        self.retired_session_id = None;
        self.retired_turn = None;
        self.waiting_after_completion = false;
        self.session_fence = None;
        self.asked = None;
        self.forget_background();
        self.status = AgentStatus::Exited;
    }

    fn accepts_turn(&self, event: AgentHookEvent<'_>) -> bool {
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

    fn note_subagent(
        &mut self,
        event: AgentHookEvent<'_>,
        child: super::AgentHookSubagent<'_>,
        approvals: AgentApprovalMode,
    ) {
        if child.done {
            self.agent_ended(child.id);
        } else if child.started {
            self.ended_agents.remove(child.id);
            if let Some(working) = &mut self.working_agents {
                working.insert(child.id.to_owned());
            }
        }
        if event.kind == AgentHookKind::PermissionCheck {
            // One question at a time is on the screen.
            if self.asked.is_none()
                && !self.permission_check
                && self.status != AgentStatus::AwaitingApproval
            {
                self.asked = Some(Asked {
                    by: child.id.to_owned(),
                    waits: self.provider == AgentProvider::Codex
                        && approvals == AgentApprovalMode::Manual,
                    detail: event
                        .request
                        .and_then(|(tool, input)| tool_request(tool, input))
                        .map(|text| shown(&text, PERMISSION_DETAIL_CHARS)),
                });
            }
        } else if self
            .asked
            .as_ref()
            .is_some_and(|asked| asked.by == child.id)
        {
            // It goes on, or ended: its question was answered.
            self.asked = None;
        }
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
        if self
            .asked
            .as_ref()
            .is_some_and(|asked| !agents.contains(&asked.by))
        {
            self.asked = None;
        }
        self.working_agents = Some(agents);
    }

    fn adopt_turn(&mut self, turn: Option<&str>) {
        if self.active_turn.is_none() {
            self.active_turn = turn.map(str::to_owned);
        }
    }

    /// At work or asking, a compaction between turns included.
    pub fn in_turn(&self) -> bool {
        matches!(
            self.status(),
            AgentStatus::Running | AgentStatus::AwaitingApproval
        )
    }

    fn turn_active(&self) -> bool {
        matches!(
            self.status,
            AgentStatus::Running | AgentStatus::AwaitingApproval
        )
    }

    /// What a turn did and how it ended, forgotten as the next one starts.
    fn clear_work(&mut self) {
        self.tools.clear();
        self.compacting = false;
        self.only_compacts = false;
        self.failure = None;
        self.interrupted = false;
    }

    fn note_work(&mut self, event: AgentHookEvent<'_>) {
        if let Some(call) = event.tool {
            self.only_compacts = false;
            self.note_tool(call, event.at);
        }
        if event.commands_run_on {
            let commands: Vec<Background> = self
                .tools
                .iter()
                .filter(|tool| tool.name == "Bash")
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
        if let Some(error) = event.compaction_error
            && self.compacting
        {
            self.compacting = false;
            self.only_compacts = false;
            self.failure = Some(shown(error, MAX_FAILURE_CHARS));
        }
        if let Some(error) = event.error {
            self.failure = Some(shown(error, MAX_FAILURE_CHARS));
        }
        self.interrupted |= event.interrupted;
    }

    fn clear_turn(&mut self) {
        self.active_turn = None;
        self.permission_check = false;
        self.permission = None;
    }

    fn resume(&mut self) {
        self.status = AgentStatus::Running;
        self.permission_check = false;
        self.permission = None;
    }

    /// What a permission check or wait asks, in the CLI's words or the
    /// call's.
    fn note_permission(&mut self, event: AgentHookEvent<'_>) {
        let text = event.permission.map(str::to_owned).or_else(|| {
            event
                .request
                .and_then(|(tool, input)| tool_request(tool, input))
        });
        if let Some(text) = text {
            self.permission = Some(shown(&text, PERMISSION_DETAIL_CHARS));
        }
    }
}
