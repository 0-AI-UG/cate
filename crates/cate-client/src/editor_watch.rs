use crate::{EditorFailure, EditorIssue};
use cate_model::TextBufferId;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    file_rpc::{
        WatchText,
        text::{Head, Watch, WatchReply},
    },
};
use std::time::Duration;

pub enum EditorWatchUpdate {
    Head(Box<Head>),
    Ended {
        buffer: TextBufferId,
        reason: EditorFailure,
    },
}

struct WatchIntent {
    buffer: TextBufferId,
    after: Option<Head>,
    capacity_failures: u8,
}
struct Pending {
    id: u64,
    retired: bool,
}

/// One latest head, one poll, and no native I/O. A retired poll is drained
/// before sending a new one, leaving a single server wait slot per connection.
#[derive(Default)]
pub struct EditorWatch {
    watch: Option<WatchIntent>,
    pending: Option<Pending>,
    update: Option<EditorWatchUpdate>,
    next: u64,
    cancel: Option<u64>,
    retry_waiting: bool,
}

impl EditorWatch {
    pub fn start(&mut self, buffer: TextBufferId, after: Option<Head>) -> Result<(), EditorIssue> {
        if after.as_ref().is_some_and(|head| !head.valid_for(buffer)) {
            return Err(EditorIssue::Invalid);
        }
        self.stop();
        self.watch = Some(WatchIntent {
            buffer,
            after,
            capacity_failures: 0,
        });
        Ok(())
    }

    pub fn stop(&mut self) -> bool {
        self.update = None;
        self.retry_waiting = false;
        if let Some(pending) = &mut self.pending {
            pending.retired = true;
        }
        self.watch.take().is_some()
    }

    /// Ends the watch and cancels its poll now: its view is gone.
    pub fn cancel(&mut self) {
        self.stop();
        if let Some(pending) = self.pending.take() {
            self.cancel = Some(pending.id);
        }
    }

    /// No poll is pending or still to be cancelled.
    pub fn idle(&self) -> bool {
        self.pending.is_none() && self.cancel.is_none()
    }

    pub fn take_update(&mut self) -> Option<EditorWatchUpdate> {
        self.update.take()
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        if self.pending.is_some() || self.retry_waiting {
            return None;
        }
        let watch = self.watch.as_ref()?;
        let buffer = watch.buffer;
        let Some(next) = self.next.checked_add(1) else {
            self.end(EditorFailure::NotSent);
            return None;
        };
        let request = WatchText::request(
            next,
            &Watch {
                buffer,
                after: watch.after.clone(),
            },
        );
        match request {
            Ok(request) => {
                self.next = next;
                self.pending = Some(Pending {
                    id: next,
                    retired: false,
                });
                Some(request)
            }
            Err(_) => {
                self.end(EditorFailure::NotSent);
                None
            }
        }
    }

