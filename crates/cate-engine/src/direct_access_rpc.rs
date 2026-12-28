use crate::{DirectRuntimeAccess, PushRegistrationError, PushService};
use cate_model::EpochId;
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod, pairing::parse_direct_device_key, runtime_rpc as rpc,
};
use cate_transport::RpcRequest;
use std::{future::Future, io};

#[derive(Clone)]
pub(crate) struct DirectAccessService {
    pub epoch: EpochId,
    pub network: crate::direct_network::DirectNetwork,
    pub host_local: bool,
    /// The admitted client's device, which push registration belongs to.
    pub device: Option<String>,
}

impl DirectAccessService {
    pub async fn call(&self, request: RpcRequest) -> Reply {
        self.dispatch(request).await.unwrap_or_else(Reply::Error)
    }

    async fn dispatch(&self, request: RpcRequest) -> Result<Reply, RpcError> {
        match rpc::Call::decode(request.method, request.params)? {
            // The policy is the daemon's; a connection knows it under the
            // epoch of what it opened, a workspace or the machine.
            rpc::Call::DirectNetwork(()) => {
                let mut snapshot = self.network.snapshot(self.host_local);
                snapshot.epoch = self.epoch.clone();
                Ok(rpc::DirectNetwork::reply(&snapshot)
                    .expect("Direct network snapshot serializes"))
            }
            rpc::Call::SetDirectNetwork(request) => {
                // A paired device may turn Cate Connect on, and nothing else
                // (Electron `push.useCateConnect`).
                let turns_connect_on =
                    self.device.is_some() && request.mode == rpc::DirectNetworkMode::Connect;
                if !self.host_local && !turns_connect_on {
                    return Err(error(
                        RpcErrorCode::Unauthorized,
                        "Direct network policy requires a host session",
                    ));
                }
                self.require_epoch(&request.epoch)?;
                let mut current = self.network.snapshot(self.host_local);
                if !self.host_local && current.mode == request.mode {
                    current.epoch = self.epoch.clone();
                    return Ok(rpc::SetDirectNetwork::reply(&current)
                        .expect("Direct network snapshot serializes"));
                }
                let mut request = request;
                request.epoch = self.network.snapshot(self.host_local).epoch;
                let mut snapshot = self.network.set(request).await?;
                snapshot.epoch = self.epoch.clone();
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
                        can_manage: self.host_local,
                        approved_devices: Vec::new(),
                        devices: self.network.devices().list().to_vec(),
                        pending_invitation_id: None,
                    }
                };
                Ok(rpc::DirectAccess::reply(&snapshot).expect("Direct public snapshot serializes"))
            }
            rpc::Call::InviteDirectDevice(request) => {
                if !request.acknowledged {
                    return Err(error(
                        RpcErrorCode::InvalidRequest,
                        "The person sharing must confirm that whoever joins can use this computer as them",
                    ));
                }
                let access = self.host_access(&request.epoch)?;
                let (id, invitation) = access
                    .invite_portable_with_id(request.advertised_ip)
                    .map_err(map_error)?;
                let code = invitation
                    .to_code()
                    .map_err(io::Error::other)
                    .map_err(map_error)?;
                let reply = rpc::DirectInviteCode {
                    id,
                    code: code.to_string(),
                    same_network_problem: crate::server::same_network_problem(&[
                        invitation.endpoint.ip(),
                        invitation.direct.ip(),
                    ]),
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
                self.require_epoch(&request.epoch)?;
                let key = parse_direct_device_key(&request.device_key).ok_or_else(|| {
                    error(RpcErrorCode::InvalidRequest, "invalid Direct device key")
                })?;
                let changed = match self.network.access() {
                    Some(access) => access.revoke(&key).await,
                    None => self.network.remove(key).await?,
                }
                .map_err(map_error)?;
                Ok(rpc::RevokeDirectDevice::reply(&changed).expect("Direct revocation serializes"))
            }
            rpc::Call::DevicePushStatus(()) => {
                let sender = self.network.push_sender();
                let status =
                    self.push(move |push, device| Ok(push.status(device, sender.as_ref())))?;
                Ok(rpc::DevicePushStatus::reply(&status.await?).expect("push status serializes"))
            }
            rpc::Call::RegisterDevicePush(request) => {
                let sender = self.network.push_sender();
                let status = self.push(move |push, device| {
                    push.register(device, &request.target, &request.key, sender.as_ref())
                        .map_err(|cause| match cause {
                            PushRegistrationError::InvalidTarget => {
                                error(RpcErrorCode::InvalidRequest, "invalid push target")
                            }
                            PushRegistrationError::InvalidKey => {
                                error(RpcErrorCode::InvalidRequest, "invalid push key")
                            }
                            PushRegistrationError::Full => error(
                                RpcErrorCode::ResourceExhausted,
                                "too many push registrations",
                            ),
                            PushRegistrationError::Store(_) => push_store_failed(),
                        })
                })?;
                Ok(rpc::RegisterDevicePush::reply(&status.await?).expect("push status serializes"))
            }
            rpc::Call::UnregisterDevicePush(()) => {
                let sender = self.network.push_sender();
                let status = self.push(move |push, device| {
                    push.unregister(device, sender.as_ref())
                        .map_err(|_| push_store_failed())
                })?;
                Ok(rpc::UnregisterDevicePush::reply(&status.await?)
                    .expect("push status serializes"))
            }
            _ => Err(error(
                RpcErrorCode::MethodNotFound,
                "unknown Direct access method",
            )),
        }
    }

    /// Runs a push registration change for the calling device off the
    /// async workers.
    fn push<T: Send + 'static>(
        &self,
        change: impl FnOnce(&PushService, &str) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<impl Future<Output = Result<T, RpcError>>, RpcError> {
        let device = self.device.clone().ok_or_else(|| {
            error(
                RpcErrorCode::Unauthorized,
                "push registration requires a paired device",
            )
        })?;
        let push = self.network.push().cloned().ok_or_else(push_store_failed)?;
        Ok(async move {
            tokio::task::spawn_blocking(move || change(&push, &device))
                .await
                .map_err(|_| push_store_failed())?
        })
    }

    fn require_epoch(&self, epoch: &EpochId) -> Result<(), RpcError> {
        if epoch != &self.epoch {
            return Err(error(RpcErrorCode::Conflict, "Direct host runtime changed"));
        }
        Ok(())
    }

    fn host_access(&self, epoch: &EpochId) -> Result<DirectRuntimeAccess, RpcError> {
        self.require_epoch(epoch)?;
        self.network
            .access()
            .ok_or_else(|| error(RpcErrorCode::Gone, "Direct access is disabled"))
    }
}

fn push_store_failed() -> RpcError {
    error(RpcErrorCode::Internal, "push registrations are unavailable")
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
