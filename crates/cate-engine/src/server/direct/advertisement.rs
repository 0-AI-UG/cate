use super::{ApprovedDevices, RelayAttachment, RelayStream};
use cate_protocol::{
    rendezvous::{
        ConnectService, EndpointList, LEASE_SECONDS, MAX_ENDPOINTS, PairingTicket, RuntimeKey,
        RuntimeRegistration, WorkspaceScope,
    },
    runtime_rpc::ConnectState,
};
use cate_transport::{DirectIdentity, rendezvous::Rendezvous};
use nix::{ifaddrs::getifaddrs, net::if_::InterfaceFlags};
use std::{
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{Notify, mpsc, watch},
    time::{Instant, MissedTickBehavior, interval, sleep},
};

const REFRESH: Duration = Duration::from_secs(LEASE_SECONDS / 2);
const RETRY: Duration = Duration::from_secs(5);
const REQUEST: Duration = Duration::from_secs(5);
const WITHDRAW: Duration = Duration::from_secs(1);
const NETWORK_CHECK: Duration = Duration::from_secs(2);
/// A clock this far ahead of the timer means the machine slept.
const SLEPT: Duration = Duration::from_secs(5);

mod offers;
pub(in crate::server::direct) use offers::RelayConfig;

#[derive(Clone)]
pub(super) struct Config {
    service_address: String,
    service_pin: [u8; 44],
    workspace: WorkspaceScope,
    endpoints: Endpoints,
    relay: Option<RelayConfig>,
}

#[derive(Clone)]
enum Endpoints {
    Fixed(EndpointList),
    /// This port on every address the machine has now.
    Interfaces(u16),
}

impl Endpoints {
    fn now(&self) -> EndpointList {
        match self {
            Self::Fixed(endpoints) => endpoints.clone(),
            Self::Interfaces(port) => EndpointList {
                quic: reachable_addresses()
                    .into_iter()
                    .map(|ip| SocketAddr::new(ip, *port))
                    .collect(),
            },
        }
    }
}

/// The IPv4 addresses other machines may reach this one at. A machine without
/// a network has only itself.
pub(super) fn reachable_addresses() -> Vec<IpAddr> {
    let mut found = Vec::new();
    for entry in getifaddrs().into_iter().flatten() {
        let ip = entry
            .address
            .as_ref()
            .and_then(|address| address.as_sockaddr_in())
            .map(|address| address.ip());
        if let Some(ip) = ip
            && entry.flags.contains(InterfaceFlags::IFF_UP)
            && !ip.is_loopback()
            && !ip.is_link_local()
            && !ip.is_unspecified()
            && !found.contains(&IpAddr::V4(ip))
        {
            found.push(IpAddr::V4(ip));
        }
    }
    found.truncate(MAX_ENDPOINTS);
    if found.is_empty() {
        found.push(Ipv4Addr::LOCALHOST.into());
    }
    found
}

/// The invitation unknown guests may ask the service for a route with.
#[derive(Clone)]
pub(super) struct PendingPairing {
    pub(super) ticket: PairingTicket,
    /// Takes the relayed streams of its guests.
    pub(super) guests: mpsc::Sender<RelayStream>,
}

/// What the service holds of this runtime, as far as the runtime knows.
#[derive(Clone, Default)]
pub(super) struct Published {
    pub(super) state: ConnectState,
    pub(super) devices: Vec<RuntimeKey>,
    /// The service pushes go through while access is by Cate Connect, and
    /// whether it sends them.
    pub(super) service: Option<Rendezvous>,
    pub(super) push: bool,
}

impl Config {
    pub(super) fn scope(&self) -> WorkspaceScope {
        self.workspace
    }

    /// The address its registration names, if it does not follow the machine's.
    pub(super) fn advertised(&self) -> Option<IpAddr> {
        match &self.endpoints {
            Endpoints::Fixed(endpoints) => Some(endpoints.quic[0].ip()),
            Endpoints::Interfaces(_) => None,
        }
    }

    /// The service lets exactly the devices approved now look this runtime up.
    fn registration(
        &self,
        approved: &ApprovedDevices,
        pairing: Option<&PendingPairing>,
    ) -> RuntimeRegistration {
        RuntimeRegistration {
            workspace: self.workspace,
            endpoints: self.endpoints.now(),
            devices: approved
                .keys()
                .filter_map(|key| key.last_chunk::<32>().copied())
                .collect::<Vec<RuntimeKey>>(),
            pairing: pairing.map(|pairing| pairing.ticket),
        }
    }

