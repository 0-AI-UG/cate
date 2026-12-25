//! Live registrations, kept in memory only. Runtimes register again after a
//! restart of the service.

use crate::limits::{Limits, lock};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use cate_protocol::rendezvous::{
    EndpointList, LEASE_SECONDS, PairingRouteRequest, PairingTicket, RelayOffer, RuntimeKey,
    RuntimeRegistration, WorkspaceLookup, WorkspaceScope,
};
use std::{
    collections::{BTreeMap, VecDeque},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, futures::OwnedNotified},
    time::Instant,
};

const LEASE: Duration = Duration::from_secs(LEASE_SECONDS);

type Name = (RuntimeKey, WorkspaceScope);

struct Pairing {
    ticket: PairingTicket,
    routes_left: u32,
}

struct Registration {
    address: IpAddr,
    endpoints: EndpointList,
    devices: Vec<RuntimeKey>,
    pairing: Option<Pairing>,
    expires: Instant,
    offers: VecDeque<(RelayOffer, Instant)>,
    changed: Arc<Notify>,
    poll: u64,
}

pub(crate) struct Registry {
    limits: Limits,
    live: Mutex<BTreeMap<Name, Registration>>,
}

/// A bound was reached. The caller may retry later.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Busy;

pub(crate) enum Polled {
    Unregistered,
    Offer(RelayOffer),
    /// A newer poll took over.
    Replaced,
    Wait(OwnedNotified),
}

/// What a peer without a runtime's key asks a route with.
pub(crate) enum Claim<'a> {
    Grant(&'a WorkspaceLookup),
    Ticket(&'a PairingRouteRequest),
}

impl Claim<'_> {
    fn name(&self) -> Name {
        match self {
            Self::Grant(lookup) => (lookup.runtime_key, lookup.workspace),
            Self::Ticket(request) => (request.runtime_key, request.workspace),
        }
    }
}

impl Registry {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            limits,
            live: Mutex::default(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        lock(&self.live).len()
    }

    pub(crate) fn sweep(&self) {
        let now = Instant::now();
        lock(&self.live).retain(|_, entry| entry.expires > now);
    }

    pub(crate) fn register(
        &self,
        runtime: RuntimeKey,
        address: IpAddr,
        registration: RuntimeRegistration,
    ) -> Result<(), Busy> {
        let now = Instant::now();
        let name = (runtime, registration.workspace);
        let mut live = lock(&self.live);
        if live.get(&name).is_none_or(|entry| entry.address != address) {
            live.retain(|_, entry| entry.expires > now);
            let of_address = live
                .iter()
                .filter(|(other, entry)| **other != name && entry.address == address)
                .count();
            let of_key = live
                .range((runtime, [0; 32])..=(runtime, [255; 32]))
                .filter(|(other, _)| **other != name)
                .count();
            if of_address >= self.limits.registrations_per_address
                || of_key >= self.limits.registrations_per_key
                || (live.len() >= self.limits.registrations && !live.contains_key(&name))
            {
                return Err(Busy);
            }
        }
        let former = live.remove(&name).filter(|entry| entry.expires > now);
        let pairing = registration.pairing.map(|ticket| Pairing {
            ticket,
            // A refresh does not renew what the ticket has used up.
            routes_left: match former.as_ref().and_then(|entry| entry.pairing.as_ref()) {
                Some(pairing) if pairing.ticket == ticket => pairing.routes_left,
                _ => self.limits.pairing_routes,
            },
        });
        let (mut offers, changed, poll, same_ticket) = match former {
            Some(entry) => {
                let same = entry.pairing.map(|pairing| pairing.ticket) == registration.pairing;
                (entry.offers, entry.changed, entry.poll, same)
            }
            None => (VecDeque::new(), Arc::default(), 0, false),
        };
        offers.retain(|(offer, _)| {
            if offer.pairing {
                same_ticket
            } else {
                registration.devices.contains(&offer.device_key)
            }
        });
        live.insert(
            name,
            Registration {
                address,
                endpoints: registration.endpoints,
                devices: registration.devices,
                pairing,
                expires: now + LEASE,
                offers,
                changed,
                poll,
            },
        );
        Ok(())
    }

    pub(crate) fn withdraw(&self, runtime: RuntimeKey, workspace: WorkspaceScope) {
        if let Some(entry) = lock(&self.live).remove(&(runtime, workspace)) {
            entry.changed.notify_waiters();
        }
    }

    /// Whether this key has any live registration.
    pub(crate) fn registered(&self, runtime: RuntimeKey) -> bool {
        let now = Instant::now();
        lock(&self.live)
            .range((runtime, [0; 32])..=(runtime, [255; 32]))
            .any(|(_, entry)| entry.expires > now)
    }

