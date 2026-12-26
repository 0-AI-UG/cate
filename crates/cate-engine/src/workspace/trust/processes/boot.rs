//! Whether an agent CLI that just opened can take a prompt (legacy
//! `status.ts`). Claude Code and Pi report as they open and are waited for:
//! until then they may show a dialog. Codex and OpenCode send no hook until
//! their first prompt, so they count as at their prompt once they have been up
//! for [`BOOT`] with hooks that will report the prompt, and read input: a TUI
//! still starting, or in a menu, hides the cursor and loses what is typed.
use crate::terminal_sessions::{AgentHookTrust, CodexHookProbe, codex_hook_trust};
use cate_model::{AgentActivity, AgentProvider, AgentStatus};
use cate_protocol::agent_rpc::AgentHooksIssue;
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

const BOOT: Duration = Duration::from_secs(3);
/// How often a silent Codex is asked again whether it trusts Cate's hooks.
const RECHECK: Duration = Duration::from_secs(15);
/// The same while a prompt waits for the answer.
const PROMPT_RECHECK: Duration = Duration::from_secs(3);
/// After this many answers in a row that do not say, the person is told: one
/// may just have been slow.
const UNCONFIRMED_READS: u8 = 2;

pub(super) struct Boot {
    started: Instant,
    /// The CLI sends no hook until its first prompt.
    silent: bool,
    hooks: Hooks,
    /// It read input once it had been up for [`BOOT`]. Kept: a TUI hides
    /// the cursor for a moment whenever it draws.
    input_shown: bool,
    /// When a silent CLI reported its session: the prompt's turn start follows.
    session_reported: Option<Instant>,
}

enum Hooks {
    Off,
    /// It runs outside the checkout that has them.
    Outside,
    /// The CLI runs what is installed.
    Trusted,
    /// Codex runs them only once the person approved them.
    Asked {
        probe: Arc<CodexHookProbe>,
        trust: Option<AgentHookTrust>,
        unknown_reads: u8,
        /// When it was last asked; `None` before the first answer.
        answered: Option<Instant>,
        asking: bool,
    },
}

impl Boot {
    pub(super) fn new(
        provider: AgentProvider,
        installed: bool,
        codex: Option<Arc<CodexHookProbe>>,
    ) -> Self {
        Self {
            started: Instant::now(),
            silent: !provider.definition().reports_at_launch,
            hooks: match codex {
                _ if !installed => Hooks::Off,
                Some(probe) => Hooks::Asked {
                    probe,
                    trust: None,
                    unknown_reads: 0,
                    answered: None,
                    asking: false,
                },
                None => Hooks::Trusted,
            },
            input_shown: false,
            session_reported: None,
        }
    }

    /// An agent outside its terminal's checkout.
    pub(super) fn outside(provider: AgentProvider) -> Self {
        Self {
            hooks: Hooks::Outside,
            ..Self::new(provider, false, None)
        }
    }

    pub(super) fn observe_input(&mut self, shown: bool, now: Instant) {
        self.input_shown |= shown && now.duration_since(self.started) >= BOOT;
    }

    pub(super) fn session_reported(&mut self, now: Instant) {
        self.session_reported = self.silent.then_some(now);
    }

    /// Any later hook tells what the CLI does.
    pub(super) fn hook_reported(&mut self) {
        self.session_reported = None;
    }

