use std::{error::Error, fmt, time::Duration};

const FIRST_DELAY_MS: u64 = 250;
const MAX_DELAY_MS: u64 = 30_000;
const STABLE: Duration = Duration::from_secs(30);
const HINT_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionAttempt(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionFailure {
    Unavailable,
    Timeout,
    Denied,
    Incompatible,
    Protocol,
    Storage,
    Configuration,
    ResourceLimit,
}
impl ConnectionFailure {
    pub fn retryable(self) -> bool {
        matches!(self, Self::Unavailable | Self::Timeout)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectState {
    Waiting { retry_at: Duration },
    Connecting { attempt: ConnectionAttempt },
    Synchronizing { attempt: ConnectionAttempt },
    Live { attempt: ConnectionAttempt },
    Blocked { reason: ConnectionFailure },
    Stopped,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectAction {
    None,
    Dial(ConnectionAttempt),
    Stable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectError {
    ClockRegression,
    AttemptIdExhausted,
}
impl fmt::Display for ReconnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for ReconnectError {}

/// Pure retry state; all time and jitter are supplied by the shell. It never
/// dials or launches a runtime. An unreachable runtime is tried again for as
/// long as the workspace stays open; only a failure another try cannot change
/// stops it. A verified document snapshot, not a handshake,
/// establishes readiness. Persistent stop reasons remain a shell storage port.
pub struct ReconnectController {
    state: ReconnectState,
    next: u64,
    failures: u8,
    last_time: Duration,
    stable_at: Option<Duration>,
    last_hint: Option<Duration>,
}
impl Default for ReconnectController {
    fn default() -> Self {
        Self::new()
    }
}
impl ReconnectController {
    pub fn new() -> Self {
        Self {
            state: ReconnectState::Stopped,
            next: 0,
            failures: 0,
            last_time: Duration::ZERO,
            stable_at: None,
            last_hint: None,
        }
    }
    pub fn state(&self) -> ReconnectState {
        self.state
    }
    pub fn failures(&self) -> u8 {
        self.failures
    }
    pub fn current_attempt(&self) -> Option<ConnectionAttempt> {
        match self.state {
            ReconnectState::Connecting { attempt }
            | ReconnectState::Synchronizing { attempt }
            | ReconnectState::Live { attempt } => Some(attempt),
            _ => None,
        }
    }
    fn observe(&mut self, now: Duration) -> Result<(), ReconnectError> {
        if now < self.last_time {
            return Err(ReconnectError::ClockRegression);
        }
        self.last_time = now;
        Ok(())
    }
    /// Explicit open/retry intent. Invalidate the old attempt without reusing
    /// its ID; native owners must dispose that attempt's sockets/futures.
    pub fn start(&mut self, now: Duration) -> Result<(), ReconnectError> {
        self.observe(now)?;
        self.failures = 0;
        self.stable_at = None;
        self.last_hint = None;
        self.state = ReconnectState::Waiting { retry_at: now };
        Ok(())
    }
    pub fn stop(&mut self) {
        self.state = ReconnectState::Stopped;
        self.stable_at = None;
    }
    pub fn next_wake(&self) -> Option<Duration> {
        match self.state {
            ReconnectState::Waiting { retry_at } => Some(retry_at),
            ReconnectState::Live { .. } => self.stable_at,
            _ => None,
        }
    }
    pub fn tick(&mut self, now: Duration) -> Result<ReconnectAction, ReconnectError> {
        self.observe(now)?;
        if let ReconnectState::Waiting { retry_at } = self.state
            && now >= retry_at
        {
            let Some(next) = self.next.checked_add(1) else {
                self.state = ReconnectState::Blocked {
                    reason: ConnectionFailure::Configuration,
                };
                return Err(ReconnectError::AttemptIdExhausted);
            };
            self.next = next;
            let attempt = ConnectionAttempt(next);
            self.state = ReconnectState::Connecting { attempt };
            return Ok(ReconnectAction::Dial(attempt));
        }
        if self.reset_stable(now) {
            return Ok(ReconnectAction::Stable);
        }
        Ok(ReconnectAction::None)
    }
    fn reset_stable(&mut self, now: Duration) -> bool {
        if matches!(self.state, ReconnectState::Live { .. })
            && self.stable_at.is_some_and(|at| now >= at)
        {
            self.failures = 0;
            self.stable_at = None;
            return true;
        }
        false
    }
    /// Also used when a live transport needs a new document snapshot.
    pub fn synchronizing(&mut self, attempt: ConnectionAttempt) -> bool {
        if self.current_attempt() != Some(attempt) {
            return false;
        }
        self.state = ReconnectState::Synchronizing { attempt };
        self.stable_at = None;
        true
    }
    pub fn ready(
        &mut self,
        attempt: ConnectionAttempt,
        now: Duration,
    ) -> Result<bool, ReconnectError> {
        if self.state != (ReconnectState::Synchronizing { attempt }) {
            return Ok(false);
        }
        self.observe(now)?;
        self.state = ReconnectState::Live { attempt };
        self.stable_at = Some(now.saturating_add(STABLE));
        Ok(true)
    }
    pub fn failed(
        &mut self,
        attempt: ConnectionAttempt,
        now: Duration,
        reason: ConnectionFailure,
        jitter: u16,
    ) -> Result<bool, ReconnectError> {
        if self.current_attempt() != Some(attempt) {
            return Ok(false);
        }
        self.observe(now)?;
        self.reset_stable(now);
        self.stable_at = None;
        if !reason.retryable() {
            self.state = ReconnectState::Blocked { reason };
        } else {
            let base = (FIRST_DELAY_MS << self.failures.min(7)).min(MAX_DELAY_MS);
            self.failures = self.failures.saturating_add(1);
            let spread = base / 5;
            let delay = (base - spread + 2 * spread * u64::from(jitter) / u64::from(u16::MAX))
                .min(MAX_DELAY_MS);
            self.state = ReconnectState::Waiting {
                retry_at: now.saturating_add(Duration::from_millis(delay)),
            };
        }
        Ok(true)
    }
    /// The device woke or its network changed: a waiting retry is due now and
    /// the backoff starts over, also for a dial under way, which may still aim
    /// at the old network. A deliberate stop and a permanent failure stay. The
    /// shell checks a live connection itself.
    pub fn wake(&mut self, now: Duration) -> Result<bool, ReconnectError> {
        self.observe(now)?;
        if self
            .last_hint
            .is_some_and(|at| now.saturating_sub(at) < HINT_INTERVAL)
        {
            return Ok(false);
        }
        match self.state {
            ReconnectState::Waiting { .. } => {
                self.state = ReconnectState::Waiting { retry_at: now };
            }
            ReconnectState::Connecting { .. } | ReconnectState::Synchronizing { .. } => {
                self.failures = 0;
                return Ok(false);
            }
            _ => return Ok(false),
        }
        self.failures = 0;
        self.last_hint = Some(now);
        Ok(true)
    }
}
