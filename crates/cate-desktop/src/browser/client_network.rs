//! How Cate opens connections for pages of a workspace elsewhere: it looks a
//! name up once and connects to exactly the addresses that were checked.

use super::web_proxy::{Proxy, protected};
use cate_client::{WebRoute, web_route};
use std::{
    collections::VecDeque,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
#[cfg(not(any(test, feature = "e2e")))]
use tokio::sync::Semaphore;
use tokio::{net::TcpStream, task::JoinSet, time::sleep};
use url::Url;

/// A name server that hangs holds its thread for longer than the dial waits.
#[cfg(not(any(test, feature = "e2e")))]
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

#[cfg(not(any(test, feature = "e2e")))]
struct SystemNetwork(Arc<Semaphore>);

#[cfg(not(any(test, feature = "e2e")))]
impl ClientNetwork for SystemNetwork {
    fn lookup(&self, host: String) -> Pending<Vec<IpAddr>> {
        let lookups = Arc::clone(&self.0);
        Box::pin(async move {
            let permit = lookups.acquire_owned().await.map_err(io::Error::other)?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                Ok(
                    std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 0))?
                        .map(|address| address.ip())
                        .collect(),
                )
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
    /// This port of the runtime's machine, which is behind no proxy.
    RuntimeLoopback(NonZeroU16),
    /// The host itself.
    Site(TcpStream),
    /// This proxy, for the page's connection only.
    Proxy(TcpStream, Proxy),
}

/// Decides on the address, not the name: a name that means this machine is the
/// runtime's machine, and the address checked is the one connected to. The
/// private addresses of this network stay closed. A proxy gets the name, also
/// one that only the proxy knows, but none that is known to have a private
/// address, as it could pick any of them.
pub(super) async fn admit(
    network: &Arc<dyn ClientNetwork>,
    url: &Url,
    setting: &str,
) -> io::Result<Admitted> {
    let proxy = protected(setting)?;
    let mut route = web_route(url, None, false);
    let mut answers = Vec::new();
    if let WebRoute::Resolve { host, .. } = route {
        match (network.lookup(host.to_owned()).await, proxy.clone()) {
            (Ok(found), _) => answers = found,
            (Err(_), Some(proxy)) => return through(network, proxy).await,
            (Err(error), None) => return Err(error),
        }
        if answers.is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        route = web_route(url, Some(&answers), false);
    }
    match (route, proxy) {
        (WebRoute::RuntimeLoopback(port), _) => Ok(Admitted::RuntimeLoopback(port)),
        (WebRoute::Client(permitted), None) => {
            connect(network, permitted).await.map(Admitted::Site)
        }
        (WebRoute::Client(permitted), Some(proxy)) if permitted.len() >= answers.len() => {
            through(network, proxy).await
        }
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "browser dial denied",
        )),
    }
}

async fn through(network: &Arc<dyn ClientNetwork>, proxy: Proxy) -> io::Result<Admitted> {
    let addresses = match proxy.host.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => network.lookup(proxy.host.clone()).await?,
    };
    let addresses = addresses
        .into_iter()
        .map(|address| SocketAddr::new(address, proxy.port))
        .collect();
    let stream = connect(network, addresses).await?;
    Ok(Admitted::Proxy(stream, proxy))
}

/// The first of these addresses that answers. IPv6 and IPv4 take turns, so a
/// family this network cannot use costs little time.
pub(super) async fn connect(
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
    let network = paper().unwrap_or_default();
    #[cfg(not(any(test, feature = "e2e")))]
    let network = SystemNetwork(Arc::new(Semaphore::new(MAX_LOOKUPS)));
    Arc::new(network)
}

#[cfg(any(test, feature = "e2e"))]
fn paper() -> Option<PaperNetwork> {
    let fixture = std::env::var_os("CATE_E2E_FIXTURE_ROOT")?;
    let text = std::fs::read(std::path::Path::new(&fixture).join("network.json")).ok()?;
    Some(serde_json::from_slice(&text).expect("the fixture's network"))
}

/// A driven desktop with names on paper opens them itself, also for a
/// workspace on this machine: Chromium would ask a name server.
#[cfg(any(test, feature = "e2e"))]
pub(super) fn is_on_paper() -> bool {
    paper().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Mutex, time::Instant};
    use tokio::net::TcpListener;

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
            },
            hangs: at("2606:4700::1"),
            tried: Mutex::default(),
        });
        let network: Arc<dyn ClientNetwork> = slow.clone();
        let url = Url::parse("https://both.example/").unwrap();
        let started = Instant::now();
        assert!(matches!(
            admit(&network, &url, "").await.unwrap(),
            Admitted::Site(_)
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