    pub(super) fn new(
        service_address: SocketAddr,
        service_pin: [u8; 44],
        scope: WorkspaceScope,
        endpoint: SocketAddr,
        relay: Option<RelayConfig>,
    ) -> io::Result<Self> {
        let endpoints = EndpointList {
            quic: vec![endpoint],
        };
        if !endpoints.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "rendezvous requires a concrete advertised QUIC address",
            ));
        }
        if !DirectIdentity::valid_public_key(&service_pin)
            || service_address.ip().is_unspecified()
            || service_address.port() == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid rendezvous service address or pin",
            ));
        }
        Ok(Self {
            service_address: service_address.to_string(),
            service_pin,
            workspace: scope,
            endpoints: Endpoints::Fixed(endpoints),
            relay,
        })
    }

    /// Access from anywhere for the listener on `port`. `advertised` names one
    /// address instead of the machine's own.
    pub(super) fn connect(
        service: &ConnectService,
        scope: WorkspaceScope,
        port: u16,
        advertised: Option<IpAddr>,
    ) -> Self {
        let pin = DirectIdentity::public_key_from_raw(&service.key);
        Self {
            service_address: service.rendezvous(),
            service_pin: pin,
            workspace: scope,
            endpoints: match advertised {
                Some(ip) => Endpoints::Fixed(EndpointList {
                    quic: vec![SocketAddr::new(ip, port)],
                }),
                None => Endpoints::Interfaces(port),
            },
            relay: Some(RelayConfig::service(service.relay(), pin)),
        }
    }
}

/// What the advertiser follows and reports to in its listener's policy.
pub(super) struct Link {
    pub(super) config: watch::Receiver<Option<Config>>,
    pub(super) accepting: watch::Receiver<bool>,
    pub(super) approved: watch::Receiver<ApprovedDevices>,
    pub(super) pairing: watch::Receiver<Option<PendingPairing>>,
    pub(super) published: watch::Sender<Published>,
    pub(super) attachments: mpsc::Sender<RelayAttachment>,
}

// The direct supervisor drives this future alongside the live listener and
// lets it finish: it ends by withdrawing once the listener stops accepting.
pub(super) async fn serve(identity: DirectIdentity, mut link: Link) {
    let mut accepting = link.accepting.clone();
    let config = tokio::select! {
        biased;
        _ = accepting.wait_for(|accepting| !*accepting) => return,
        config = link.config.wait_for(Option::is_some) => match config {
            Ok(config) => config.as_ref().expect("published advertisement").clone(),
            Err(_) => return,
        },
    };
    let rendezvous = Rendezvous::new(
        &config.service_address,
        config.service_pin,
        identity.clone(),
    );
    link.published.send_modify(|published| {
        published.state = ConnectState::Registering;
        published.service = Some(rendezvous.clone());
    });
    tokio::select! {
        biased;
        _ = accepting.wait_for(|accepting| !*accepting) => {}
        () = advertise(&identity, &config, &rendezvous, &link) => {}
    }
    let held = link.published.send_replace(Published::default());
    if held.state == ConnectState::Registered {
        let _ = rendezvous
            .withdraw(config.workspace, Instant::now() + WITHDRAW)
            .await;
    }
}

async fn advertise(
    identity: &DirectIdentity,
    config: &Config,
    rendezvous: &Rendezvous,
    link: &Link,
) {
    // The service holds something else than the current registration.
    let stale = Notify::new();
    // The way to the service may have changed: open requests are given up.
    let renewed = watch::Sender::new(());
    let register = |deadline| {
        let registration =
            config.registration(&link.approved.borrow(), link.pairing.borrow().as_ref());
        let renewed = &renewed;
        async move {
            let receipt = rendezvous.register(&registration, deadline).await;
            let push = receipt.as_ref().is_ok_and(|receipt| receipt.push);
            let result = receipt.map(drop);
            let registered = result.is_ok();
            let before = link.published.send_replace(if registered {
                Published {
                    state: ConnectState::Registered,
                    devices: registration.devices,
                    service: Some(rendezvous.clone()),
                    push,
                }
            } else {
                Published {
                    state: ConnectState::Unreachable,
                    devices: Vec::new(),
                    service: Some(rendezvous.clone()),
                    push: false,
                }
            });
            if registered && before.state == ConnectState::Unreachable {
                renewed.send_replace(());
            }
            result
        }
    };
    let follow_grants = async {
        let (mut approved, mut pairing) = (link.approved.clone(), link.pairing.clone());
        loop {
            let changed = tokio::select! {
                changed = approved.changed() => changed,
                changed = pairing.changed() => changed,
            };
            if changed.is_err() {
                return;
            }
            stale.notify_one();
        }
    };
    let follow_network = follow_network(
        || config.endpoints.now(),
        SystemTime::now,
        || {
            stale.notify_one();
            renewed.send_replace(());
        },
    );
    let receive_offers = async {
        if let Some(relay) = &config.relay {
            offers::receive(
                rendezvous,
                config.workspace,
                identity,
                relay,
                link,
                &stale,
                renewed.subscribe(),
            )
            .await;
        }
    };
    tokio::join!(
        refresh(register, &stale),
        follow_grants,
        follow_network,
        receive_offers
    );
}