    /// `None` alike for an absent, expired and ungranted workspace.
    pub(crate) fn lookup(
        &self,
        device: RuntimeKey,
        lookup: &WorkspaceLookup,
    ) -> Option<EndpointList> {
        lock(&self.live)
            .get(&(lookup.runtime_key, lookup.workspace))
            .filter(|entry| entry.expires > Instant::now() && entry.devices.contains(&device))
            .map(|entry| entry.endpoints.clone())
    }

    /// Queue an offer for the runtime after `issue` made its route. `None` as
    /// for [`Self::lookup`].
    pub(crate) fn offer(
        &self,
        device: RuntimeKey,
        claim: &Claim<'_>,
        issue: impl FnOnce() -> Result<[u8; 32], Busy>,
    ) -> Result<Option<RelayOffer>, Busy> {
        let now = Instant::now();
        let name = claim.name();
        let mut live = lock(&self.live);
        let Some(entry) = live
            .get_mut(&name)
            .filter(|entry| entry.expires > now && device != name.0)
        else {
            return Ok(None);
        };
        let pairing = match claim {
            Claim::Grant(_) if entry.devices.contains(&device) => false,
            Claim::Ticket(request)
                if entry.pairing.as_ref().is_some_and(|pairing| {
                    verify_slices_are_equal(&pairing.ticket, &request.ticket).is_ok()
                }) =>
            {
                true
            }
            _ => return Ok(None),
        };
        entry
            .offers
            .retain(|(offer, expires)| *expires > now && offer.device_key != device);
        if entry.offers.len() >= self.limits.offers {
            return Err(Busy);
        }
        let ticket = entry.pairing.as_mut().filter(|_| pairing);
        if ticket
            .as_ref()
            .is_some_and(|ticket| ticket.routes_left == 0)
        {
            return Err(Busy);
        }
        let offer = RelayOffer {
            route: issue()?,
            device_key: device,
            pairing,
        };
        if let Some(ticket) = ticket {
            ticket.routes_left -= 1;
        }
        entry
            .offers
            .push_back((offer.clone(), now + self.limits.route_lifetime));
        entry.changed.notify_waiters();
        Ok(Some(offer))
    }

    /// Start a poll. It ends the runtime's earlier poll for this workspace.
    pub(crate) fn begin_poll(&self, runtime: RuntimeKey, workspace: WorkspaceScope) -> Option<u64> {
        let mut live = lock(&self.live);
        let entry = live
            .get_mut(&(runtime, workspace))
            .filter(|entry| entry.expires > Instant::now())?;
        entry.poll += 1;
        entry.changed.notify_waiters();
        Some(entry.poll)
    }

