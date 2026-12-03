use cate_protocol::{
    Message, Reply, RpcError, RpcMethod,
    browser_data_rpc::{self as rpc, BookmarkDraft, BookmarkSnapshot, BookmarkUrl},
};

pub enum BookmarkChange {
    Add(BookmarkDraft),
    Remove(BookmarkUrl),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserDataFailure {
    Remote(RpcError),
    InvalidReply,
    Cancelled,
    NotSent,
    Unknown,
}
pub use BrowserDataFailure as BookmarkFailure;

/// One pending feed poll and one explicit mutation on the workspace connection.
/// A disconnected session never replays an unresolved mutation.
#[derive(Default)]
pub struct BookmarkConnection {
    attached: bool,
    feed_paused: bool,
    snapshot: Option<BookmarkSnapshot>,
    feed_failure: Option<BookmarkFailure>,
    queued: Option<BookmarkChange>,
    mutation: Option<u64>,
    change_result: Option<Result<(), BookmarkFailure>>,
    poll: Option<u64>,
    next: u64,
    cancellations: Vec<u64>,
}
impl BookmarkConnection {
    pub fn attach(&mut self) {
        self.connection_lost();
        self.attached = true;
    }

    pub fn connection_lost(&mut self) {
        self.attached = false;
        self.snapshot = None;
        self.feed_failure = None;
        self.poll = None;
        self.cancellations.clear();
        if self.mutation.take().is_some() {
            self.change_result = Some(Err(BookmarkFailure::Unknown));
        } else if self.queued.take().is_some() {
            self.change_result = Some(Err(BookmarkFailure::NotSent));
        }
    }

    pub fn snapshot(&self) -> Option<&BookmarkSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn feed_failure(&self) -> Option<&BookmarkFailure> {
        self.feed_failure.as_ref()
    }

    pub fn retry_feed(&mut self) -> bool {
        self.feed_failure.take().is_some()
    }

    /// Release the feed's view state and cancel its pending poll. Changes
    /// already submitted keep their own request and result.
    pub fn pause_feed(&mut self) {
        self.feed_paused = true;
        self.snapshot = None;
        self.feed_failure = None;
        if let Some(id) = self.poll.take() {
            self.cancellations.push(id);
        }
    }

    /// Resume with a fresh snapshot while keeping the connection's request IDs.
    pub fn resume_feed(&mut self) -> bool {
        std::mem::take(&mut self.feed_paused)
    }

    pub fn submit(&mut self, change: BookmarkChange) -> bool {
        let valid = match &change {
            BookmarkChange::Add(draft) => draft.valid(),
            BookmarkChange::Remove(target) => target.valid(),
        };
        if !self.attached
            || !valid
            || self.queued.is_some()
            || self.mutation.is_some()
            || self.change_result.is_some()
        {
            return false;
        }
        self.queued = Some(change);
        true
    }

    pub fn take_change_result(&mut self) -> Option<Result<(), BookmarkFailure>> {
        self.change_result.take()
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancellations.pop() {
            return Some(Message::Cancel { id });
        }
        if !self.attached {
            return None;
        }
        if let Some(change) = self.queued.take() {
            let request = match change {
                BookmarkChange::Add(draft) => self.request::<rpc::AddBookmark>(&draft),
                BookmarkChange::Remove(target) => self.request::<rpc::RemoveBookmark>(&target),
            };
            match request {
                Some((id, message)) => {
                    self.mutation = Some(id);
                    return Some(message);
                }
                None => self.change_result = Some(Err(BookmarkFailure::NotSent)),
            }
        }
        if !self.feed_paused && self.poll.is_none() && self.feed_failure.is_none() {
            let after = self
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.cursor.clone());
            match self.request::<rpc::PollBookmarks>(&rpc::BookmarkPoll { after }) {
                Some((id, message)) => {
                    self.poll = Some(id);
                    return Some(message);
                }
                None => self.feed_failure = Some(BookmarkFailure::NotSent),
            }
        }
        None
    }

