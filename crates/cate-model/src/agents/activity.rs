use super::{AgentHookEvent, AgentHookKind, AgentProvider};
use serde::{Deserialize, Serialize};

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

/// Legacy `PERMISSION_BODY_MAX`.
pub const PERMISSION_DETAIL_CHARS: usize = 120;

enum SessionFence {
    DistinctStart,
    ClaudeClear,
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
    /// Turns begun in this process, interrupted ones included.
    started_turns: u64,
    waiting_after_completion: bool,
    session_fence: Option<SessionFence>,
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
            started_turns: 0,
            waiting_after_completion: false,
            session_fence: None,
        }
    }

    pub fn status(&self) -> AgentStatus {
        self.status
    }

    /// The completion sequence while the agent is waiting after that turn.
    pub fn waiting_completion(&self) -> Option<u64> {
        self.waiting_after_completion
            .then_some(self.completed_turns)
    }

    /// What the agent awaiting approval asks to do (legacy `permissionBody`),
    /// at most `PERMISSION_DETAIL_CHARS` characters.
    pub fn permission(&self) -> Option<&str> {
        self.permission
            .as_deref()
            .filter(|_| self.status == AgentStatus::AwaitingApproval)
    }

    /// Which turn of this process the agent is in or ended last, from 1.
    /// It names a turn whose hooks carry no turn ID.
    pub fn turn_ordinal(&self) -> u64 {
        self.started_turns
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn can_receive_prompt(&self) -> bool {
        self.status == AgentStatus::Idle && self.session_fence.is_none()
    }

    /// An approval wait is still within a turn, but only running work retains
    /// the runtime through the agent activity policy.
    pub fn is_running(&self) -> bool {
        self.status == AgentStatus::Running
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
        let beginning = matches!(event.kind, Hook::SessionStart | Hook::TurnStart);
        let different_session = self
            .session_id()
            .zip(event.session_id)
            .is_some_and(|(current, incoming)| current != incoming);
        let exact_session_end = event.kind == Hook::SessionEnd
            && matches!(
                self.provider,
                AgentProvider::Kiro | AgentProvider::ClaudeCode
            );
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
            self.status = Status::Idle;
        }
        if self.session_id.is_none() {
            self.session_id = event.session_id.map(str::to_owned);
        }

        if event.kind != Hook::SessionStart
            && !event.conversation_reset
            && !self.accepts_turn(event)
        {
            return None;
        }
        if self.provider == AgentProvider::Kiro
            && event.kind == Hook::TurnResume
            && event.turn_id.is_none()
            && self.waiting_after_completion
        {
            // The tool report can still capture an edit. Without a turn ID it
            // cannot reopen activity after Kiro has completed the turn.
            return Some(false);
        }
        if event.kind == Hook::SessionStart {
            self.session_fence = None;
        }
        match event.kind {
            Hook::SessionStart if self.status == Status::Unknown => self.status = Status::Idle,
            Hook::SessionStart => {}
            Hook::SessionEnd | Hook::TurnEnd => {
                if event.kind == Hook::SessionEnd {
                    self.waiting_after_completion = false;
                    if exact_session_end {
                        self.session_fence = Some(if event.conversation_reset {
                            SessionFence::ClaudeClear
                        } else {
                            SessionFence::DistinctStart
                        });
                    }
                } else if self.in_turn() {
                    self.waiting_after_completion = !event.interrupted;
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
                let repeats = self.in_turn()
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
                self.permission_check = true;
                self.note_permission(event.permission);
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
                self.note_permission(event.permission);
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
    }

    pub fn process_exited(&mut self) {
        self.clear_turn();
        self.session_id = None;
        self.retired_session_id = None;
        self.retired_turn = None;
        self.waiting_after_completion = false;
        self.session_fence = None;
        self.status = AgentStatus::Exited;
    }

    fn accepts_turn(&self, event: AgentHookEvent<'_>) -> bool {
        if let Some(turn) = event.turn_id {
            if self.retired_turn.as_deref() == Some(turn) {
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

    fn adopt_turn(&mut self, turn: Option<&str>) {
        if self.active_turn.is_none() {
            self.active_turn = turn.map(str::to_owned);
        }
    }

    pub fn in_turn(&self) -> bool {
        matches!(
            self.status,
            AgentStatus::Running | AgentStatus::AwaitingApproval
        )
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

    /// A new request names what it asks; a wait for the same request keeps
    /// the check's wording when it names nothing.
    fn note_permission(&mut self, permission: Option<&str>) {
        if let Some(text) = permission {
            // A multi-line command reads as one line in a notification.
            let mut text: String = text
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            if text.chars().count() > PERMISSION_DETAIL_CHARS {
                text = text.chars().take(PERMISSION_DETAIL_CHARS - 1).collect();
                text.push('…');
            }
            self.permission = Some(text);
        }
    }
}
