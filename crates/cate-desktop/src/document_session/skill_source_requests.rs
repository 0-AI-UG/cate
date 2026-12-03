use cate_protocol::{Message, Reply, RpcError, RpcErrorCode, RpcMethod, skill_rpc as rpc};

#[derive(Clone)]
pub enum SkillSourceCommand {
    List,
    Add(rpc::SkillSourceSpec),
    Remove(rpc::RemoveSkillSource),
    Refresh(rpc::RefreshSkillSource),
}

#[derive(Debug, PartialEq, Eq)]
pub enum SkillSourceResponse {
    List(rpc::SkillSources),
    Added(rpc::SkillSource),
    Removed(bool),
    Refreshed(u32),
}

#[derive(Clone, Copy)]
enum ReplyKind {
    List,
    Add,
    Remove,
    Refresh,
}

impl SkillSourceCommand {
    fn request(self, id: u64) -> Option<(Message, ReplyKind)> {
        let (message, kind) = match self {
            Self::List => (rpc::Sources::request(id, &()), ReplyKind::List),
            Self::Add(spec) => (rpc::AddSource::request(id, &spec), ReplyKind::Add),
            Self::Remove(request) => (rpc::RemoveSource::request(id, &request), ReplyKind::Remove),
            Self::Refresh(request) => (
                rpc::RefreshSource::request(id, &request),
                ReplyKind::Refresh,
            ),
        };
        Some((message.ok()?, kind))
    }
}

#[derive(Default)]
pub(super) struct SkillSourceRequests {
    next: u64,
    queued: Option<(Message, ReplyKind)>,
    pending: Option<(u64, ReplyKind)>,
    cancel: Option<u64>,
    result: Option<Result<SkillSourceResponse, RpcError>>,
}

impl SkillSourceRequests {
    pub(super) fn queue(&mut self, command: SkillSourceCommand) -> bool {
        if self.queued.is_some() || self.pending.is_some() || self.result.is_some() {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let Some(request) = command.request(id) else {
            return false;
        };
        self.next = id;
        self.queued = Some(request);
        true
    }

    pub(super) fn take_request(&mut self) -> Option<Message> {
        if let Some(id) = self.cancel.take() {
            return Some(Message::Cancel { id });
        }
        let (message, kind) = self.queued.take()?;
        let Message::Request { id, .. } = &message else {
            unreachable!("skill source queue holds a request")
        };
        self.pending = Some((*id, kind));
        Some(message)
    }

    pub(super) fn take_result(&mut self) -> Option<Result<SkillSourceResponse, RpcError>> {
        self.result.take()
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        let Some((pending, kind)) = self.pending else {
            return;
        };
        if id != pending {
            return;
        }
        self.pending = None;
        self.result = Some(match reply {
            Reply::Ok(value) => match kind {
                ReplyKind::List => {
                    rpc::Sources::decode_output(value).map(SkillSourceResponse::List)
                }
                ReplyKind::Add => {
                    rpc::AddSource::decode_output(value).map(SkillSourceResponse::Added)
                }
                ReplyKind::Remove => {
                    rpc::RemoveSource::decode_output(value).map(SkillSourceResponse::Removed)
                }
                ReplyKind::Refresh => {
                    rpc::RefreshSource::decode_output(value).map(SkillSourceResponse::Refreshed)
                }
            }
            .map_err(|_| RpcError {
                code: RpcErrorCode::Internal,
                message: "invalid skill source response".into(),
            }),
            Reply::Error(error) => Err(error),
        });
    }

    pub(super) fn expire(&mut self, id: u64) {
        if self.pending.is_some_and(|(pending, _)| pending == id) {
            self.pending = None;
            self.cancel = Some(id);
            self.result = Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: "skill source request expired".into(),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_refresh_is_retired_before_a_new_typed_request() {
        let mut controller = SkillSourceRequests::default();
        let id = "00000000-0000-4000-8000-000000000001".to_owned();
        assert!(controller.queue(SkillSourceCommand::Refresh(rpc::RefreshSkillSource { id })));
        assert!(!controller.queue(SkillSourceCommand::List));
        assert!(matches!(
            controller.take_request(),
            Some(Message::Request { id: 1, method, .. }) if method == rpc::REFRESH_SOURCE
        ));
        controller.expire(1);
        assert!(matches!(
            controller.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                ..
            }))
        ));
        assert!(controller.queue(SkillSourceCommand::List));
        assert_eq!(controller.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(matches!(
            controller.take_request(),
            Some(Message::Request { id: 2, method, .. }) if method == rpc::SOURCES
        ));
        controller.receive(1, rpc::RefreshSource::reply(&3).unwrap());
        assert!(controller.take_result().is_none());
        let sources = rpc::SkillSources::default();
        controller.receive(2, rpc::Sources::reply(&sources).unwrap());
        assert_eq!(
            controller.take_result(),
            Some(Ok(SkillSourceResponse::List(sources)))
        );
    }
}