    fn booted(&self) -> bool {
        let trusted = match &self.hooks {
            Hooks::Off | Hooks::Outside => false,
            Hooks::Trusted => true,
            Hooks::Asked { trust, .. } => *trust == Some(AgentHookTrust::Trusted),
        };
        self.silent && trusted && self.input_shown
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

    /// Why no prompt goes out to an agent no hook came from.
    pub(super) fn issue(&self, activity: &AgentActivity) -> Option<AgentHooksIssue> {
        if activity.status() != AgentStatus::Unknown {
            return None;
        }
        match &self.hooks {
            Hooks::Off => Some(AgentHooksIssue::Off),
            Hooks::Outside => Some(AgentHooksIssue::Outside),
            // One that reports as it opens and has not is held by something,
            // such as its folder trust dialog.
            Hooks::Trusted => (!self.silent && self.started.elapsed() >= RECHECK)
                .then_some(AgentHooksIssue::Unconfirmed),
            Hooks::Asked {
                trust: Some(AgentHookTrust::ApprovalRequired),
                ..
            } => Some(AgentHooksIssue::NeedsApproval),
            Hooks::Asked { unknown_reads, .. } => {
                (*unknown_reads >= UNCONFIRMED_READS).then_some(AgentHooksIssue::Unconfirmed)
            }
        }
    }

    /// What every client shows. An agent with a prompt on its way works from
    /// the start, unless its hooks hold the prompt back.
    pub(super) fn shown_status(&self, activity: &AgentActivity, prompts: bool) -> AgentStatus {
        match activity.status() {
            AgentStatus::Unknown if self.issue(activity).is_some() => AgentStatus::Unknown,
            AgentStatus::Unknown if self.booted() => AgentStatus::Idle,
            AgentStatus::Unknown if prompts => AgentStatus::Running,
            status => status,
        }
    }

    /// The Codex to ask now, never twice at once however slow it answers.
    fn ask(
        &mut self,
        activity: &AgentActivity,
        prompts: bool,
        now: Instant,
    ) -> Option<Arc<CodexHookProbe>> {
        let Hooks::Asked {
            probe,
            answered,
            asking,
            ..
        } = &mut self.hooks
        else {
            return None;
        };
        let recheck = if prompts { PROMPT_RECHECK } else { RECHECK };
        let due = activity.status() == AgentStatus::Unknown
            && !*asking
            && answered.is_none_or(|at| now.duration_since(at) >= recheck);
        due.then(|| {
            *asking = true;
            probe.clone()
        })
    }

    fn answered(&mut self, answer: AgentHookTrust, now: Instant) {
        if let Hooks::Asked {
            trust,
            unknown_reads,
            answered,
            asking,
            ..
        } = &mut self.hooks
        {
            *trust = Some(answer);
            *unknown_reads = match answer {
                AgentHookTrust::Unknown => unknown_reads.saturating_add(1),
                _ => 0,
            };
            *answered = Some(now);
            *asking = false;
        }
    }
}

impl super::TrustHandle {
    /// Asks the silent Codex agents whose answer is due whether they trust
    /// Cate's hooks. The CLI runs outside the worker.
    pub(super) fn ask_hook_trust(&self, state: &mut super::State) {
        let now = Instant::now();
        for (id, entry) in &mut state.processes.entries {
            let id = *id;
            if entry.child.is_none() || entry.stop.load(Ordering::Acquire) {
                continue;
            }
            let Some(agent) = &mut entry.agent else {
                continue;
            };
            let waiting = agent.prompts.pending();
            let Some(probe) = agent.boot.ask(&agent.activity, waiting, now) else {
                continue;
            };
            let handle = self.clone();
            self.spawn_until_stopped(async move {
                let answer = codex_hook_trust(&probe).await;
                let tell = move |inner: &super::Inner, state: &mut super::State| {
                    if let Some(agent) = state
                        .processes
                        .entries
                        .get_mut(&id)
                        .and_then(|entry| entry.agent.as_mut())
                    {
                        agent.boot.answered(answer, Instant::now());
                        inner.process_activity_changed(state);
                    }
                };
                while let Err(super::TrustError::Capacity) =
                    handle.process_work_with_capacity(true, tell).await
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::{AgentHookEvent, AgentHookKind};

    fn codex() -> Boot {
        let probe = CodexHookProbe {
            profile: crate::AgentLaunchProfile {
                executable: "/codex".into(),
                environment: Default::default(),
                hook_bridge: None,
            },
            cwd: "/workspace".into(),
            approvals: Default::default(),
        };
        Boot::new(AgentProvider::Codex, true, Some(Arc::new(probe)))
    }

    fn observe(activity: &mut AgentActivity, provider: AgentProvider, kind: AgentHookKind) {
        let event = AgentHookEvent {
            provider,
            kind,
            session_id: Some("session"),
            turn_id: None,
            conversation_reset: false,
            reopens_cleared_session: false,
            interrupted: false,
            permission: None,
        };
        assert!(activity.observe_hook(event, Default::default()).is_some());
    }

    fn ask(boot: &mut Boot, activity: &AgentActivity, prompts: bool, now: Instant) -> bool {
        boot.ask(activity, prompts, now).is_some()
    }

    #[test]
    fn a_silent_agent_takes_a_prompt_once_up_trusted_and_reading_input() {
        let activity = AgentActivity::new(AgentProvider::Codex);
        let mut boot = codex();
        let start = boot.started;
        assert_eq!(boot.shown_status(&activity, true), AgentStatus::Running);
        assert_eq!(boot.shown_status(&activity, false), AgentStatus::Unknown);
        assert!(ask(&mut boot, &activity, true, start));
        boot.answered(AgentHookTrust::Trusted, start);
        // A cursor shown while it still starts says nothing.
        boot.observe_input(true, start + BOOT - Duration::from_millis(1));
        assert!(!boot.can_receive_prompt(&activity, start + BOOT));
        boot.observe_input(false, start + BOOT);
        assert!(!boot.can_receive_prompt(&activity, start + BOOT));
        boot.observe_input(true, start + BOOT);
        // It hides the cursor for a moment whenever it draws.
        boot.observe_input(false, start + BOOT);
        assert!(boot.can_receive_prompt(&activity, start + BOOT));
        assert_eq!(boot.shown_status(&activity, false), AgentStatus::Idle);
    }

    #[test]
    fn an_agent_that_reports_as_it_opens_is_waited_for() {
        for provider in [AgentProvider::ClaudeCode, AgentProvider::Pi] {
            let mut activity = AgentActivity::new(provider);
            let mut boot = Boot::new(provider, true, None);
            let later = boot.started + BOOT * 10;
            boot.observe_input(true, later);
            assert!(!boot.can_receive_prompt(&activity, later));
            assert_eq!(boot.issue(&activity), None);
            observe(&mut activity, provider, AgentHookKind::SessionStart);
            boot.session_reported(later);
            assert!(boot.can_receive_prompt(&activity, later));
        }
    }

    #[test]
    fn a_session_a_silent_agent_reports_holds_the_next_prompt_for_its_turn_start() {
        let mut activity = AgentActivity::new(AgentProvider::OpenCode);
        let mut boot = Boot::new(AgentProvider::OpenCode, true, None);
        observe(
            &mut activity,
            AgentProvider::OpenCode,
            AgentHookKind::SessionStart,
        );
        let now = boot.started;
        boot.session_reported(now);
        assert!(!boot.can_receive_prompt(&activity, now));
        assert!(boot.can_receive_prompt(&activity, now + BOOT));
        boot.hook_reported();
        assert!(boot.can_receive_prompt(&activity, now));
    }

    #[test]
    fn codex_is_asked_again_sooner_while_a_prompt_waits_and_never_twice_at_once() {
        let activity = AgentActivity::new(AgentProvider::Codex);
        let mut boot = codex();
        let start = boot.started;
        assert!(ask(&mut boot, &activity, true, start));
        assert!(!ask(&mut boot, &activity, true, start + RECHECK));
        boot.answered(AgentHookTrust::ApprovalRequired, start);
        assert_eq!(boot.issue(&activity), Some(AgentHooksIssue::NeedsApproval));
        assert_eq!(boot.shown_status(&activity, true), AgentStatus::Unknown);
        assert!(!ask(&mut boot, &activity, false, start + PROMPT_RECHECK));
        assert!(ask(&mut boot, &activity, true, start + PROMPT_RECHECK));
        boot.answered(AgentHookTrust::Trusted, start);
        assert_eq!(boot.issue(&activity), None);
        assert!(ask(&mut boot, &activity, false, start + RECHECK));
    }

    #[test]
    fn hooks_codex_does_not_confirm_are_told_after_two_answers() {
        let mut activity = AgentActivity::new(AgentProvider::Codex);
        let mut boot = codex();
        let now = boot.started;
        boot.answered(AgentHookTrust::Unknown, now);
        assert_eq!(boot.issue(&activity), None);
        boot.answered(AgentHookTrust::Unknown, now);
        assert_eq!(boot.issue(&activity), Some(AgentHooksIssue::Unconfirmed));
        // Any hook proves that they run.
        observe(
            &mut activity,
            AgentProvider::Codex,
            AgentHookKind::TurnStart,
        );
        assert_eq!(boot.issue(&activity), None);
        assert!(!ask(&mut boot, &activity, true, now + RECHECK));
    }

    #[test]
    fn an_agent_without_cates_hooks_says_so_and_takes_no_prompt() {
        let activity = AgentActivity::new(AgentProvider::Codex);
        let mut boot = Boot::new(AgentProvider::Codex, false, None);
        let later = boot.started + BOOT;
        boot.observe_input(true, later);
        assert_eq!(boot.issue(&activity), Some(AgentHooksIssue::Off));
        assert!(!boot.can_receive_prompt(&activity, later));
    }

    #[test]
    fn a_cli_that_reports_as_it_opens_and_has_not_is_unconfirmed() {
        let activity = AgentActivity::new(AgentProvider::ClaudeCode);
        let mut boot = Boot::new(AgentProvider::ClaudeCode, true, None);
        assert_eq!(boot.issue(&activity), None);
        boot.started -= RECHECK;
        assert_eq!(boot.issue(&activity), Some(AgentHooksIssue::Unconfirmed));
    }
}
