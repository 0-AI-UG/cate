//! Redeeming a pairing code: at its address, and where nobody answers there,
//! through Cate Connect.

use super::{NO_WAY_THROUGH, SERVICE_FAILED, no_way, service_failure};
use crate::{
    DirectDialer, DirectIdentity, open_relay_route, pair_relay,
    rendezvous::{Rendezvous, pairing_ticket},
};
use aws_lc_rs::hmac;
use cate_protocol::{pairing::DirectInvitation, rendezvous::ConnectService};
use std::{io, net::SocketAddr, time::Duration};
use tokio::time::Instant;

/// Time for an answer at the invitation's address before asking Cate Connect.
const NEARBY_PROBE: Duration = Duration::from_secs(2);
const NOT_NEARBY: &str =
    "Not found on this network. To reach it from elsewhere, share it \"Anywhere\" on its machine.";
const NOT_OFFERED: &str =
    "The code was refused or expired, or its machine shares on its own network only.";

/// Present the invitation so the computer behind it admits `device`.
pub async fn redeem_anywhere(
    bind: SocketAddr,
    device: &DirectIdentity,
    invitation: &DirectInvitation,
    service: Option<&ConnectService>,
    deadline: Instant,
) -> io::Result<()> {
    let nearby = match service {
        Some(_) => deadline.min(Instant::now() + NEARBY_PROBE),
        None => deadline,
    };
    let presented = DirectDialer::redeem_invitation_with_probe_deadline(
        bind, device, invitation, nearby, deadline,
    )
    .await;
    match (presented, service) {
        (Err(error), Some(service)) if DirectDialer::is_reachability_timeout(&error) => {
            redeem_through(service, device, invitation, deadline).await
        }
        (Err(error), None) if DirectDialer::is_reachability_timeout(&error) => {
            Err(io::Error::new(io::ErrorKind::TimedOut, NOT_NEARBY))
        }
        (presented, _) => presented,
    }
}

async fn redeem_through(
    service: &ConnectService,
    device: &DirectIdentity,
    invitation: &DirectInvitation,
    deadline: Instant,
) -> io::Result<()> {
    let runtime = invitation.runtime_key;
    let pin = DirectIdentity::public_key_from_raw(&service.key);
    let ticket = pairing_ticket(&invitation.secret, &invitation.workspace, runtime)?;
    let offer = Rendezvous::new(service.rendezvous(), pin, device.clone())
        .request_pairing(invitation.workspace, runtime, ticket, deadline)
        .await
        .map_err(|error| service_failure(&error))?
        // The service does not say which: it answers strangers alike.
        .ok_or_else(|| no_way(NOT_OFFERED))?;
    if !offer.pairing || device.public_key().last_chunk() != Some(&offer.device_key) {
        return Err(no_way(SERVICE_FAILED));
    }
    let stream = open_relay_route(service.relay(), pin, device, offer.route, deadline)
        .await
        .map_err(|_| no_way(NO_WAY_THROUGH))?;
    pair_relay(
        stream,
        device,
        runtime,
        |binding| {
            let key = hmac::Key::new(hmac::HMAC_SHA256, &invitation.secret);
            let tag = hmac::sign(&key, &invitation.proof_message(binding));
            let mut proof = [0; 32];
            proof.copy_from_slice(tag.as_ref());
            proof
        },
        deadline,
    )
    .await
}

/// Why pairing failed, in Electron's words.
pub fn pairing_failure(error: io::Error) -> io::Error {
    use io::ErrorKind as Kind;
    let message = match error.kind() {
        // Already said in words.
        Kind::NetworkUnreachable => return error,
        Kind::TimedOut if error.to_string() == NOT_NEARBY => return error,
        Kind::TimedOut => "The workspace did not answer in time.",
        Kind::PermissionDenied => "The code was refused or expired. Ask for a new one.",
        Kind::InvalidData => "The workspace that answered is not the one in the code.",
        Kind::UnexpectedEof
        | Kind::ConnectionReset
        | Kind::ConnectionAborted
        | Kind::ConnectionRefused
        | Kind::NotConnected
        | Kind::BrokenPipe => "The workspace closed the connection.",
        _ => "Could not reach the workspace.",
    };
    let kind = match error.kind() {
        Kind::InvalidData => Kind::PermissionDenied,
        kind => kind,
    };
    io::Error::new(kind, message)
}
