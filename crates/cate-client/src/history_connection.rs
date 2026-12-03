use crate::BrowserDataFailure;
use cate_protocol::{
    Message, Reply, RpcMethod,
    browser_data_rpc::{BrowserPage, BrowserUrl, valid_browser_data_cursor},
    browser_history_rpc::{self as rpc, HistoryEntry, HistoryPage, HistoryQuery},
};
use std::collections::BTreeSet;

pub enum HistoryChange {
    Record(BrowserPage),
    Remove(BrowserUrl),
    Clear,
}

enum Request {
    Query { limit: u16 },
    Mutation,
}

/// One short operation and one history poll. Search intent survives a
/// disconnect, while mutations belong to their original attachment.
#[derive(Default)]
pub struct HistoryConnection {
    attached: bool,
    query: Option<HistoryQuery>,
    dirty: bool,
    page: Option<Result<HistoryPage, BrowserDataFailure>>,
    queued: Option<HistoryChange>,
    mutation_result: Option<Result<(), BrowserDataFailure>>,
    pending: Option<(u64, Request)>,
    watch: Option<(u64, String)>,
    next: u64,
    cancellations: Vec<u64>,
}

impl HistoryConnection {
    pub fn attach(&mut self) {
        self.connection_lost();
        self.attached = true;
    }

    pub fn connection_lost(&mut self) {
        self.attached = false;
        self.dirty = self.query.is_some();
        self.page = None;
        self.watch = None;
        self.cancellations.clear();
        if matches!(self.pending.take(), Some((_, Request::Mutation))) {
            self.mutation_result = Some(Err(BrowserDataFailure::Unknown));
        } else if self.queued.take().is_some() {
            self.mutation_result = Some(Err(BrowserDataFailure::NotSent));
        }
    }

    pub fn query(&mut self, query: HistoryQuery) -> bool {
        if !query.valid() {
            return false;
        }
        self.retire_reads();
        self.query = Some(query);
        self.dirty = true;
        self.page = None;
        true
    }

    pub fn stop_query(&mut self) {
        self.retire_reads();
        self.query = None;
        self.dirty = false;
        self.page = None;
    }

    fn retire_reads(&mut self) {
        if let Some((id, Request::Query { .. })) = self.pending.as_ref() {
            self.cancellations.push(*id);
            self.pending = None;
        }
        if let Some((id, _)) = self.watch.take() {
            self.cancellations.push(id);
        }
    }

    pub fn active_query(&self) -> Option<&HistoryQuery> {
        self.query.as_ref()
    }

    pub fn page(&self) -> Option<Result<&[HistoryEntry], &BrowserDataFailure>> {
        self.page
            .as_ref()
            .map(|result| result.as_ref().map(|page| page.entries.as_slice()))
    }

    pub fn submit(&mut self, change: HistoryChange) -> bool {
        let valid = match &change {
            HistoryChange::Record(page) => page.valid(),
            HistoryChange::Remove(url) => url.valid(),
            HistoryChange::Clear => true,
        };
        if !self.attached
            || !valid
            || self.queued.is_some()
            || self.mutation_result.is_some()
            || matches!(self.pending, Some((_, Request::Mutation)))
        {
            return false;
        }
        self.queued = Some(change);
        true
    }

    pub fn take_mutation_result(&mut self) -> Option<Result<(), BrowserDataFailure>> {
        self.mutation_result.take()
    }

