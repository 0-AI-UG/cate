use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcMethod,
    runtime_rpc::{
        KeepAwake, MAX_KEEP_AWAKE_SECONDS, PollPowerStatus, PowerChange, PowerSnapshot,
        PowerStatus, SetKeepAwake,
    },
};
use std::{io, time::Duration};
use tokio::time::Instant;

pub struct MobilePowerState<'a> {
    pub snapshot: Option<&'a PowerSnapshot>,
    pub changing: bool,
    pub change_failed: bool,
}

#[derive(Default)]
pub(super) struct MobilePower {
    epoch: Option<EpochId>,
    snapshot: Option<PowerSnapshot>,
    queued_change: Option<PowerChange>,
    pending: Option<(u64, bool)>,
    cancel: Option<u64>,
    next: u64,
    retry_at: Option<Instant>,
    change_failed: bool,
}

impl MobilePower {
    pub(super) fn retry_at(&self, now: Instant) -> Option<Instant> {
        self.retry_at.filter(|at| *at > now)
    }

    pub(super) fn reconcile(&mut self, epoch: Option<&EpochId>) {
        if self.epoch.as_ref() == epoch {
            return;
        }
        self.epoch = epoch.cloned();
        self.snapshot = None;
        self.queued_change = None;
        self.retry_at = None;
        self.change_failed = false;
        self.cancel_pending();
    }

    pub(super) fn state(&self) -> Option<MobilePowerState<'_>> {
        self.epoch.as_ref()?;
        Some(MobilePowerState {
            snapshot: self.snapshot.as_ref(),
            changing: self.queued_change.is_some() || matches!(self.pending, Some((_, true))),
            change_failed: self.change_failed,
        })
    }

    pub(super) fn change(&mut self, epoch: &str, revision: u64, mode: KeepAwake) -> bool {
        let Some(state) = self.state() else {
            return false;
        };
        let Some(snapshot) = state.snapshot else {
            return false;
        };
        if state.changing
            || snapshot.epoch.as_str() != epoch
            || snapshot.revision != revision
            || !snapshot.supported
            || matches!(mode, KeepAwake::Timed { seconds } if !(1..=MAX_KEEP_AWAKE_SECONDS).contains(&seconds))
        {
            return false;
        }
        let change = PowerChange {
            epoch: snapshot.epoch.clone(),
            expected_revision: revision,
            mode,
        };
        self.cancel_pending();
        self.queued_change = Some(change);
        self.change_failed = false;
        true
    }

    fn cancel_pending(&mut self) {
        if let Some((id, _)) = self.pending.take() {
            self.cancel = Some(id);
        }
    }

    pub(super) fn take_requests(&mut self, now: Instant) -> io::Result<Vec<Message>> {
        let mut outgoing = self
            .cancel
            .take()
            .map(|id| Message::Cancel { id })
            .into_iter()
            .collect::<Vec<_>>();
        if self.epoch.is_none()
            || self.pending.is_some()
            || self.retry_at.is_some_and(|at| now < at)
        {
            return Ok(outgoing);
        }
        let id = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("mobile power request IDs exhausted"))?;
        let changing = self.queued_change.is_some();
        let request = if let Some(change) = self.queued_change.take() {
            SetKeepAwake::request(id, &change)
        } else if let Some(snapshot) = &self.snapshot {
            PollPowerStatus::request(id, &snapshot.cursor())
        } else {
            PowerStatus::request(id, &())
        }
        .map_err(io::Error::other)?;
        self.next = id;
        self.pending = Some((id, changing));
        outgoing.push(request);
        Ok(outgoing)
    }

    pub(super) fn receive(&mut self, message: Message, now: Instant) {
        let Message::Response { id, reply } = message else {
            return;
        };
        let Some((pending_id, changing)) = self.pending else {
            return;
        };
        if id != pending_id {
            return;
        }
        self.pending = None;
        let snapshot = match reply {
            Reply::Ok(value) => PowerStatus::decode_output(value).ok().filter(|snapshot| {
                self.epoch.as_ref() == Some(&snapshot.epoch)
                    && self
                        .snapshot
                        .as_ref()
                        .is_none_or(|current| current.revision <= snapshot.revision)
            }),
            Reply::Error(_) => None,
        };
        if let Some(snapshot) = snapshot {
            self.snapshot = Some(snapshot);
            self.retry_at = None;
        } else {
            self.failed(changing, now);
        }
    }

    pub(super) fn expire(&mut self, id: u64, now: Instant) {
        if let Some((pending_id, changing)) = self.pending
            && id == pending_id
        {
            self.pending = None;
            self.failed(changing, now);
        }
    }

    fn failed(&mut self, changing: bool, now: Instant) {
        self.snapshot = None;
        self.change_failed |= changing;
        self.retry_at = Some(now + Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{RpcError, RpcErrorCode, runtime_rpc::POWER_STATUS};

    #[test]
    fn refused_change_observes_fresh_power_without_replaying_the_write() {
        let mut power = MobilePower::default();
        let now = Instant::now();
        let epoch = EpochId::new("fixture").unwrap();
        let off = PowerSnapshot {
            epoch: epoch.clone(),
            revision: 4,
            supported: true,
            mode: KeepAwake::Off,
            expires_at_ms: None,
            automatic: false,
            keep_screen_on: false,
            can_keep_screen_on: true,
            lid: None,
            lid_refusal: None,
        };
        power.reconcile(Some(&epoch));
        let request = power.take_requests(now).unwrap();
        let [Message::Request { id, .. }] = request.as_slice() else {
            panic!("expected the initial power read");
        };
        power.receive(
            Message::Response {
                id: *id,
                reply: PowerStatus::reply(&off).unwrap(),
            },
            now,
        );
        assert!(power.change(epoch.as_str(), 4, KeepAwake::UntilStopped));
        let request = power.take_requests(now).unwrap();
        let [Message::Request { id, .. }] = request.as_slice() else {
            panic!("expected one keep-awake change");
        };
        power.receive(
            Message::Response {
                id: *id,
                reply: Reply::Error(RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "revision changed".into(),
                }),
            },
            now,
        );
        let failed = power.state().unwrap();
        assert!(failed.change_failed && !failed.changing && failed.snapshot.is_none());
        assert!(!power.change(epoch.as_str(), 4, KeepAwake::UntilStopped));
        assert!(power.take_requests(now).unwrap().is_empty());
        let retry = power.take_requests(power.retry_at(now).unwrap()).unwrap();
        let [Message::Request { id, method, .. }] = retry.as_slice() else {
            panic!("expected to refresh power after the refused change");
        };
        assert_eq!(method, POWER_STATUS);
        let current = PowerSnapshot {
            revision: 5,
            mode: KeepAwake::Timed { seconds: 3_600 },
            expires_at_ms: Some(360_000),
            ..off
        };
        power.receive(
            Message::Response {
                id: *id,
                reply: PowerStatus::reply(&current).unwrap(),
            },
            now,
        );
        assert_eq!(power.state().unwrap().snapshot, Some(&current));
        assert!(!power.change(epoch.as_str(), 4, KeepAwake::Off));
        assert!(power.change(epoch.as_str(), 5, KeepAwake::Off));
    }
}
