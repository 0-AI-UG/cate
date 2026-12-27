use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcMethod,
    agent_rpc::{Activity, ActivityCursor, ActivitySnapshot, PollActivity},
    terminal_rpc::{SessionCatalog, Sessions},
};
use std::time::{Duration, Instant};

const RETRY_DELAY: Duration = Duration::from_secs(1);

/// An activity observation and the session catalog read after it, from the
/// same admitted workspace connection and runtime epoch.
pub struct AgentNotificationSnapshot {
    pub activity: ActivitySnapshot,
    pub sessions: SessionCatalog,
}

#[derive(Default)]
/// Reads what the agents of a workspace do: the activity and the sessions
/// it belongs to, again after every change.
pub struct AgentNotificationRequests {
    epoch: Option<EpochId>,
    next: u64,
    pending: Option<(u64, Request)>,
    cancel: Option<u64>,
    cursor: Option<ActivityCursor>,
    activity: Option<ActivitySnapshot>,
    snapshot: Option<AgentNotificationSnapshot>,
    retry_at: Option<Instant>,
}

#[derive(Clone, Copy)]
enum Request {
    Initial,
    Poll,
    Sessions,
}

impl AgentNotificationRequests {
    pub fn watch(&mut self, epoch: Option<EpochId>) {
        if self.epoch == epoch {
            return;
        }
        self.epoch = epoch;
        if let Some((id, _)) = self.pending.take() {
            self.cancel = Some(id);
        }
        self.cursor = None;
        self.activity = None;
        self.snapshot = None;
        self.retry_at = None;
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        if self.pending.is_some() || self.snapshot.is_some() || self.retry_at.is_some() {
            return None;
        }
        self.epoch.as_ref()?;
        let id = self.next.checked_add(1)?;
        let (message, kind) = if self.activity.is_some() {
            (Sessions::request(id, &()), Request::Sessions)
        } else if let Some(cursor) = &self.cursor {
            (PollActivity::request(id, cursor), Request::Poll)
        } else {
            (Activity::request(id, &()), Request::Initial)
        };
        let message = message.ok()?;
        self.next = id;
        self.pending = Some((id, kind));
        Some(message)
    }

    pub fn take_snapshot(&mut self) -> Option<AgentNotificationSnapshot> {
        self.snapshot.take()
    }

    pub fn receive(&mut self, id: u64, reply: Reply, now: Instant) {
        let Some((pending, request)) = self.pending else {
            return;
        };
        if id != pending {
            return;
        }
        self.pending = None;
        if let Reply::Ok(value) = reply {
            match request {
                Request::Initial | Request::Poll => {
                    let activity = match request {
                        Request::Poll => PollActivity::decode_output(value),
                        _ => Activity::decode_output(value),
                    };
                    if let Ok(activity) = activity
                        && self.valid_activity(&activity)
                    {
                        self.activity = Some(activity);
                        return;
                    }
                }
                Request::Sessions => {
                    if let Ok(sessions) = Sessions::decode_output(value)
                        && self.epoch.as_ref() == Some(&sessions.epoch)
                        && sessions.valid()
                        && let Some(activity) = self.activity.take()
                    {
                        self.cursor = Some(activity.cursor.clone());
                        self.snapshot = Some(AgentNotificationSnapshot { activity, sessions });
                        return;
                    }
                }
            }
        }
        self.retry(now);
    }

    fn valid_activity(&self, activity: &ActivitySnapshot) -> bool {
        self.epoch.as_ref() == Some(&activity.cursor.epoch)
            && self
                .cursor
                .as_ref()
                .is_none_or(|cursor| cursor.revision <= activity.cursor.revision)
            && activity.valid()
    }

    pub fn expire(&mut self, id: u64, now: Instant) {
        if self.pending.is_some_and(|(pending, _)| pending == id) {
            self.pending = None;
            self.cancel = Some(id);
            self.retry(now);
        }
    }

    fn retry(&mut self, now: Instant) {
        self.activity = None;
        self.retry_at = Some(now + RETRY_DELAY);
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    pub fn retry_ready(&mut self) {
        self.retry_at = None;
    }
}

#[cfg(test)]
mod tests;
