use cate_protocol::Message;
use std::{collections::BTreeMap, io};

/// Requests one connection keeps in flight; the runtime admits as many.
pub const MAX_PENDING_REQUESTS: usize = cate_protocol::MAX_OPEN_REQUESTS;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestOrigin<Owner> {
    pub owner: Owner,
    pub id: u64,
}
struct Request<Owner> {
    origin: RequestOrigin<Owner>,
    sent: bool,
    active: bool,
}
/// One wire sequence for independently owned logical controllers. All retained
/// entries are pending/retiring, bounded by the transport's in-flight limit.
pub struct ControlRequests<Owner> {
    next: u64,
    pending: BTreeMap<u64, Request<Owner>>,
}
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid control request routing",
    )
}
impl<Owner> Default for ControlRequests<Owner> {
    fn default() -> Self {
        Self {
            next: 0,
            pending: BTreeMap::new(),
        }
    }
}
impl<Owner: Copy + Eq> ControlRequests<Owner> {
    pub fn available(&self) -> usize {
        MAX_PENDING_REQUESTS - self.pending.len()
    }
    pub fn outbound(&mut self, owner: Owner, message: Message) -> io::Result<Option<Message>> {
        match message {
            Message::Request { id, method, params } => {
                let origin = RequestOrigin { owner, id };
                if id == 0
                    || self.pending.len() >= MAX_PENDING_REQUESTS
                    || self
                        .pending
                        .values()
                        .any(|request| request.origin == origin)
                {
                    return Err(invalid());
                }
                let wire = self.next.checked_add(1).ok_or_else(invalid)?;
                self.next = wire;
                self.pending.insert(
                    wire,
                    Request {
                        origin,
                        sent: false,
                        active: true,
                    },
                );
                Ok(Some(Message::Request {
                    id: wire,
                    method,
                    params,
                }))
            }
            Message::Cancel { id } => {
                let origin = RequestOrigin { owner, id };
                let wire = self
                    .pending
                    .iter()
                    .find_map(|(wire, request)| (request.origin == origin).then_some(*wire));
                if let Some(wire) = wire {
                    self.pending.remove(&wire);
                    Ok(Some(Message::Cancel { id: wire }))
                } else {
                    Ok(None)
                }
            }
            _ => Err(invalid()),
        }
    }
    pub fn sent(&mut self, id: u64) -> io::Result<()> {
        let request = self.pending.get_mut(&id).ok_or_else(invalid)?;
        if request.sent {
            return Err(invalid());
        }
        request.sent = true;
        Ok(())
    }
    pub fn expire(&mut self, id: u64) -> io::Result<RequestOrigin<Owner>> {
        let request = self.pending.get_mut(&id).ok_or_else(invalid)?;
        if !request.sent || !request.active {
            return Err(invalid());
        }
        request.active = false;
        Ok(request.origin)
    }
    pub fn response(&mut self, id: u64) -> io::Result<Option<RequestOrigin<Owner>>> {
        if id == 0 || id > self.next {
            return Err(invalid());
        }
        let Some(request) = self.pending.remove(&id) else {
            return Ok(None);
        };
        if !request.sent {
            return Err(invalid());
        }
        Ok(request.active.then_some(request.origin))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Debug, Clone, Copy, Eq, PartialEq)]
    enum RequestOwner {
        Document,
        Presence,
    }
    fn request(id: u64) -> Message {
        Message::Request {
            id,
            method: "fixture".into(),
            params: serde_json::Value::Null,
        }
    }
    fn wire(message: Option<Message>) -> u64 {
        let Some(Message::Request { id, .. }) = message else {
            panic!("missing request")
        };
        id
    }
    #[test]
    fn interleaved_controllers_route_equal_logical_ids_and_retire_late_replies() {
        let mut requests = ControlRequests::default();
        let document = wire(
            requests
                .outbound(RequestOwner::Document, request(1))
                .unwrap(),
        );
        let presence = wire(
            requests
                .outbound(RequestOwner::Presence, request(1))
                .unwrap(),
        );
        assert_eq!((document, presence), (1, 2));
        requests.sent(document).unwrap();
        requests.sent(presence).unwrap();
        assert_eq!(
            requests.response(presence).unwrap(),
            Some(RequestOrigin {
                owner: RequestOwner::Presence,
                id: 1
            })
        );
        assert_eq!(
            requests.expire(document).unwrap(),
            RequestOrigin {
                owner: RequestOwner::Document,
                id: 1
            }
        );
        assert_eq!(
            requests
                .outbound(RequestOwner::Document, Message::Cancel { id: 1 })
                .unwrap(),
            Some(Message::Cancel { id: document })
        );
        let retry = wire(
            requests
                .outbound(RequestOwner::Document, request(2))
                .unwrap(),
        );
        assert_eq!(retry, 3);
        assert_eq!(requests.response(document).unwrap(), None);
        assert_eq!(requests.response(presence).unwrap(), None);
        requests.sent(retry).unwrap();
        assert_eq!(
            requests.response(retry).unwrap(),
            Some(RequestOrigin {
                owner: RequestOwner::Document,
                id: 2
            })
        );
    }
    #[test]
    fn unsolicited_unsent_and_over_capacity_requests_fail_closed() {
        let mut requests = ControlRequests::default();
        assert!(requests.response(1).is_err());
        assert!(requests.response(0).is_err());
        let queued = wire(
            requests
                .outbound(RequestOwner::Document, request(1))
                .unwrap(),
        );
        assert!(requests.response(queued).is_err());
        for id in 2..=MAX_PENDING_REQUESTS as u64 + 1 {
            requests
                .outbound(RequestOwner::Document, request(id))
                .unwrap();
        }
        assert!(
            requests
                .outbound(RequestOwner::Presence, request(1))
                .is_err()
        );
        requests
            .outbound(RequestOwner::Document, Message::Cancel { id: 2 })
            .unwrap();
        assert!(
            requests
                .outbound(RequestOwner::Presence, request(1))
                .is_ok()
        );
    }
}
