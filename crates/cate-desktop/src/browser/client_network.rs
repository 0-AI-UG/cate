//! How this device opens connections for its pages: it looks a name up once
//! and connects to exactly the addresses that were checked.

use cate_client::{WebRoute, web_route};
use std::{
    collections::VecDeque,
    future::Future,
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    num::NonZeroU16,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpStream, sync::Semaphore, task::JoinSet, time::sleep};
use url::Url;

/// A name server that hangs holds its thread for longer than the dial waits.
const MAX_LOOKUPS: usize = 32;
/// As the Electron app: the next address joins in when one takes this long.
const NEXT_ADDRESS: Duration = Duration::from_millis(250);
const MAX_ADDRESSES_TRIED: usize = 8;

pub(super) type Pending<T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send>>;

/// The network of this device. Tests replace it, so none asks a name server
/// or reaches another machine.
pub(super) trait ClientNetwork: Send + Sync {
    fn lookup(&self, host: String) -> Pending<Vec<IpAddr>>;
    fn connect(&self, address: SocketAddr) -> Pending<TcpStream>;
}

pub(super) struct SystemNetwork(Arc<Semaphore>);

impl SystemNetwork {
    pub(super) fn new() -> Self {
        Self(Arc::new(Semaphore::new(MAX_LOOKUPS)))
    }
}

impl ClientNetwork for SystemNetwork {
    fn lookup(&self, host: String) -> Pending<Vec<IpAddr>> {
        let lookups = Arc::clone(&self.0);
        Box::pin(async move {
            let permit = lookups.acquire_owned().await.map_err(io::Error::other)?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                Ok((host.as_str(), 0)
                    .to_socket_addrs()?
                    .map(|address| address.ip())
                    .collect())
            })
            .await
            .map_err(io::Error::other)?
        })
    }

    fn connect(&self, address: SocketAddr) -> Pending<TcpStream> {
        Box::pin(TcpStream::connect(address))
    }
}

/// Where a page's connection was admitted to.
pub(super) enum Admitted {
    RuntimeLoopback(NonZeroU16),
    Client(TcpStream),
}

/// Decides on the address, not the name: a name that means this machine is the
/// runtime's machine, and the address checked is the one connected to.
pub(super) async fn open(
    network: &Arc<dyn ClientNetwork>,
    url: &Url,
    reaches_client_network: bool,
) -> io::Result<Admitted> {
    let mut route = web_route(url, None, reaches_client_network);
    let answers;
    if let WebRoute::Resolve { host, .. } = route {
        // An absolute name's final dot belongs to the lookup only.
        answers = network.lookup(host.to_owned()).await?;
        route = web_route(url, Some(&answers), reaches_client_network);
    }
    match route {
        WebRoute::RuntimeLoopback(port) => Ok(Admitted::RuntimeLoopback(port)),
        WebRoute::Client(addresses) => connect(network, addresses).await.map(Admitted::Client),
        WebRoute::Resolve { .. } | WebRoute::Denied => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "browser dial denied",
        )),
    }
}

/// The first of these addresses that answers. IPv6 and IPv4 take turns, so a
/// family this network cannot use costs little time.
async fn connect(
    network: &Arc<dyn ClientNetwork>,
    addresses: Vec<SocketAddr>,
) -> io::Result<TcpStream> {
    let mut waiting = take_turns(addresses);
    let mut attempts = JoinSet::new();
    let mut failure = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    loop {
        if let Some(address) = waiting.pop_front() {
            attempts.spawn(network.connect(address));
        } else if attempts.is_empty() {
            return Err(failure);
        }
        tokio::select! {
            Some(attempt) = attempts.join_next() => match attempt.map_err(io::Error::other)? {
                Ok(stream) => {
                    stream.set_nodelay(true)?;
                    return Ok(stream);
                }
                Err(error) => failure = error,
            },
            () = sleep(NEXT_ADDRESS), if !waiting.is_empty() => {}
        }
    }
}

fn take_turns(addresses: Vec<SocketAddr>) -> VecDeque<SocketAddr> {
    let Some(first) = addresses.first().map(SocketAddr::is_ipv6) else {
        return VecDeque::new();
    };
    let (one, other): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| address.is_ipv6() == first);
    let (mut one, mut other) = (one.into_iter(), other.into_iter());
    let mut turns = VecDeque::new();
    while turns.len() < MAX_ADDRESSES_TRIED {
        let pair = [one.next(), other.next()];
        if pair == [None, None] {
            break;
        }
        turns.extend(pair.into_iter().flatten());
    }
    turns
}

