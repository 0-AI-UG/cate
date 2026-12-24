use super::{ApprovedDevices, RelayAttachment};
use crate::server::direct::NetworkAdmission;
use cate_protocol::{
    relay_admission::RouteId,
    rendezvous::{EndpointList, POLL_SECONDS, WorkspaceScope},
};
use cate_transport::{DirectIdentity, open_relay_route, rendezvous::Rendezvous};
use std::{collections::VecDeque, io, net::SocketAddr, time::Duration};
use tokio::{
    sync::{Notify, mpsc, watch},
    time::{Instant, sleep_until},
};

const POLL_PAUSE: Duration = Duration::from_secs(1);
const REQUEST: Duration = Duration::from_secs(5);
// The service holds a poll until an offer arrives.
const POLL: Duration = Duration::from_secs(POLL_SECONDS + 5);
// At most one offer is inspected per poll interval. Keep more than one
// minute of recent IDs without letting service traffic grow runtime state.
const RECENT_ROUTES: usize = 64;

#[derive(Clone, Copy)]
pub(in crate::server::direct) struct RelayConfig {
    address: SocketAddr,
    pin: [u8; 44],
}

impl RelayConfig {
    pub(in crate::server::direct) fn new(address: SocketAddr, pin: [u8; 44]) -> io::Result<Self> {
        if !(EndpointList {
            quic: vec![address],
        })
        .valid()
            || !DirectIdentity::valid_public_key(&pin)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid relay service address or pin",
            ));
        }
        Ok(Self { address, pin })
    }
}

pub(super) async fn receive(
    rendezvous: &Rendezvous,
    scope: WorkspaceScope,
    identity: &DirectIdentity,
    relay: RelayConfig,
    approved: watch::Receiver<ApprovedDevices>,
    attachments: mpsc::Sender<RelayAttachment>,
    unregistered: &Notify,
) {
    let mut recent = VecDeque::with_capacity(RECENT_ROUTES);
    loop {
        let started = Instant::now();
        let polled = rendezvous.next_relay(scope, started + POLL).await;
        // The service restarted or lost the lease.
        if matches!(&polled, Err(error) if error.kind() == io::ErrorKind::NotFound) {
            unregistered.notify_one();
        }
        if let Ok(Some(offer)) = polled
            // No relayed pairing is offered yet.
            && !offer.pairing
            && remember(&mut recent, offer.route)
            && let Some(mut admission) = approved_offer(&approved, &offer.device_key)
            && let Ok(permit) = attachments.try_reserve()
        {
            let opened = tokio::select! {
                biased;
                _ = admission.revoked() => None,
                result = open_relay_route(relay.address, relay.pin, identity, offer.route, Instant::now() + REQUEST) => result.ok(),
            };
            if let Some(stream) = opened {
                permit.send(RelayAttachment::Multiplexed {
                    stream: Box::new(stream),
                    offer: Some(admission),
                });
            }
        }
        sleep_until(started + POLL_PAUSE).await;
    }
}

fn approved_offer(
    approved: &watch::Receiver<ApprovedDevices>,
    device_key: &[u8; 32],
) -> Option<NetworkAdmission> {
    let approved_keys = approved.borrow();
    let (key, grant) = approved_keys
        .iter()
        .find(|(key, _)| key.last_chunk::<32>() == Some(device_key))?;
    Some(NetworkAdmission {
        key: *key,
        grant: grant.clone(),
        approved: approved.clone(),
    })
}

fn remember(recent: &mut VecDeque<RouteId>, route: RouteId) -> bool {
    if recent.contains(&route) {
        return false;
    }
    if recent.len() == RECENT_ROUTES {
        recent.pop_front();
    }
    recent.push_back(route);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn offers_require_the_current_grant_and_revocation_fences_reapproval() {
        let (sender, approved) = watch::channel(ApprovedDevices::new());
        let (_, secret) = cate_foundation::SigningKey::generate().unwrap();
        let identity = DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap();
        let key = *identity.public_key();
        let raw = key.last_chunk::<32>().unwrap();
        assert!(approved_offer(&approved, raw).is_none());
        sender.send_modify(|approved| {
            approved.insert(key, Arc::new(()));
        });
        let mut offer = approved_offer(&approved, raw).unwrap();
        assert_eq!(offer.key, key);
        assert!(offer.active());
        assert!(approved_offer(&approved, &[0; 32]).is_none());
        sender.send_replace(ApprovedDevices::new());
        sender.send_modify(|approved| {
            approved.insert(key, Arc::new(()));
        });
        offer.revoked().await;
        assert!(!offer.active());
        assert!(approved_offer(&approved, raw).unwrap().active());
    }

    #[test]
    fn recent_offers_are_bounded_and_duplicate_routes_are_rejected() {
        let mut recent = VecDeque::new();
        for value in 0..=RECENT_ROUTES as u8 {
            assert!(remember(&mut recent, [value; 32]));
        }
        assert_eq!(recent.len(), RECENT_ROUTES);
        assert_eq!(recent.front(), Some(&[1; 32]));
        assert!(!remember(&mut recent, [1; 32]));
        assert!(!remember(&mut recent, [RECENT_ROUTES as u8; 32]));
    }
}
