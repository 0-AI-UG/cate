//! What a connection on the machine itself may call.
use super::workspaces::{Failure, Workspaces};
use crate::VersionService;
use cate_protocol::{
    MethodSpec, Reply, RpcError, RpcErrorCode, RpcMethod, api,
    workspaces_rpc::{self as rpc, WorkspaceRefusal},
};
use cate_transport::{RpcRequest, RpcService};
use std::time::Duration;

/// Answer an unchanged list before the caller's deadline ends.
const POLL: Duration = Duration::from_secs(25);

pub(super) struct MachineService(pub(super) Workspaces);

impl RpcService for MachineService {
    fn methods(&self) -> &'static [MethodSpec] {
        rpc::METHODS
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        if request.method == api::VERSION {
            return VersionService.call(request).await;
        }
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        let workspaces = &self.0;
        let reply = match call {
            rpc::Call::Version(_) => unreachable!("version dispatch"),
            rpc::Call::List(()) => rpc::List::reply(&workspaces.list()),
            rpc::Call::Poll(cursor) => {
                let mut changes = workspaces.changes();
                let changed = changes.wait_for(|revision| *revision != cursor.revision);
                let _ = tokio::time::timeout(POLL, changed).await;
                rpc::Poll::reply(&workspaces.list())
            }
            rpc::Call::Add(request) => match workspaces.add(&request.root).await {
                Ok(outcome) => rpc::Add::reply(&outcome),
                Err(failure) => return failed(failure),
            },
            rpc::Call::Rename(request) => {
                match workspaces.rename(&request.id, &request.name).await {
                    Ok(()) => rpc::Rename::reply(&()),
                    Err(failure) => return failed(failure),
                }
            }
            rpc::Call::Remove(request) => {
                match workspaces.remove(&request.id, request.stop).await {
                    Ok(()) => rpc::Remove::reply(&()),
                    Err(failure) => return failed(failure),
                }
            }
            rpc::Call::Close(request) => match workspaces.close(&request.id).await {
                Ok(()) => rpc::Close::reply(&()),
                Err(failure) => return failed(failure),
            },
        };
        reply.expect("workspaces reply serializes")
    }
}

fn failed(failure: Failure) -> Reply {
    let (code, message) = match failure {
        Failure::NotListed => (RpcErrorCode::Gone, WorkspaceRefusal::NotListed.to_string()),
        Failure::Invalid(message) => (RpcErrorCode::InvalidRequest, message),
        Failure::Conflict(message) => (RpcErrorCode::Conflict, message),
        Failure::Storage(message) => (RpcErrorCode::Internal, message),
    };
    Reply::Error(RpcError { code, message })
}
