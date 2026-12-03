use crate::{LocalClient, PresenceError, PresenceOwner, PresenceSession};
use cate_protocol::{
    Message, MethodSpec, Reply, RpcError, RpcErrorCode, RpcMethod, presence_rpc as rpc,
};
use cate_transport::{Frame, RpcRequest, RpcService, encode};

pub(crate) struct PresenceService {
    session: Result<PresenceSession, RpcError>,
}
impl PresenceService {
    pub(crate) fn new(owner: &PresenceOwner, client: Option<LocalClient>) -> Self {
        Self {
            session: match client {
                Some(client) => owner.session(client).map_err(failure),
                None => Err(RpcError {
                    code: RpcErrorCode::Unauthorized,
                    message: "workspace device admission required".into(),
                }),
            },
        }
    }
}
fn failure(error: PresenceError) -> RpcError {
    RpcError {
        code: match error {
            PresenceError::InvalidReport => RpcErrorCode::InvalidRequest,
            PresenceError::Capacity | PresenceError::Exhausted | PresenceError::AlreadyStarted => {
                RpcErrorCode::ResourceExhausted
            }
            PresenceError::ConcurrentPoll | PresenceError::Conflict => RpcErrorCode::Conflict,
            PresenceError::WrongRuntime => RpcErrorCode::Unauthorized,
            PresenceError::Stopped => RpcErrorCode::Gone,
            PresenceError::Poisoned => RpcErrorCode::Internal,
        },
        message: error.to_string(),
    }
}
fn reply<M: RpcMethod>(result: Result<M::Output, PresenceError>) -> Reply {
    let value = match result {
        Ok(value) => value,
        Err(error) => return Reply::Error(failure(error)),
    };
    let reply = match M::reply(&value) {
        Ok(reply) => reply,
        Err(_) => {
            return Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "could not encode presence".into(),
            });
        }
    };
    if encode(&Frame::Control(Message::Response {
        id: u64::MAX,
        reply: reply.clone(),
    }))
    .is_err()
    {
        return Reply::Error(RpcError {
            code: RpcErrorCode::ResourceExhausted,
            message: "presence exceeds control limit".into(),
        });
    }
    reply
}
impl RpcService for PresenceService {
    fn methods(&self) -> &'static [MethodSpec] {
        rpc::METHODS
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        let session = match &self.session {
            Ok(session) => session,
            Err(error) => return Reply::Error(error.clone()),
        };
        match call {
            rpc::Call::Update(report) => reply::<rpc::Update>(session.update(report)),
            rpc::Call::Poll(request) => reply::<rpc::Poll>(session.poll(request.after).await),
        }
    }
}
