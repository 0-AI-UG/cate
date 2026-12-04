use cate_model::EpochId;
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    pairing::{DirectInvitation, parse_direct_device_key},
    runtime_rpc as rpc,
};
use std::net::IpAddr;

pub enum DirectAccessCommand {
    Inspect,
    InspectNetwork,
    SetNetwork(rpc::DirectNetworkChange),
    Invite(rpc::DirectInviteRequest),
    Cancel(rpc::DirectCancelInvitationRequest),
    Revoke(rpc::DirectRevokeRequest),
}

pub enum DirectAccessResponse {
    Snapshot(rpc::DirectAccessSnapshot),
    Network(rpc::DirectNetworkSnapshot),
    Invited(rpc::DirectInviteCode),
    Cancelled(bool),
    Revoked(bool),
}

enum ReplyKind {
    Snapshot(EpochId),
    Network(EpochId),
    Invite {
        guest: [u8; 44],
        advertised_ip: Option<IpAddr>,
    },
    Cancel,
    Revoke,
}

impl DirectAccessCommand {
    fn request(self, id: u64, epoch: &EpochId) -> Option<(Message, ReplyKind)> {
        let (message, kind) = match self {
            Self::Inspect => (
                rpc::DirectAccess::request(id, &()),
                ReplyKind::Snapshot(epoch.clone()),
            ),
            Self::InspectNetwork => (
                rpc::DirectNetwork::request(id, &()),
                ReplyKind::Network(epoch.clone()),
            ),
            Self::SetNetwork(request) if request.epoch == *epoch => (
                rpc::SetDirectNetwork::request(id, &request),
                ReplyKind::Network(epoch.clone()),
            ),
            Self::Invite(request) if request.epoch == *epoch => {
                let guest = parse_direct_device_key(&request.device_key)?;
                (
                    rpc::InviteDirectDevice::request(id, &request),
                    ReplyKind::Invite {
                        guest,
                        advertised_ip: request.advertised_ip,
                    },
                )
            }
            Self::Revoke(request) if request.epoch == *epoch => {
                parse_direct_device_key(&request.device_key)?;
                (
                    rpc::RevokeDirectDevice::request(id, &request),
                    ReplyKind::Revoke,
                )
            }
            Self::Cancel(request) if request.epoch == *epoch => (
                rpc::CancelDirectInvitation::request(id, &request),
                ReplyKind::Cancel,
            ),
            Self::SetNetwork(_) | Self::Invite(_) | Self::Cancel(_) | Self::Revoke(_) => {
                return None;
            }
        };
        Some((message.ok()?, kind))
    }
}

#[derive(Default)]
pub(super) struct DirectAccessRequests {
    next: u64,
    queued: Option<(Message, ReplyKind)>,
    pending: Option<(u64, ReplyKind)>,
    cancel: Option<u64>,
    result: Option<Result<DirectAccessResponse, RpcError>>,
}

impl DirectAccessRequests {
    pub(super) fn queue(&mut self, command: DirectAccessCommand, epoch: &EpochId) -> bool {
        if self.queued.is_some() || self.pending.is_some() || self.result.is_some() {
            return false;
        }
        let Some(id) = self.next.checked_add(1) else {
            return false;
        };
        let Some(request) = command.request(id, epoch) else {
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
            unreachable!("Direct access queue holds a request")
        };
        self.pending = Some((*id, kind));
        Some(message)
    }

    pub(super) fn take_result(&mut self) -> Option<Result<DirectAccessResponse, RpcError>> {
        self.result.take()
    }

    pub(super) fn cancel(&mut self) {
        self.queued = None;
        self.result = None;
        if let Some((id, _)) = self.pending.take() {
            self.cancel = Some(id);
        }
    }

    pub(super) fn receive(&mut self, id: u64, reply: Reply) {
        if !matches!(self.pending, Some((pending, _)) if pending == id) {
            return;
        }
        let (_, kind) = self.pending.take().expect("matched Direct access request");
        self.result = Some(match reply {
            Reply::Ok(value) => kind.decode(value).ok_or_else(|| RpcError {
                code: RpcErrorCode::Internal,
                message: "invalid Direct access response".into(),
            }),
            Reply::Error(error) => Err(error),
        });
    }

    pub(super) fn expire(&mut self, id: u64) {
        if matches!(self.pending, Some((pending, _)) if pending == id) {
            self.cancel();
            self.result = Some(Err(RpcError {
                code: RpcErrorCode::DeadlineExceeded,
                message: "Direct access request expired".into(),
            }));
        }
    }
}