    pub fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancellations.pop() {
            return Some(Message::Cancel { id });
        }
        if !self.attached || self.pending.is_some() {
            return None;
        }
        let next = self.next.checked_add(1);
        let (message, kind) = if let Some(change) = self.queued.take() {
            let message = next.and_then(|id| match change {
                HistoryChange::Record(page) => rpc::RecordVisit::request(id, &page).ok(),
                HistoryChange::Remove(url) => rpc::RemoveHistoryEntry::request(id, &url).ok(),
                HistoryChange::Clear => rpc::ClearHistory::request(id, &()).ok(),
            });
            if message.is_none() {
                self.mutation_result = Some(Err(BrowserDataFailure::NotSent));
            }
            (message, Request::Mutation)
        } else if self.dirty {
            self.dirty = false;
            let query = self.query.as_ref().expect("dirty history query");
            let message = next.and_then(|id| rpc::QueryHistory::request(id, query).ok());
            if message.is_none() {
                self.page = Some(Err(BrowserDataFailure::NotSent));
            }
            (message, Request::Query { limit: query.limit })
        } else {
            return self.take_watch(next?);
        };
        let message = message?;
        self.next = next.expect("serialized request ID");
        self.pending = Some((self.next, kind));
        Some(message)
    }

    fn take_watch(&mut self, id: u64) -> Option<Message> {
        if self.watch.is_some() {
            return None;
        }
        let after = self.page.as_ref()?.as_ref().ok()?.cursor.clone();
        let message = rpc::PollHistory::request(
            id,
            &rpc::HistoryPoll {
                after: after.clone(),
            },
        )
        .ok()?;
        self.next = id;
        self.watch = Some((id, after));
        Some(message)
    }

    pub fn receive(&mut self, id: u64, reply: Reply) {
        if let Some(after) = self.take_watch_reply(id) {
            if self.current_watch(&after) {
                match reply {
                    Reply::Ok(value) => match rpc::PollHistory::decode_output(value) {
                        Ok(Some(cursor))
                            if cursor != after && valid_browser_data_cursor(&cursor) =>
                        {
                            self.dirty = true;
                        }
                        Ok(None) => {}
                        _ => self.page = Some(Err(BrowserDataFailure::InvalidReply)),
                    },
                    Reply::Error(error) => self.page = Some(Err(BrowserDataFailure::Remote(error))),
                }
            }
            return;
        }
        match self.take_pending(id) {
            Some(Request::Query { limit }) if self.query.is_some() && !self.dirty => {
                self.page = Some(match reply {
                    Reply::Ok(value) => rpc::QueryHistory::decode_output(value)
                        .ok()
                        .filter(|page| {
                            valid_browser_data_cursor(&page.cursor)
                                && valid_page(&page.entries, limit)
                        })
                        .ok_or(BrowserDataFailure::InvalidReply),
                    Reply::Error(error) => Err(BrowserDataFailure::Remote(error)),
                });
            }
            Some(Request::Mutation) => {
                self.retire_reads();
                self.mutation_result = Some(match reply {
                    Reply::Ok(value) if value.is_null() => Ok(()),
                    Reply::Ok(_) => Err(BrowserDataFailure::InvalidReply),
                    Reply::Error(error) => Err(BrowserDataFailure::Remote(error)),
                });
                self.page = None;
                self.dirty = self.query.is_some();
            }
            _ => {}
        }
    }

    pub fn request_expired(&mut self, id: u64) {
        if let Some(after) = self.take_watch_reply(id) {
            self.cancellations.push(id);
            if self.current_watch(&after) {
                self.page = Some(Err(BrowserDataFailure::Unknown));
            }
            return;
        }
        let Some(kind) = self.take_pending(id) else {
            return;
        };
        self.cancellations.push(id);
        match kind {
            Request::Query { .. } if self.query.is_some() && !self.dirty => {
                self.page = Some(Err(BrowserDataFailure::Unknown));
            }
            Request::Mutation => {
                self.retire_reads();
                self.mutation_result = Some(Err(BrowserDataFailure::Unknown));
                self.page = None;
                self.dirty = self.query.is_some();
            }
            _ => {}
        }
    }

    fn current_watch(&self, after: &str) -> bool {
        !self.dirty && matches!(&self.page, Some(Ok(page)) if page.cursor == after)
    }

    fn take_watch_reply(&mut self, id: u64) -> Option<String> {
        if self
            .watch
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            return self.watch.take().map(|(_, after)| after);
        }
        None
    }

    fn take_pending(&mut self, id: u64) -> Option<Request> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending, _)| *pending == id)
        {
            return self.pending.take().map(|(_, kind)| kind);
        }
        None
    }
}

