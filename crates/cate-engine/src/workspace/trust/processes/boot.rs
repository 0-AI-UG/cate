//! Whether an agent CLI that just opened can take a prompt. Those that report
//! as they open are waited for: until then they may show a dialog. OpenCode
//! says nothing until its first prompt, so it counts as at its prompt once it
//! has been up for [`BOOT`] with Cate's code in it, which will report the
//! prompt, and reads input: a TUI still starting, or in a menu, hides the
//! cursor and loses what is typed.
use cate_model::{AgentActivity, AgentProvider, AgentStatus};
use cate_protocol::agent_rpc::AgentHooksIssue;
use std::time::{Duration, Instant};

const BOOT: Duration = Duration::from_secs(3);
/// An agent that reports as it opens but has not by then is not confirmed, and
/// the person is told: it may just have been slow.
const UNCONFIRMED: Duration = Duration::from_secs(15);

pub(super) struct Boot {
    started: Instant,
    /// The CLI reports nothing until its first prompt.
    silent: bool,
    /// Cate's code is in it.
    connected: bool,
    /// It read input once it had been up for [`BOOT`]. Kept: a TUI hides
    /// the cursor for a moment whenever it draws.
    input_shown: bool,
    /// When a silent CLI reported its session: the prompt's turn start follows.
    session_reported: Option<Instant>,
}

impl Boot {
    pub(super) fn new(provider: AgentProvider, connected: bool) -> Self {
        Self {
            started: Instant::now(),
            silent: !provider.definition().reports_at_launch,
            connected,
            input_shown: false,
            session_reported: None,
        }
    }

    pub(super) fn observe_input(&mut self, shown: bool, now: Instant) {
        self.input_shown |= shown && now.duration_since(self.started) >= BOOT;
    }

    pub(super) fn session_reported(&mut self, now: Instant) {
        self.session_reported = self.silent.then_some(now);
    }

    /// Any later report tells what the CLI does.
    pub(super) fn hook_reported(&mut self) {
        self.session_reported = None;
    }

    fn booted(&self) -> bool {
        self.silent && self.connected && self.input_shown
    }

    pub(super) fn can_receive_prompt(&self, activity: &AgentActivity, now: Instant) -> bool {
        match activity.status() {
            AgentStatus::Unknown => self.booted(),
            _ => {
                activity.can_receive_prompt()
                    && self
                        .session_reported
                        .is_none_or(|at| now.duration_since(at) >= BOOT)
            }
        }
    }

    /// Why no prompt goes out to an agent that reported nothing.
    pub(super) fn issue(&self, activity: &AgentActivity) -> Option<AgentHooksIssue> {
        if activity.status() != AgentStatus::Unknown {
            None
        } else if !self.connected {
            Some(AgentHooksIssue::Off)
        } else {
            // Something holds it, such as its folder trust dialog.
            (!self.silent && self.started.elapsed() >= UNCONFIRMED)
                .then_some(AgentHooksIssue::Unconfirmed)
        }
    }

    /// What every client shows. An agent with a prompt on its way works from
    /// the start, unless something holds the prompt back.
    pub(super) fn shown_status(&self, activity: &AgentActivity, prompts: bool) -> AgentStatus {
        match activity.status() {
            AgentStatus::Unknown if self.issue(activity).is_some() => AgentStatus::Unknown,
            AgentStatus::Unknown if self.booted() => AgentStatus::Idle,
            AgentStatus::Unknown if prompts => AgentStatus::Running,
            status => status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AgentHookEvent, AgentHookKind};

    fn observe(activity: &mut AgentActivity, provider: AgentProvider, kind: AgentHookKind) {
        let event = AgentHookEvent::bare(provider, kind, Some("session"));
        assert!(activity.observe_hook(event).is_some());
    }

    #[test]
    fn a_silent_agent_takes_a_prompt_once_up_and_reading_input() {
        let activity = AgentActivity::new(AgentProvider::OpenCode);
        let mut boot = Boot::new(AgentProvider::OpenCode, true);
        let start = boot.started;
        assert_eq!(boot.shown_status(&activity, true), AgentStatus::Running);
        assert_eq!(boot.shown_status(&activity, false), AgentStatus::Unknown);
        // A cursor shown while it still starts says nothing.
        boot.observe_input(true, start + BOOT - Duration::from_millis(1));
        assert!(!boot.can_receive_prompt(&activity, start + BOOT));
        boot.observe_input(true, start + BOOT);
        // It hides the cursor for a moment whenever it draws.
        boot.observe_input(false, start + BOOT);
        assert!(boot.can_receive_prompt(&activity, start + BOOT));
        assert_eq!(boot.shown_status(&activity, false), AgentStatus::Idle);
    }

    #[test]
    fn an_agent_that_reports_as_it_opens_is_waited_for_and_then_unconfirmed() {
        for provider in [
            AgentProvider::ClaudeCode,
            AgentProvider::Codex,
            AgentProvider::Pi,
        ] {
            let mut activity = AgentActivity::new(provider);
            let mut boot = Boot::new(provider, true);
            let later = boot.started + BOOT * 10;
            boot.observe_input(true, later);
            assert!(!boot.can_receive_prompt(&activity, later));
            assert_eq!(boot.issue(&activity), None);
            boot.started -= UNCONFIRMED;
            assert_eq!(boot.issue(&activity), Some(AgentHooksIssue::Unconfirmed));
            observe(&mut activity, provider, AgentHookKind::SessionStart);
            boot.session_reported(later);
            assert!(boot.can_receive_prompt(&activity, later));
            assert_eq!(boot.issue(&activity), None);
        }
    }

    #[test]
    fn a_session_a_silent_agent_reports_holds_the_next_prompt_for_its_turn_start() {
        let provider = AgentProvider::OpenCode;
        let mut activity = AgentActivity::new(provider);
        let mut boot = Boot::new(provider, true);
        observe(&mut activity, provider, AgentHookKind::SessionStart);
        let now = boot.started;
        boot.session_reported(now);
        assert!(!boot.can_receive_prompt(&activity, now));
        assert!(boot.can_receive_prompt(&activity, now + BOOT));
        boot.hook_reported();
        assert!(boot.can_receive_prompt(&activity, now));
    }

    #[test]
    fn an_agent_without_cates_code_says_so_and_takes_no_prompt() {
        for provider in [AgentProvider::Codex, AgentProvider::OpenCode] {
            let activity = AgentActivity::new(provider);
            let mut boot = Boot::new(provider, false);
            let later = boot.started + BOOT;
            boot.observe_input(true, later);
            assert_eq!(boot.issue(&activity), Some(AgentHooksIssue::Off));
            assert!(!boot.can_receive_prompt(&activity, later));
        }
    }
}