/// Calls `changed` when the machine has other addresses or was asleep.
async fn follow_network(
    endpoints: impl Fn() -> EndpointList,
    clock: impl Fn() -> SystemTime,
    changed: impl Fn(),
) {
    let mut tick = interval(NETWORK_CHECK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut seen = endpoints();
    let mut last = clock();
    loop {
        tick.tick().await;
        let (current, now) = (endpoints(), clock());
        let slept = now
            .duration_since(last)
            .is_ok_and(|passed| passed > NETWORK_CHECK + SLEPT);
        last = now;
        if slept || current != seen {
            seen = current;
            changed();
        }
    }
}

/// Registers now and refreshes the lease, at once when `stale` says the service
/// no longer holds the current registration. A failed attempt retries, except a
/// permanent refusal (HTTPS Forbidden), which ends advertising for this
/// runtime as in legacy.
async fn refresh<F>(mut register: impl FnMut(Instant) -> F, stale: &Notify)
where
    F: Future<Output = io::Result<()>>,
{
    loop {
        let delay = match register(Instant::now() + REQUEST).await {
            Ok(()) => REFRESH,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            Err(_) => RETRY,
        };
        tokio::select! {
            () = sleep(delay) => {}
            () = stale.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;
    use tokio::{sync::mpsc, task::yield_now, time::advance};

    #[tokio::test(start_paused = true)]
    async fn publishes_immediately_then_retries_and_refreshes_the_lease() {
        let (attempted, mut attempts) = mpsc::unbounded_channel();
        let mut fail = true;
        let start = Instant::now();
        let publisher = tokio::spawn(async move {
            refresh(
                move |deadline| {
                    let now = Instant::now();
                    assert_eq!(deadline, now + REQUEST);
                    attempted.send(now).unwrap();
                    ready(if std::mem::take(&mut fail) {
                        Err(io::Error::other("offline"))
                    } else {
                        Ok(())
                    })
                },
                &Notify::new(),
            )
            .await
        });
        assert_eq!(attempts.recv().await, Some(start));
        let second = start + RETRY;
        advance(RETRY - Duration::from_secs(1)).await;
        yield_now().await;
        assert!(attempts.try_recv().is_err());
        advance(Duration::from_secs(1)).await;
        assert_eq!(attempts.recv().await, Some(second));
        advance(REFRESH - Duration::from_secs(1)).await;
        yield_now().await;
        assert!(attempts.try_recv().is_err());
        advance(Duration::from_secs(1)).await;
        assert_eq!(attempts.recv().await, Some(second + REFRESH));
        publisher.abort();
        assert!(publisher.await.unwrap_err().is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_forbidden_registration_is_not_retried() {
        let (attempted, mut attempts) = mpsc::unbounded_channel();
        let publisher = tokio::spawn(async move {
            refresh(
                move |_| {
                    attempted.send(()).unwrap();
                    ready(Err(io::Error::from(io::ErrorKind::PermissionDenied)))
                },
                &Notify::new(),
            )
            .await
        });
        assert_eq!(attempts.recv().await, Some(()));
        advance(RETRY + REFRESH).await;
        publisher.await.unwrap();
        assert!(attempts.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn sleep_and_another_network_renew_the_registration() {
        use std::cell::Cell;

        let list = |ip: [u8; 4]| EndpointList {
            quic: vec![SocketAddr::from((ip, 4000))],
        };
        let endpoints = Cell::new([10, 0, 0, 2]);
        let clock = Cell::new(SystemTime::now());
        let renewed = Cell::new(0);
        let step = async {
            let pass = async |wall| {
                clock.set(clock.get() + wall);
                sleep(NETWORK_CHECK).await;
                yield_now().await;
                renewed.get()
            };
            assert_eq!(pass(NETWORK_CHECK).await, 0);
            endpoints.set([192, 168, 1, 4]);
            assert_eq!(pass(NETWORK_CHECK).await, 1);
            assert_eq!(pass(NETWORK_CHECK).await, 1);
            assert_eq!(pass(Duration::from_secs(3600)).await, 2);
            assert_eq!(pass(NETWORK_CHECK).await, 2);
        };
        tokio::select! {
            () = follow_network(
                || list(endpoints.get()),
                || clock.get(),
                || renewed.set(renewed.get() + 1),
            ) => {}
            () = step => {}
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stale_registration_is_replaced_at_once() {
        let (attempted, mut attempts) = mpsc::unbounded_channel();
        let lost = std::sync::Arc::new(Notify::new());
        let start = Instant::now();
        let publisher = tokio::spawn({
            let lost = lost.clone();
            async move {
                refresh(
                    move |_| {
                        attempted.send(Instant::now()).unwrap();
                        ready(Ok(()))
                    },
                    &lost,
                )
                .await
            }
        });
        assert_eq!(attempts.recv().await, Some(start));
        advance(Duration::from_secs(1)).await;
        lost.notify_one();
        assert_eq!(attempts.recv().await, Some(start + Duration::from_secs(1)));
        publisher.abort();
    }
}
