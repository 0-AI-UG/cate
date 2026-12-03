use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    trust_rpc::{self as rpc, TrustChange, TrustHealth, TrustSnapshot},
};
use std::{collections::BTreeMap, error::Error, fmt, time::Duration};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustAttachment(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustState {
    Disconnected,
    Synchronizing,
    AwaitingDecision,
    Changing,
    Untrusted,
    Trusted,
    Blocked,
    Stopped,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustConnectionIssue {
    NotEnabled,
    NotReady,
    Busy,
    IdExhausted,
    MalformedReply,
    DeadlineExceeded,
    Remote(RpcError),
}
impl fmt::Display for TrustConnectionIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for TrustConnectionIssue {}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustDecisionFailure {
    Remote(RpcError),
    Disconnected,
    Deadline,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustDecisionResult {
    pub attachment: TrustAttachment,
    pub requested: bool,
    pub result: Result<TrustSnapshot, TrustDecisionFailure>,
}
pub struct TrustOutbound {
    pub connection: TrustAttachment,
    pub message: Message,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustRetry {
    pub connection: TrustAttachment,
    pub delay: Duration,
    token: u64,
}
struct Retry {
    effect: TrustRetry,
    taken: bool,
}
#[derive(Clone)]
enum Pending {
    Snapshot,
    Poll(rpc::TrustPoll),
    Change,
}
#[derive(Default)]
struct Failures {
    timeouts: u8,
    capacity: u8,
}
struct Choice {
    request: TrustChange,
    base: TrustSnapshot,
    failures: Failures,
}
/// Pure observed trust and explicit decision ownership. Snapshots are not
/// execution permits. Intent is neither rebased nor replayed after reconnect.
#[derive(Default)]
pub struct TrustConnection {
    generation: u64,
    attachment: Option<TrustAttachment>,
    snapshot: Option<TrustSnapshot>,
    epoch: Option<cate_model::EpochId>,
    need_snapshot: bool,
    next_rpc: u64,
    next_retry: u64,
    pending: BTreeMap<u64, Pending>,
    cancellations: Vec<u64>,
    choice: Option<Choice>,
    observation: Failures,
    retry: Option<Retry>,
    issue: Option<TrustConnectionIssue>,
    result: Option<TrustDecisionResult>,
}
impl TrustConnection {
    pub fn snapshot(&self) -> Option<&TrustSnapshot> {
        self.snapshot.as_ref()
    }
    pub fn issue(&self) -> Option<&TrustConnectionIssue> {
        self.issue.as_ref()
    }
    pub fn state(&self) -> TrustState {
        if self.attachment.is_none() {
            return TrustState::Disconnected;
        }
        if self.issue.is_some() {
            return TrustState::Blocked;
        }
        if let Some(snapshot) = &self.snapshot {
            match snapshot.health {
                TrustHealth::Blocked => return TrustState::Blocked,
                TrustHealth::Stopped => return TrustState::Stopped,
                _ => {}
            }
        }
        if self.choice.is_some() {
            return TrustState::Changing;
        }
        match self.snapshot.as_ref() {
            None => TrustState::Synchronizing,
            Some(snapshot) => match snapshot.health {
                TrustHealth::Changing => TrustState::Changing,
                TrustHealth::Blocked => TrustState::Blocked,
                TrustHealth::Stopped => TrustState::Stopped,
                TrustHealth::Ready if !snapshot.decided => TrustState::AwaitingDecision,
                TrustHealth::Ready if snapshot.trusted => TrustState::Trusted,
                TrustHealth::Ready => TrustState::Untrusted,
            },
        }
    }
    pub fn resolved(&self) -> bool {
        matches!(self.state(), TrustState::Trusted | TrustState::Untrusted)
    }
    pub fn take_result(&mut self) -> Option<TrustDecisionResult> {
        self.result.take()
    }
    pub fn attach(&mut self) -> Result<TrustAttachment, TrustConnectionIssue> {
        if let Some(previous) = self.attachment {
            self.connection_lost(previous);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(TrustConnectionIssue::IdExhausted)?;
        let attachment = TrustAttachment(self.generation);
        self.attachment = Some(attachment);
        self.next_rpc = 0;
        self.epoch = None;
        self.need_snapshot = true;
        self.observation = Failures::default();
        self.issue = None;
        Ok(attachment)
    }
    pub fn connection_lost(&mut self, attachment: TrustAttachment) {
        if self.attachment != Some(attachment) {
            return;
        }
        if let Some(choice) = self.choice.take() {
            self.result = Some(TrustDecisionResult {
                attachment,
                requested: choice.request.trusted,
                result: Err(TrustDecisionFailure::Disconnected),
            });
        }
        if self
            .result
            .as_ref()
            .is_some_and(|result| result.result.is_ok())
        {
            self.result = None;
        }
        self.attachment = None;
        self.snapshot = None;
        self.epoch = None;
        self.pending.clear();
        self.cancellations.clear();
        self.retry = None;
        self.need_snapshot = false;
        self.issue = None;
    }
    pub fn decide(&mut self, trusted: bool) -> Result<(), TrustConnectionIssue> {
        if self.choice.is_some() {
            return Err(TrustConnectionIssue::Busy);
        }
        if !matches!(
            self.state(),
            TrustState::AwaitingDecision | TrustState::Trusted | TrustState::Untrusted
        ) {
            return Err(TrustConnectionIssue::NotReady);
        }
        let base = self
            .snapshot
            .as_ref()
            .expect("ready trust snapshot")
            .clone();
        self.choice = Some(Choice {
            request: TrustChange {
                expected: base.cursor.clone(),
                trusted,
            },
            base,
            failures: Failures::default(),
        });
        self.result = None;
        Ok(())
    }
    fn retire_observation(&mut self) {
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(id, kind)| (!matches!(kind, Pending::Change)).then_some(*id))
            .collect();
        for id in ids {
            self.pending.remove(&id);
            self.cancellations.push(id);
        }
    }
    pub fn refresh(&mut self) {
        if self.attachment.is_some() {
            self.retire_observation();
            self.snapshot = None;
            self.need_snapshot = true;
            self.issue = None;
            self.observation = Failures::default();
            self.retry = None;
        }
    }
    fn request<M: RpcMethod>(
        &mut self,
        params: &M::Params,
        kind: Pending,
    ) -> Result<Message, TrustConnectionIssue> {
        let id = self
            .next_rpc
            .checked_add(1)
            .ok_or(TrustConnectionIssue::IdExhausted)?;
        let message = M::request(id, params).map_err(|_| TrustConnectionIssue::MalformedReply)?;
        self.next_rpc = id;
        self.pending.insert(id, kind);
        Ok(message)
    }
    pub fn take_requests(&mut self) -> Result<Vec<TrustOutbound>, TrustConnectionIssue> {
        let Some(connection) = self.attachment else {
            return Ok(vec![]);
        };
        let mut messages: Vec<_> = self
            .cancellations
            .drain(..)
            .map(|id| Message::Cancel { id })
            .collect();
        if self.retry.is_none()
            && self.issue.is_none()
            && !matches!(self.state(), TrustState::Blocked | TrustState::Stopped)
        {
            if !self
                .pending
                .values()
                .any(|pending| !matches!(pending, Pending::Change))
            {
                if self.need_snapshot {
                    messages.push(self.request::<rpc::Snapshot>(&(), Pending::Snapshot)?);
                } else if let Some(snapshot) = &self.snapshot {
                    let params = rpc::TrustPoll {
                        after: Some(snapshot.cursor.clone()),
                    };
                    messages
                        .push(self.request::<rpc::Poll>(&params, Pending::Poll(params.clone()))?);
                }
            }
            if !self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::Change))
                && let Some(choice) = &self.choice
            {
                let request = choice.request.clone();
                messages.push(self.request::<rpc::Change>(&request, Pending::Change)?);
            }
        }
        Ok(messages
            .into_iter()
            .map(|message| TrustOutbound {
                connection,
                message,
            })
            .collect())
    }
    fn delay(&mut self, kind: &Pending, capacity: bool) -> Result<(), TrustConnectionIssue> {
        let failures = if matches!(kind, Pending::Change) {
            &mut self.choice.as_mut().expect("pending choice").failures
        } else {
            &mut self.observation
        };
        let count = if capacity {
            failures.capacity += 1;
            failures.capacity
        } else {
            failures.timeouts += 1;
            failures.timeouts
        };
        if count >= if capacity { 8 } else { 3 } {
            if matches!(kind, Pending::Change) {
                self.finish(Err(TrustDecisionFailure::Deadline));
            }
            return Err(TrustConnectionIssue::DeadlineExceeded);
        }
        let delay = Duration::from_millis(if capacity { 100u64 << (count - 1) } else { 100 });
        let delay = self
            .retry
            .as_ref()
            .map_or(delay, |retry| retry.effect.delay.max(delay));
        self.next_retry = self
            .next_retry
            .checked_add(1)
            .ok_or(TrustConnectionIssue::IdExhausted)?;
        self.retry = Some(Retry {
            effect: TrustRetry {
                connection: self.attachment.expect("attached retry"),
                delay,
                token: self.next_retry,
            },
            taken: false,
        });
        Ok(())
    }
    pub fn take_retry(&mut self) -> Option<TrustRetry> {
        let retry = self.retry.as_mut()?;
        if retry.taken {
            return None;
        }
        retry.taken = true;
        Some(retry.effect)
    }
    pub fn is_retry_current(&self, retry: TrustRetry) -> bool {
        self.retry
            .as_ref()
            .is_some_and(|current| current.effect == retry)
            && self.attachment == Some(retry.connection)
    }
    pub fn retry_ready(&mut self, retry: TrustRetry) {
        if self.is_retry_current(retry) {
            self.retry = None;
        }
    }
    pub fn request_expired(
        &mut self,
        attachment: TrustAttachment,
        id: u64,
    ) -> Result<(), TrustConnectionIssue> {
        if self.attachment == Some(attachment)
            && let Some(kind) = self.pending.remove(&id)
        {
            self.cancellations.push(id);
            self.delay(&kind, false)?;
        }
        Ok(())
    }
    fn install(&mut self, snapshot: TrustSnapshot) -> Result<(), TrustConnectionIssue> {
        if self
            .epoch
            .as_ref()
            .is_some_and(|epoch| *epoch != snapshot.cursor.epoch)
        {
            return Err(TrustConnectionIssue::MalformedReply);
        }
        if !snapshot.valid()
            || self
                .choice
                .as_ref()
                .is_some_and(|choice| choice.request.expected.epoch != snapshot.cursor.epoch)
        {
            return Err(TrustConnectionIssue::MalformedReply);
        }
        if let Some(current) = &self.snapshot {
            if current.cursor.epoch != snapshot.cursor.epoch {
                return Err(TrustConnectionIssue::MalformedReply);
            }
            if snapshot.cursor.revision < current.cursor.revision {
                return Ok(());
            }
            if snapshot.cursor.revision == current.cursor.revision && snapshot != *current {
                return Err(TrustConnectionIssue::MalformedReply);
            }
        }
        self.epoch = Some(snapshot.cursor.epoch.clone());
        self.snapshot = Some(snapshot);
        Ok(())
    }
    fn finish(&mut self, result: Result<TrustSnapshot, TrustDecisionFailure>) {
        let choice = self.choice.take().expect("pending choice");
        self.result = Some(TrustDecisionResult {
            attachment: self.attachment.expect("choice attachment"),
            requested: choice.request.trusted,
            result,
        });
    }
    fn terminal(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if !matches!(snapshot.health, TrustHealth::Blocked | TrustHealth::Stopped) {
            return;
        }
        self.retry = None;
        if self.choice.is_some() {
            let code = if snapshot.health == TrustHealth::Stopped {
                RpcErrorCode::Gone
            } else {
                RpcErrorCode::Internal
            };
            let ids: Vec<_> = self
                .pending
                .iter()
                .filter_map(|(id, kind)| matches!(kind, Pending::Change).then_some(*id))
                .collect();
            for id in ids {
                self.pending.remove(&id);
                self.cancellations.push(id);
            }
            self.finish(Err(TrustDecisionFailure::Remote(RpcError {
                code,
                message: "trust authority unavailable".into(),
            })));
        }
    }
    pub fn receive(
        &mut self,
        attachment: TrustAttachment,
        message: Message,
    ) -> Result<(), TrustConnectionIssue> {
        if self.attachment != Some(attachment) {
            return Ok(());
        }
        let Message::Response { id, reply } = message else {
            return Err(TrustConnectionIssue::MalformedReply);
        };
        let Some(kind) = self.pending.remove(&id) else {
            return if id > 0 && id <= self.next_rpc {
                Ok(())
            } else {
                Err(TrustConnectionIssue::MalformedReply)
            };
        };
        let value = match reply {
            Reply::Error(error)
                if matches!(
                    error.code,
                    RpcErrorCode::Cancelled | RpcErrorCode::DeadlineExceeded
                ) =>
            {
                return self.delay(&kind, false);
            }
            Reply::Error(error)
                if error.code == RpcErrorCode::ResourceExhausted
                    || (matches!(kind, Pending::Poll(_))
                        && error.code == RpcErrorCode::Conflict) =>
            {
                return self.delay(&kind, true);
            }
            Reply::Error(error) => {
                if matches!(kind, Pending::Change) {
                    self.finish(Err(TrustDecisionFailure::Remote(error)));
                    self.refresh();
                } else {
                    self.issue = Some(TrustConnectionIssue::Remote(error));
                    self.snapshot = None;
                    self.retire_observation();
                }
                return Ok(());
            }
            Reply::Ok(value) => value,
        };
        let snapshot = rpc::Snapshot::decode_output(value)
            .map_err(|_| TrustConnectionIssue::MalformedReply)?;
        match kind {
            Pending::Change => {
                let choice = self.choice.as_ref().expect("pending choice");
                let valid = snapshot.valid()
                    && snapshot.health == TrustHealth::Ready
                    && snapshot.decided
                    && snapshot.trusted == choice.request.trusted
                    && snapshot.cursor.epoch == choice.request.expected.epoch
                    && snapshot.cursor.revision >= choice.request.expected.revision
                    && ((choice.base.decided && choice.base.trusted == choice.request.trusted)
                        || snapshot.cursor.revision > choice.request.expected.revision);
                if !valid {
                    return Err(TrustConnectionIssue::MalformedReply);
                }
                self.install(snapshot.clone())?;
                self.finish(Ok(snapshot));
            }
            Pending::Snapshot => {
                self.install(snapshot)?;
                self.need_snapshot = false;
                self.observation = Failures::default();
            }
            Pending::Poll(request) => {
                if request.after.as_ref().is_some_and(|after| {
                    snapshot.cursor.epoch != after.epoch
                        || snapshot.cursor.revision < after.revision
                }) {
                    return Err(TrustConnectionIssue::MalformedReply);
                }
                self.install(snapshot)?;
                self.observation = Failures::default();
            }
        }
        self.terminal();
        Ok(())
    }
}