fn valid_page(entries: &[HistoryEntry], limit: u16) -> bool {
    let mut urls = BTreeSet::new();
    entries.len() <= usize::from(limit)
        && entries
            .iter()
            .all(|entry| entry.valid() && urls.insert(entry.url.as_str()))
        && entries
            .windows(2)
            .all(|pair| pair[0].last_visited >= pair[1].last_visited)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_page(cursor: &str) -> Reply {
        rpc::QueryHistory::reply(&HistoryPage {
            cursor: cursor.into(),
            entries: vec![],
        })
        .unwrap()
    }

    fn request(connection: &mut HistoryConnection) -> (u64, rpc::Call) {
        let Some(Message::Request { id, method, params }) = connection.take_request() else {
            panic!("expected history request");
        };
        (id, rpc::Call::decode(&method, params).unwrap())
    }

    #[test]
    fn superseded_searches_and_disconnected_mutations_do_not_overwrite_the_current_page() {
        let mut history = HistoryConnection::default();
        history.attach();
        assert!(history.query(HistoryQuery {
            query: "first".into(),
            limit: 2
        }));
        let (first, _) = request(&mut history);
        assert!(history.query(HistoryQuery {
            query: "intermediate".into(),
            limit: 2,
        }));
        let latest = HistoryQuery {
            query: "second".into(),
            limit: 1,
        };
        assert!(history.query(latest.clone()));
        assert!(matches!(history.take_request(), Some(Message::Cancel { id }) if id == first));
        let (_, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::QueryHistory(query) if query == latest));
        history.receive(first, empty_page(&"a".repeat(64)));
        assert!(history.page().is_none());

        assert!(history.submit(HistoryChange::Clear));
        history.connection_lost();
        assert_eq!(
            history.take_mutation_result(),
            Some(Err(BrowserDataFailure::NotSent))
        );
        history.attach();
        let (query, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::QueryHistory(params) if params == latest));
        history.receive(query, empty_page(&"a".repeat(64)));
        assert_eq!(history.page(), Some(Ok(&[][..])));

        assert!(history.submit(HistoryChange::Clear));
        let (mutation, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::ClearHistory(())));
        history.connection_lost();
        history.attach();
        history.receive(mutation, rpc::ClearHistory::reply(&()).unwrap());
        assert_eq!(
            history.take_mutation_result(),
            Some(Err(BrowserDataFailure::Unknown))
        );
        assert!(history.page().is_none());
        let (closed, _) = request(&mut history);
        history.stop_query();
        assert!(matches!(history.take_request(), Some(Message::Cancel { id }) if id == closed));
        history.receive(closed, empty_page(&"a".repeat(64)));
        assert!(history.active_query().is_none());
        assert!(history.page().is_none());
        assert!(history.take_request().is_none());
    }

    #[test]
    fn replacing_a_search_retires_its_poll_even_with_the_same_snapshot_cursor() {
        let mut history = HistoryConnection::default();
        history.attach();
        let cursor = "a".repeat(64);
        let search = |query: &str| HistoryQuery {
            query: query.into(),
            limit: 4,
        };
        assert!(history.query(search("first")));
        let (first, _) = request(&mut history);
        history.receive(first, empty_page(&cursor));
        let (old_watch, _) = request(&mut history);

        assert!(history.query(search("second")));
        assert!(matches!(history.take_request(), Some(Message::Cancel { id }) if id == old_watch));
        let (second, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::QueryHistory(query) if query.query == "second"));
        history.receive(second, empty_page(&cursor));
        history.receive(
            old_watch,
            rpc::PollHistory::reply(&Some("b".repeat(64))).unwrap(),
        );
        let (watch, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::PollHistory(poll) if poll.after == cursor));

        assert!(history.submit(HistoryChange::Clear));
        let (mutation, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::ClearHistory(())));
        history.stop_query();
        assert!(matches!(history.take_request(), Some(Message::Cancel { id }) if id == watch));
        history.receive(mutation, rpc::ClearHistory::reply(&()).unwrap());
        assert_eq!(history.take_mutation_result(), Some(Ok(())));
        assert!(history.take_request().is_none());
    }

    #[test]
    fn a_poll_refreshes_the_search_and_does_not_block_a_mutation() {
        let mut history = HistoryConnection::default();
        history.attach();
        history.query(HistoryQuery {
            query: "current".into(),
            limit: 4,
        });
        let (query, _) = request(&mut history);
        let initial = "a".repeat(64);
        history.receive(query, empty_page(&initial));
        let (watch, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::PollHistory(poll) if poll.after == initial));
        assert!(history.submit(HistoryChange::Clear));
        let (mutation, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::ClearHistory(())));
        let updated = "b".repeat(64);
        history.receive(
            watch,
            rpc::PollHistory::reply(&Some(updated.clone())).unwrap(),
        );
        assert!(history.take_request().is_none());
        history.receive(mutation, rpc::ClearHistory::reply(&()).unwrap());
        let (query, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::QueryHistory(query) if query.query == "current"));
        history.receive(query, empty_page(&updated));
        let (watch, call) = request(&mut history);
        assert!(matches!(call, rpc::Call::PollHistory(poll) if poll.after == updated));
        history.stop_query();
        assert!(matches!(history.take_request(), Some(Message::Cancel { id }) if id == watch));
        assert!(history.take_request().is_none());
    }
}