    pub(crate) fn poll(&self, runtime: RuntimeKey, workspace: WorkspaceScope, poll: u64) -> Polled {
        let now = Instant::now();
        let mut live = lock(&self.live);
        let Some(entry) = live
            .get_mut(&(runtime, workspace))
            .filter(|entry| entry.expires > now)
        else {
            return Polled::Unregistered;
        };
        if entry.poll != poll {
            return Polled::Replaced;
        }
        while let Some((offer, expires)) = entry.offers.pop_front() {
            if expires > now {
                return Polled::Offer(offer);
            }
        }
        // Created under the lock, so no change is missed before it is awaited.
        Polled::Wait(entry.changed.clone().notified_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNTIME: RuntimeKey = [1; 32];
    const DEVICE: RuntimeKey = [2; 32];
    const GUEST: RuntimeKey = [3; 32];
    const SCOPE: WorkspaceScope = [4; 32];
    const TICKET: PairingTicket = [5; 32];

    fn address() -> IpAddr {
        "192.0.2.1".parse().unwrap()
    }

    fn registration(devices: &[RuntimeKey], pairing: Option<PairingTicket>) -> RuntimeRegistration {
        RuntimeRegistration {
            workspace: SCOPE,
            endpoints: EndpointList {
                quic: vec!["192.0.2.1:4444".parse().unwrap()],
            },
            devices: devices.to_vec(),
            pairing,
        }
    }

    fn lookup() -> WorkspaceLookup {
        WorkspaceLookup {
            runtime_key: RUNTIME,
            workspace: SCOPE,
        }
    }

    fn ticket() -> PairingRouteRequest {
        PairingRouteRequest {
            runtime_key: RUNTIME,
            workspace: SCOPE,
            ticket: TICKET,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_registration_names_its_key_and_a_new_one_withdraws_devices_and_offers() {
        let registry = Registry::new(Limits::default());
        // A stranger taking the same scope changes nothing for the runtime.
        registry
            .register(GUEST, address(), registration(&[GUEST], None))
            .unwrap();
        assert_eq!(registry.lookup(GUEST, &lookup()), None);
        registry
            .register(RUNTIME, address(), registration(&[DEVICE], None))
            .unwrap();
        assert!(registry.lookup(DEVICE, &lookup()).is_some());
        assert_eq!(registry.lookup(GUEST, &lookup()), None);

        let claim = lookup();
        assert!(
            registry
                .offer(DEVICE, &Claim::Grant(&claim), || Ok([9; 32]))
                .unwrap()
                .is_some()
        );
        registry
            .register(RUNTIME, address(), registration(&[], None))
            .unwrap();
        assert_eq!(registry.lookup(DEVICE, &lookup()), None);
        let poll = registry.begin_poll(RUNTIME, SCOPE).unwrap();
        assert!(matches!(
            registry.poll(RUNTIME, SCOPE, poll),
            Polled::Wait(_)
        ));

        registry
            .register(RUNTIME, address(), registration(&[DEVICE], None))
            .unwrap();
        tokio::time::advance(LEASE).await;
        assert_eq!(registry.lookup(DEVICE, &lookup()), None);
        assert!(registry.begin_poll(RUNTIME, SCOPE).is_none());
        registry.sweep();
        assert_eq!(registry.len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_ticket_opens_a_bounded_number_of_routes_across_refreshes() {
        let registry = Registry::new(Limits {
            pairing_routes: 2,
            ..Limits::default()
        });
        let request = ticket();
        let ask = || registry.offer(GUEST, &Claim::Ticket(&request), || Ok([9; 32]));
        registry
            .register(RUNTIME, address(), registration(&[], None))
            .unwrap();
        assert_eq!(ask(), Ok(None));
        for _ in 0..2 {
            registry
                .register(RUNTIME, address(), registration(&[], Some(TICKET)))
                .unwrap();
            assert!(ask().unwrap().unwrap().pairing);
        }
        registry
            .register(RUNTIME, address(), registration(&[], Some(TICKET)))
            .unwrap();
        assert_eq!(ask(), Err(Busy));
        let wrong = PairingRouteRequest {
            ticket: [0; 32],
            ..ticket()
        };
        assert_eq!(
            registry.offer(GUEST, &Claim::Ticket(&wrong), || Ok([9; 32])),
            Ok(None)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_newest_poll_gets_each_offer_once_and_expired_offers_are_dropped() {
        let registry = Registry::new(Limits::default());
        registry
            .register(RUNTIME, address(), registration(&[DEVICE], None))
            .unwrap();
        let old = registry.begin_poll(RUNTIME, SCOPE).unwrap();
        let Polled::Wait(changed) = registry.poll(RUNTIME, SCOPE, old) else {
            panic!("no offer yet");
        };
        let new = registry.begin_poll(RUNTIME, SCOPE).unwrap();
        changed.await;
        assert!(matches!(
            registry.poll(RUNTIME, SCOPE, old),
            Polled::Replaced
        ));
        let claim = lookup();
        let ask = |route| registry.offer(DEVICE, &Claim::Grant(&claim), move || Ok([route; 32]));
        ask(1).unwrap().unwrap();
        ask(2).unwrap().unwrap();
        assert!(matches!(
            registry.poll(RUNTIME, SCOPE, new),
            Polled::Offer(offer) if offer.route == [2; 32]
        ));
        assert!(matches!(
            registry.poll(RUNTIME, SCOPE, new),
            Polled::Wait(_)
        ));
        ask(3).unwrap().unwrap();
        tokio::time::advance(Limits::default().route_lifetime).await;
        assert!(matches!(
            registry.poll(RUNTIME, SCOPE, new),
            Polled::Wait(_)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn registrations_are_bounded_per_key_per_address_and_in_total() {
        let registry = Registry::new(Limits {
            registrations: 3,
            registrations_per_address: 2,
            registrations_per_key: 1,
            ..Limits::default()
        });
        let other: IpAddr = "192.0.2.2".parse().unwrap();
        let scoped = |scope: u8| RuntimeRegistration {
            workspace: [scope; 32],
            ..registration(&[], None)
        };
        registry.register([1; 32], address(), scoped(1)).unwrap();
        assert_eq!(registry.register([1; 32], other, scoped(2)), Err(Busy));
        registry.register([2; 32], address(), scoped(1)).unwrap();
        assert_eq!(registry.register([3; 32], address(), scoped(1)), Err(Busy));
        registry.register([3; 32], other, scoped(1)).unwrap();
        assert_eq!(registry.register([4; 32], other, scoped(1)), Err(Busy));
        // A refresh always fits, also from a new address with room.
        registry.register([1; 32], address(), scoped(1)).unwrap();
        registry.register([1; 32], other, scoped(1)).unwrap();
    }
}