/// A network that exists only on paper: names have the listed addresses, and
/// each listed address is a listener on this machine. Everything else fails.
/// No build that is shipped has it.
#[cfg(any(test, feature = "e2e"))]
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct PaperNetwork {
    pub(super) names: std::collections::BTreeMap<String, Vec<IpAddr>>,
    pub(super) listeners: std::collections::BTreeMap<SocketAddr, SocketAddr>,
    /// The real network instead, for a look at real sites by hand.
    internet: bool,
}

#[cfg(any(test, feature = "e2e"))]
impl ClientNetwork for PaperNetwork {
    fn lookup(&self, host: String) -> Pending<Vec<IpAddr>> {
        let answer = self.names.get(&host).cloned();
        Box::pin(async move { answer.ok_or_else(|| io::ErrorKind::NotFound.into()) })
    }

    fn connect(&self, address: SocketAddr) -> Pending<TcpStream> {
        let listener = self.listeners.get(&address).copied();
        Box::pin(async move {
            let listener = listener.ok_or(io::ErrorKind::HostUnreachable)?;
            assert!(listener.ip().is_loopback(), "a test stays on this machine");
            TcpStream::connect(listener).await
        })
    }
}

/// The network of this process. Builds for tests have an empty one, unless the
/// fixture folder of a driven desktop describes another in `network.json`.
pub(super) fn current() -> Arc<dyn ClientNetwork> {
    #[cfg(any(test, feature = "e2e"))]
    {
        let fixture = std::env::var_os("CATE_E2E_FIXTURE_ROOT").unwrap_or_default();
        let paper = match std::fs::read(std::path::Path::new(&fixture).join("network.json")) {
            Ok(text) => serde_json::from_slice(&text).expect("the fixture's network"),
            Err(_) => PaperNetwork::default(),
        };
        if !paper.internet {
            return Arc::new(paper);
        }
    }
    Arc::new(SystemNetwork::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::{net::TcpListener, time::Instant};

    /// Notes every connection and leaves the first one hanging.
    struct Slow {
        paper: PaperNetwork,
        hangs: SocketAddr,
        tried: Mutex<Vec<SocketAddr>>,
    }

    impl ClientNetwork for Slow {
        fn lookup(&self, host: String) -> Pending<Vec<IpAddr>> {
            self.paper.lookup(host)
        }

        fn connect(&self, address: SocketAddr) -> Pending<TcpStream> {
            self.tried.lock().unwrap().push(address);
            if address == self.hangs {
                return Box::pin(std::future::pending());
            }
            self.paper.connect(address)
        }
    }

    #[tokio::test]
    async fn an_address_that_hangs_or_refuses_gives_way_to_the_other_family() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addresses = ["2606:4700::1", "2606:4700::2", "93.184.216.34"];
        let names = [(
            "both.example".to_owned(),
            addresses.map(|text| text.parse().unwrap()).to_vec(),
        )];
        let at = |text: &str| SocketAddr::new(text.parse().unwrap(), 443);
        let slow = Arc::new(Slow {
            paper: PaperNetwork {
                names: names.into(),
                listeners: [(at("93.184.216.34"), listener.local_addr().unwrap())].into(),
                ..PaperNetwork::default()
            },
            hangs: at("2606:4700::1"),
            tried: Mutex::default(),
        });
        let network: Arc<dyn ClientNetwork> = slow.clone();
        let url = Url::parse("https://both.example/").unwrap();
        let started = Instant::now();
        assert!(matches!(
            open(&network, &url, false).await.unwrap(),
            Admitted::Client(_)
        ));
        assert!(started.elapsed() >= NEXT_ADDRESS);
        assert_eq!(
            *slow.tried.lock().unwrap(),
            [at("2606:4700::1"), at("93.184.216.34")]
        );
    }

    #[test]
    fn few_of_many_addresses_are_tried() {
        let many = (1..=60).map(|last| SocketAddr::from(([93, 184, 216, last], 443)));
        assert_eq!(take_turns(many.collect()).len(), MAX_ADDRESSES_TRIED);
    }
}