    /// A capacity refusal keeps the observed head and suspends the next poll.
    /// The transport may release it with `retry_ready` after the returned delay.
    pub fn receive(&mut self, id: u64, reply: Reply) -> Option<Duration> {
        if self.take_pending(id)?.retired {
            return None;
        }
        let watch = self.watch.as_mut().expect("live poll has a watch");
        match reply {
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                let delay = Duration::from_millis(50 << watch.capacity_failures.min(4));
                watch.capacity_failures = watch.capacity_failures.saturating_add(1);
                self.retry_waiting = true;
                return Some(delay);
            }
            Reply::Error(error) => self.end(EditorFailure::Remote(error)),
            Reply::Ok(value) => match WatchText::decode_output(value) {
                Ok(WatchReply::Changed(head))
                    if head.valid_for(watch.buffer)
                        && Some(head.as_ref()) != watch.after.as_ref() =>
                {
                    watch.capacity_failures = 0;
                    watch.after = Some((*head).clone());
                    self.update = Some(EditorWatchUpdate::Head(head));
                }
                Ok(WatchReply::Unchanged) if watch.after.is_some() => watch.capacity_failures = 0,
                _ => self.end(EditorFailure::InvalidReply),
            },
        }
        None
    }

    pub fn retry_ready(&mut self) {
        self.retry_waiting = false;
    }

    pub fn request_expired(&mut self, id: u64) {
        if let Some(pending) = self.take_pending(id) {
            self.cancel = Some(id);
            if !pending.retired {
                self.end(EditorFailure::Unknown);
            }
        }
    }

    pub fn connection_lost(&mut self) {
        self.pending = None;
        self.cancel = None;
        self.retry_waiting = false;
        self.end(EditorFailure::Unknown);
    }

    fn take_pending(&mut self, id: u64) -> Option<Pending> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.id == id)
        {
            return self.pending.take();
        }
        None
    }

    fn end(&mut self, reason: EditorFailure) {
        if let Some(watch) = self.watch.take() {
            self.update = Some(EditorWatchUpdate::Ended {
                buffer: watch.buffer,
                reason,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::TextVersion;
    use cate_protocol::{RpcError, file_rpc::text::DiskVersion};

    fn head(buffer: TextBufferId) -> Head {
        Head {
            buffer,
            version: TextVersion {
                heads: vec![[1; 32]],
            },
            bytes: 0,
            baseline: DiskVersion {
                bytes: 0,
                sha256: [0; 32],
            },
            disk_observation: cate_protocol::file_rpc::text::DiskObservation::Present,
            dirty: false,
            external: None,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        }
    }

    #[test]
    fn capacity_backoff_preserves_the_head_and_stops_with_its_watch() {
        let buffer = TextBufferId::new([1; 16]).unwrap();
        let observed = head(buffer);
        let mut watch = EditorWatch::default();
        watch.start(buffer, Some(observed.clone())).unwrap();
        let capacity = Reply::Error(RpcError {
            code: RpcErrorCode::ResourceExhausted,
            message: "watch capacity".into(),
        });
        for delay in [50, 100, 200, 400, 800, 800] {
            let Some(Message::Request { id, params, .. }) = watch.take_request() else {
                panic!("missing retried poll");
            };
            assert_eq!(
                WatchText::decode_params(params).unwrap().after,
                Some(observed.clone())
            );
            assert_eq!(
                watch.receive(id, capacity.clone()),
                Some(Duration::from_millis(delay))
            );
            assert!(watch.take_update().is_none());
            assert!(watch.take_request().is_none());
            watch.retry_ready();
        }

        let Some(Message::Request { id, .. }) = watch.take_request() else {
            panic!("missing catch-up poll");
        };
        let mut changed = observed;
        changed.disk_observation = cate_protocol::file_rpc::text::DiskObservation::Missing;
        assert_eq!(
            watch.receive(
                id,
                WatchText::reply(&WatchReply::Changed(Box::new(changed.clone()))).unwrap()
            ),
            None
        );
        assert!(
            matches!(watch.take_update(), Some(EditorWatchUpdate::Head(head)) if *head == changed)
        );

        let Some(Message::Request { id, params, .. }) = watch.take_request() else {
            panic!("missing poll after catch-up");
        };
        assert_eq!(
            WatchText::decode_params(params).unwrap().after,
            Some(changed)
        );
        assert_eq!(watch.receive(id, capacity), Some(Duration::from_millis(50)));
        assert!(watch.stop());
        watch.retry_ready();
        assert!(watch.take_request().is_none());
    }

    #[test]
    fn switching_watches_drains_the_old_poll_and_disconnect_retires_the_new_one() {
        let first = TextBufferId::new([1; 16]).unwrap();
        let second = TextBufferId::new([2; 16]).unwrap();
        let mut watch = EditorWatch::default();
        watch.start(first, None).unwrap();
        let Some(Message::Request { id, .. }) = watch.take_request() else {
            panic!("missing old poll")
        };
        watch.start(second, None).unwrap();
        assert!(watch.take_request().is_none());
        assert_eq!(
            watch.receive(
                id,
                WatchText::reply(&WatchReply::Changed(Box::new(head(first)))).unwrap(),
            ),
            None
        );
        assert!(watch.take_update().is_none());
        let Some(Message::Request { id: next, .. }) = watch.take_request() else {
            panic!("missing new poll")
        };
        assert_ne!(next, id);
        assert_eq!(
            watch.receive(
                next,
                WatchText::reply(&WatchReply::Changed(Box::new(head(second)))).unwrap(),
            ),
            None
        );
        assert!(
            matches!(watch.take_update(), Some(EditorWatchUpdate::Head(observed)) if observed.buffer == second)
        );
        watch.connection_lost();
        assert!(
            matches!(watch.take_update(), Some(EditorWatchUpdate::Ended { buffer, .. }) if buffer == second)
        );
        assert!(watch.take_request().is_none());
    }
}