    fn request<M: RpcMethod>(&mut self, params: &M::Params) -> Option<(u64, Message)> {
        let id = self.next.checked_add(1)?;
        let message = M::request(id, params).ok()?;
        self.next = id;
        Some((id, message))
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        if self.poll == Some(id) {
            self.poll = None;
            match reply {
                Reply::Error(error) => self.feed_failure = Some(BookmarkFailure::Remote(error)),
                Reply::Ok(value) => match rpc::PollBookmarks::decode_output(value) {
                    Ok(Some(snapshot))
                        if snapshot.valid()
                            && self
                                .snapshot
                                .as_ref()
                                .is_none_or(|current| current.cursor != snapshot.cursor) =>
                    {
                        self.snapshot = Some(snapshot);
                    }
                    Ok(None) if self.snapshot.is_some() => {}
                    _ => self.feed_failure = Some(BookmarkFailure::InvalidReply),
                },
            }
        } else if self.mutation == Some(id) {
            self.mutation = None;
            self.change_result = Some(match reply {
                Reply::Ok(value) if value.is_null() => Ok(()),
                Reply::Ok(_) => Err(BookmarkFailure::InvalidReply),
                Reply::Error(error) => Err(BookmarkFailure::Remote(error)),
            });
        }
    }

    pub fn request_expired(&mut self, id: u64) {
        if self.poll == Some(id) {
            self.poll = None;
            self.feed_failure = Some(BookmarkFailure::Unknown);
            self.cancellations.push(id);
        } else if self.mutation == Some(id) {
            self.mutation = None;
            self.change_result = Some(Err(BookmarkFailure::Unknown));
            self.cancellations.push(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_feed_cancels_its_poll_and_reopens_without_losing_an_edit() {
        let mut connection = BookmarkConnection::default();
        connection.attach();
        let snapshot = |cursor: &str| {
            rpc::PollBookmarks::reply(&Some(BookmarkSnapshot {
                cursor: cursor.repeat(64),
                bookmarks: vec![],
            }))
            .unwrap()
        };
        let Some(Message::Request { id: initial, .. }) = connection.take_request() else {
            panic!("expected initial poll");
        };
        connection.receive(initial, snapshot("a"));
        let Some(Message::Request { id: old_poll, .. }) = connection.take_request() else {
            panic!("expected pending poll");
        };
        assert!(connection.submit(BookmarkChange::Remove(BookmarkUrl {
            url: "https://example.test".into(),
        })));
        let Some(Message::Request { id: edit, .. }) = connection.take_request() else {
            panic!("expected mutation");
        };

        connection.pause_feed();
        assert!(connection.snapshot().is_none());
        assert!(matches!(
            connection.take_request(),
            Some(Message::Cancel { id }) if id == old_poll
        ));
        assert!(connection.take_request().is_none());
        connection.receive(edit, rpc::RemoveBookmark::reply(&()).unwrap());
        assert_eq!(connection.take_change_result(), Some(Ok(())));

        assert!(connection.resume_feed());
        assert!(!connection.resume_feed());
        let Some(Message::Request { id, method, params }) = connection.take_request() else {
            panic!("expected fresh poll");
        };
        assert!(id > edit);
        assert!(matches!(
            rpc::Call::decode(&method, params).unwrap(),
            rpc::Call::PollBookmarks(rpc::BookmarkPoll { after: None })
        ));
        connection.receive(old_poll, snapshot("b"));
        assert!(connection.snapshot().is_none());
        connection.receive(id, snapshot("c"));
        assert_eq!(connection.snapshot().unwrap().cursor, "c".repeat(64));
    }

    #[test]
    fn disconnect_drops_snapshot_and_does_not_replay_unresolved_edit() {
        let mut connection = BookmarkConnection::default();
        connection.attach();
        let Message::Request { id: poll, .. } = connection.take_request().unwrap() else {
            panic!("expected bookmark poll");
        };
        connection.receive(
            poll,
            rpc::PollBookmarks::reply(&Some(BookmarkSnapshot {
                cursor: "a".repeat(64),
                bookmarks: vec![],
            }))
            .unwrap(),
        );
        assert!(connection.snapshot().is_some());
        assert!(connection.submit(BookmarkChange::Remove(BookmarkUrl {
            url: "https://example.test".into()
        })));
        let Message::Request { id: mutation, .. } = connection.take_request().unwrap() else {
            panic!("expected bookmark mutation");
        };
        connection.connection_lost();
        assert!(connection.snapshot().is_none());
        connection.attach();
        connection.receive(mutation, rpc::RemoveBookmark::reply(&()).unwrap());
        assert_eq!(
            connection.take_change_result(),
            Some(Err(BookmarkFailure::Unknown))
        );
        let Message::Request { method, params, .. } = connection.take_request().unwrap() else {
            panic!("expected fresh bookmark poll");
        };
        assert!(matches!(
            rpc::Call::decode(&method, params).unwrap(),
            rpc::Call::PollBookmarks(rpc::BookmarkPoll { after: None })
        ));
        assert!(connection.take_request().is_none());
    }
}
