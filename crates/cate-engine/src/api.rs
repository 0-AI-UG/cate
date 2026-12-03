use cate_protocol::{MethodSpec, Reply, RpcError, RpcErrorCode, RpcMethod, VersionInfo, api};
use cate_transport::{RpcRequest, RpcService};

/// Bootstrap recovery service. This does not compose workspace capabilities.
pub struct VersionService;

impl RpcService for VersionService {
    fn methods(&self) -> &'static [MethodSpec] {
        api::METHODS
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        let call = match api::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        match call {
            api::Call::Version(()) => match api::Version::reply(&VersionInfo::default()) {
                Ok(reply) => reply,
                Err(_) => Reply::Error(RpcError {
                    code: RpcErrorCode::Internal,
                    message: "could not encode version".into(),
                }),
            },
        }
    }
}
