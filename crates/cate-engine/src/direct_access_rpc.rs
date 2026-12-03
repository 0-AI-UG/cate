use crate::DirectRuntimeAccess;
use cate_model::EpochId;
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod, pairing::parse_direct_device_key, runtime_rpc as rpc,
};
use cate_transport::RpcRequest;
use std::io;

#[derive(Clone)]
pub(crate) struct DirectAccessService {
    pub epoch: EpochId,
    pub network: crate::direct_network::DirectNetwork,
    pub host_local: bool,
}

impl DirectAccessService {
    pub async fn call(&self, request: RpcRequest) -> Reply {
        self.dispatch(request).await.unwrap_or_else(Reply::Error)
    }

    async fn dispatch(&self, request: RpcRequest) -> Result<Reply, RpcError> {
        match rpc::Call::decode(request.method, request.params)? {
            rpc::Call::DirectNetwork(()) => Ok(rpc::DirectNetwork::reply(
                &self.network.snapshot(self.host_local),
            )
            .expect("Direct network snapshot serializes")),
            rpc::Call::SetDirectNetwork(request) => {
                if !self.host_local {
                    return Err(error(
                        RpcErrorCode::Unauthorized,
                        "Direct network policy requires a host session",
                    ));
                }
                let snapshot = self.network.set(request).await?;
                Ok(rpc::SetDirectNetwork::reply(&snapshot)
                    .expect("Direct network snapshot serializes"))
            }
            rpc::Call::DirectAccess(()) => {
                let snapshot = if let Some(access) = self
                    .network
                    .access()
                    .filter(|access| access.active_addr().is_some())
                {
                    access
                        .snapshot(self.epoch.clone(), self.host_local)
                        .map_err(map_error)?
                } else {
                    rpc::DirectAccessSnapshot {
                        epoch: self.epoch.clone(),
                        bound: None,
                        can_manage: false,
                        approved_devices: Vec::new(),
                        pending_device: None,
                        pending_invitation_id: None,
                    }
                };
                Ok(rpc::DirectAccess::reply(&snapshot).expect("Direct public snapshot serializes"))
            }
            rpc::Call::InviteDirectDevice(request) => {
                let (access, key) = self.host(&request.epoch, &request.device_key)?;
                let (id, invitation) = access
                    .invite_portable_with_id(&key, request.advertised_ip)
                    .map_err(map_error)?;
                let code = invitation
                    .to_code()
                    .map_err(io::Error::other)
                    .map_err(map_error)?;
                let reply = rpc::DirectInviteCode {
                    id,
                    code: code.to_string(),
                };
                Ok(rpc::InviteDirectDevice::reply(&reply).expect("Direct invitation serializes"))
            }
            rpc::Call::CancelDirectInvitation(request) => {
                let cancelled = self
                    .host_access(&request.epoch)?
                    .cancel_exact_invitation(request.id)
                    .map_err(map_error)?;
                Ok(rpc::CancelDirectInvitation::reply(&cancelled)
                    .expect("Direct invitation cancellation serializes"))
            }
            rpc::Call::RevokeDirectDevice(request) => {
                let (access, key) = self.host(&request.epoch, &request.device_key)?;
                let changed = access.revoke(&key).await.map_err(map_error)?;
                Ok(rpc::RevokeDirectDevice::reply(&changed).expect("Direct revocation serializes"))
            }
            _ => Err(error(
                RpcErrorCode::MethodNotFound,
                "unknown Direct access method",
            )),
        }
    }

    fn host(
        &self,
        epoch: &EpochId,
        public: &str,
    ) -> Result<(DirectRuntimeAccess, [u8; 44]), RpcError> {
        let access = self.host_access(epoch)?;
        let key = parse_direct_device_key(public)
            .ok_or_else(|| error(RpcErrorCode::InvalidRequest, "invalid Direct device key"))?;
        Ok((access, key))
    }

    fn host_access(&self, epoch: &EpochId) -> Result<DirectRuntimeAccess, RpcError> {
        if epoch != &self.epoch {
            return Err(error(RpcErrorCode::Conflict, "Direct host runtime changed"));
        }
        self.network
            .access()
            .ok_or_else(|| error(RpcErrorCode::Gone, "Direct access is disabled"))
    }
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn map_error(cause: io::Error) -> RpcError {
    match cause.kind() {
        io::ErrorKind::InvalidInput => error(
            RpcErrorCode::InvalidRequest,
            "invalid Direct invitation or device",
        ),
        io::ErrorKind::WouldBlock | io::ErrorKind::AlreadyExists => error(
            RpcErrorCode::Conflict,
            "a Direct access operation is already active",
        ),
        io::ErrorKind::BrokenPipe => error(RpcErrorCode::Gone, "Direct access is disabled"),
        _ => error(RpcErrorCode::Internal, "Direct access operation failed"),
    }
}
