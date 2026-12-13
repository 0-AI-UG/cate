//! Repository changes run beside everything else on the connection: their hooks
//! can take as long as the person's own scripts do.

use super::DocumentTransportError;
use cate_client::DocumentConnectionIssue;
use cate_protocol::{Message, Reply, RpcMethod};
use std::{collections::BTreeMap, io};
use tokio::sync::{mpsc, oneshot};

/// Asks the runtime while the session goes on. It belongs to one connection.
#[derive(Clone)]
pub struct RepositoryRequests(mpsc::UnboundedSender<Queued>);

struct Queued {
    request: Message,
    reply: oneshot::Sender<Reply>,
}

impl RepositoryRequests {
    /// The answer arrives while the session steps.
    pub async fn call<M: RpcMethod>(
        &self,
        params: &M::Params,
    ) -> Result<M::Output, DocumentTransportError> {
        let lost = || {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "The connection to the workspace was lost. Git can still be running there.",
            )
        };
        let (reply, receive) = oneshot::channel();
        let request = M::request(0, params).map_err(io::Error::other)?;
        self.0.send(Queued { request, reply }).map_err(|_| lost())?;
        match receive.await.map_err(|_| lost())? {
            Reply::Ok(value) => Ok(M::decode_output(value).map_err(io::Error::other)?),
            Reply::Error(error) => Err(DocumentConnectionIssue::Remote(error).into()),
        }
    }
}

pub(super) struct RepositoryLane {
    requests: RepositoryRequests,
    queued: mpsc::UnboundedReceiver<Queued>,
    /// A request the session saw while it waited.
    next: Option<Queued>,
    waiting: BTreeMap<u64, oneshot::Sender<Reply>>,
    last: u64,
}

impl Default for RepositoryLane {
    fn default() -> Self {
        let (send, queued) = mpsc::unbounded_channel();
        Self {
            requests: RepositoryRequests(send),
            queued,
            next: None,
            waiting: BTreeMap::new(),
            last: 0,
        }
    }
}

impl RepositoryLane {
    pub(super) fn requests(&self) -> RepositoryRequests {
        self.requests.clone()
    }

    /// Returns once for a new request. One that is already seen waits until
    /// the session has written what came before it. Cancelling loses none.
    pub(super) async fn ready(&mut self) {
        match self.next {
            None => self.next = self.queued.recv().await,
            Some(_) => std::future::pending().await,
        }
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        let queued = self.next.take().or_else(|| self.queued.try_recv().ok())?;
        self.last += 1;
        self.waiting.insert(self.last, queued.reply);
        let mut request = queued.request;
        if let Message::Request { id, .. } = &mut request {
            *id = self.last;
        }
        Some(request)
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if let Some(waiting) = self.waiting.remove(&id) {
            let _ = waiting.send(reply);
        }
    }

    pub(super) fn expire(&mut self, id: u64) {
        self.waiting.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::repository_rpc::InitializeRepository;
    use std::{
        pin::pin,
        task::{Context, Poll, Waker},
    };

    fn now<T>(future: impl Future<Output = T>) -> Option<T> {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => Some(value),
            Poll::Pending => None,
        }
    }

    #[test]
    fn a_seen_request_wakes_the_session_once_and_gets_its_own_answer() {
        let mut lane = RepositoryLane::default();
        let requests = lane.requests();
        let mut first = Box::pin(requests.call::<InitializeRepository>(&()));
        let mut second = Box::pin(requests.call::<InitializeRepository>(&()));
        assert!(now(first.as_mut()).is_none());
        assert!(now(second.as_mut()).is_none());

        assert!(now(lane.ready()).is_some());
        // A session that still writes must not be woken for it again.
        assert!(now(lane.ready()).is_none());
        for id in [1, 2] {
            let Some(Message::Request { id: sent, .. }) = lane.take_request() else {
                panic!("request {id} is queued");
            };
            assert_eq!(sent, id);
        }
        assert!(lane.take_request().is_none());

        lane.receive(2, Reply::Ok(serde_json::Value::Null));
        assert!(now(second.as_mut()).unwrap().is_ok());
        assert!(now(first.as_mut()).is_none());
        // A lost connection answers what is left.
        drop(lane);
        assert!(now(first.as_mut()).unwrap().is_err());
    }
}