impl ReplyKind {
    fn decode(self, value: serde_json::Value) -> Option<DirectAccessResponse> {
        match self {
            Self::Snapshot(epoch) => {
                let snapshot = rpc::DirectAccess::decode_output(value).ok()?;
                (snapshot.epoch == epoch
                    && snapshot.pending_device.is_some()
                        == snapshot.pending_invitation_id.is_some())
                .then_some(DirectAccessResponse::Snapshot(snapshot))
            }
            Self::Network(epoch) => {
                let snapshot = rpc::DirectNetwork::decode_output(value).ok()?;
                (snapshot.epoch == epoch).then_some(DirectAccessResponse::Network(snapshot))
            }
            Self::Invite {
                guest,
                advertised_ip,
            } => {
                let code = rpc::InviteDirectDevice::decode_output(value).ok()?;
                let invitation = DirectInvitation::from_code(&code.code).ok()?;
                (invitation.guest_key == guest
                    && advertised_ip.is_none_or(|ip| invitation.direct.ip() == ip))
                .then_some(DirectAccessResponse::Invited(code))
            }
            Self::Cancel => rpc::CancelDirectInvitation::decode_output(value)
                .ok()
                .map(DirectAccessResponse::Cancelled),
            Self::Revoke => rpc::RevokeDirectDevice::decode_output(value)
                .ok()
                .map(DirectAccessResponse::Revoked),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(fill: u8) -> [u8; 44] {
        let mut key = [fill; 44];
        key[..12].copy_from_slice(&[
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 3, 33, 0,
        ]);
        key
    }

    fn invitation_reply(guest_key: [u8; 44]) -> Reply {
        let code = DirectInvitation {
            workspace: [1; 32],
            runtime_key: identity(2),
            guest_key,
            endpoint: "127.0.0.1:4000".parse().unwrap(),
            direct: "127.0.0.1:4001".parse().unwrap(),
            secret: [3; 32],
        }
        .to_code()
        .unwrap();
        rpc::InviteDirectDevice::reply(&rpc::DirectInviteCode {
            id: std::num::NonZeroU64::MIN,
            code: code.to_string(),
            same_network_problem: None,
        })
        .unwrap()
    }

    #[test]
    fn cancelled_invitation_cannot_deliver_its_code_to_the_next_request() {
        let epoch = EpochId::new("direct-access-fixture").unwrap();
        let guest = identity(4);
        let device_key = cate_protocol::pairing::format_direct_device_key(&guest).unwrap();
        let mut requests = DirectAccessRequests::default();
        assert!(requests.queue(
            DirectAccessCommand::Invite(rpc::DirectInviteRequest {
                epoch: epoch.clone(),
                device_key: device_key.clone(),
                advertised_ip: None,
            }),
            &epoch,
        ));
        assert!(
            matches!(requests.take_request(), Some(Message::Request { id: 1, method, .. }) if method == rpc::INVITE_DIRECT_DEVICE)
        );
        requests.cancel();
        assert!(requests.queue(
            DirectAccessCommand::Revoke(rpc::DirectRevokeRequest {
                epoch: epoch.clone(),
                device_key
            }),
            &epoch,
        ));
        assert_eq!(requests.take_request(), Some(Message::Cancel { id: 1 }));
        assert!(
            matches!(requests.take_request(), Some(Message::Request { id: 2, method, .. }) if method == rpc::REVOKE_DIRECT_DEVICE)
        );
        requests.receive(1, invitation_reply(guest));
        assert!(requests.take_result().is_none());
        requests.receive(2, rpc::RevokeDirectDevice::reply(&true).unwrap());
        assert!(matches!(
            requests.take_result(),
            Some(Ok(DirectAccessResponse::Revoked(true)))
        ));
    }

    #[test]
    fn invitation_rejects_stale_epoch_and_wrong_guest() {
        let epoch = EpochId::new("direct-access-fixture").unwrap();
        let device_key = cate_protocol::pairing::format_direct_device_key(&identity(4)).unwrap();
        let mut requests = DirectAccessRequests::default();
        let mut request = rpc::DirectInviteRequest {
            epoch: EpochId::new("previous-direct-access-fixture").unwrap(),
            device_key,
            advertised_ip: None,
        };
        assert!(!requests.queue(DirectAccessCommand::Invite(request.clone()), &epoch));
        assert!(requests.take_request().is_none());
        request.epoch = epoch.clone();
        assert!(requests.queue(DirectAccessCommand::Invite(request), &epoch));
        assert!(matches!(
            requests.take_request(),
            Some(Message::Request { id: 1, .. })
        ));
        requests.receive(1, invitation_reply(identity(5)));
        assert!(matches!(
            requests.take_result(),
            Some(Err(RpcError {
                code: RpcErrorCode::Internal,
                ..
            }))
        ));
    }
}
