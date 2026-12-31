use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcMethod,
    notification_rpc::{
        MAX_SENT_MESSAGES, MAX_WORKSPACE_WARNINGS, NotificationCursor, NotificationSnapshot, Poll,
        PollRequest,
    },
};
use std::time::{Duration, Instant};

/// Drives one scoped poll for the retained workspace storage warnings.
#[derive(Default)]
pub struct WorkspaceWarningRequests {
    epoch: Option<EpochId>,
    next: u64,
    pending: Option<u64>,
    cancel: Option<u64>,
    current: Option<NotificationSnapshot>,
    changed: bool,
    retry_at: Option<Instant>,
}

impl WorkspaceWarningRequests {
    pub fn watch(&mut self, epoch: Option<EpochId>) {
        if self.epoch == epoch {
            return;
        }
        self.epoch = epoch;
        if let Some(id) = self.pending.take() {
            self.cancel = Some(id);
        }
        self.current = None;
        self.changed = false;
        self.retry_at = None;
    }

    /// Cancellation can release a slot even when a new poll must wait.
    pub fn take_request(&mut self, now: Instant, allow_poll: bool) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        if !allow_poll
            || self.pending.is_some()
            || self.changed
            || self.retry_at.is_some_and(|at| at > now)
        {
            return None;
        }
        self.epoch.as_ref()?;
        self.retry_at = None;
        let id = self.next.checked_add(1)?;
        let after = self
            .current
            .as_ref()
            .map(|snapshot| snapshot.cursor.clone());
        let request = Poll::request(id, &PollRequest { after }).ok()?;
        self.next = id;
        self.pending = Some(id);
        Some(request)
    }

    pub fn take_snapshot(&mut self) -> Option<NotificationSnapshot> {
        if !self.changed {
            return None;
        }
        self.observe_snapshot().cloned()
    }

    /// Reads the current snapshot and permits the next poll.
    pub fn observe_snapshot(&mut self) -> Option<&NotificationSnapshot> {
        self.changed = false;
        self.current.as_ref()
    }

    pub fn receive(&mut self, id: u64, reply: Reply, now: Instant) {
        if self.pending != Some(id) {
            return;
        }
        self.pending = None;
        if let Reply::Ok(value) = reply
            && let Ok(snapshot) = Poll::decode_output(value)
            && self.valid(&snapshot)
        {
            if self.current.as_ref() != Some(&snapshot) {
                self.current = Some(snapshot);
                self.changed = true;
            }
        } else {
            self.retry_at = Some(now + Duration::from_secs(1));
        }
    }

    fn valid(&self, snapshot: &NotificationSnapshot) -> bool {
        let NotificationCursor { epoch, revision } = &snapshot.cursor;
        self.epoch.as_ref() == Some(epoch)
            && snapshot.warnings.len() <= MAX_WORKSPACE_WARNINGS
            && snapshot.messages.len() <= MAX_SENT_MESSAGES
            && *revision >= (snapshot.warnings.len() + snapshot.messages.len()) as u64
            && snapshot
                .warnings
                .iter()
                .enumerate()
                .all(|(index, warning)| !snapshot.warnings[..index].contains(warning))
            && self
                .current
                .as_ref()
                .is_none_or(|previous| previous.cursor.revision < *revision || previous == snapshot)
    }

    pub fn expire(&mut self, id: u64, now: Instant) {
        if self.pending == Some(id) {
            self.pending = None;
            self.cancel = Some(id);
            self.retry_at = Some(now + Duration::from_secs(1));
        }
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::notification_rpc::WorkspaceWarning;

    #[test]
    fn warning_poll_rejects_foreign_or_retired_replies_and_retries_the_same_cursor() {
        let mut requests = WorkspaceWarningRequests::default();
        let epoch = EpochId::new("current-runtime").unwrap();
        let now = Instant::now();
        requests.watch(Some(epoch.clone()));
        assert!(requests.take_request(now, false).is_none());
        assert!(matches!(
            requests.take_request(now, true),
            Some(Message::Request { id: 1, .. })
        ));
        let snapshot = NotificationSnapshot {
            cursor: NotificationCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            warnings: vec![WorkspaceWarning::DocumentQuarantined],
            reset: Vec::new(),
            messages: Vec::new(),
        };
        requests.receive(1, Poll::reply(&snapshot).unwrap(), now);
        assert_eq!(requests.take_snapshot(), Some(snapshot.clone()));
        let Some(Message::Request { id: 2, params, .. }) = requests.take_request(now, true) else {
            panic!("missing warning poll");
        };
        let after = Poll::decode_params(params).unwrap().after;
        assert_eq!(after.as_ref(), Some(&snapshot.cursor));

        let mut foreign = snapshot.clone();
        foreign.cursor.epoch = EpochId::new("foreign-runtime").unwrap();
        requests.receive(2, Poll::reply(&foreign).unwrap(), now);
        assert_eq!(requests.take_snapshot(), None);
        assert!(requests.take_request(now, true).is_none());
        let Some(Message::Request { id: 3, params, .. }) =
            requests.take_request(now + Duration::from_secs(1), true)
        else {
            panic!("missing warning retry");
        };
        assert_eq!(Poll::decode_params(params).unwrap().after, after);

        requests.watch(None);
        assert!(matches!(
            requests.take_request(now, false),
            Some(Message::Cancel { id: 3 })
        ));
        requests.receive(3, Poll::reply(&snapshot).unwrap(), now);
        assert_eq!(requests.take_snapshot(), None);
    }
}
