//! How this device opens connections for its pages: it looks a name up once
//! and connects to exactly the addresses that were checked.

use super::{
    proxy_dial::{self, Stream},
    web_proxy::{Choice, Hop, Kind, Proxy, choose, protected},
};
use cate_client::{WebRoute, web_route};
use rustls::ClientConfig;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    num::NonZeroU16,
    pin::Pin,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::Semaphore, task::JoinSet, time::sleep};
use url::Url;
use zeroize::Zeroizing;

/// A name server that hangs holds its thread for longer than the dial waits.
const MAX_LOOKUPS: usize = 32;
/// Each one waits for a whole script.
const MAX_SCRIPTS: usize = 4;
/// So a change of the system's proxy is soon seen.
const PROXIES_KEPT: Duration = Duration::from_secs(10);
/// As the Electron app: the next address joins in when one takes this long.
const NEXT_ADDRESS: Duration = Duration::from_millis(250);
const MAX_ADDRESSES_TRIED: usize = 8;

pub(super) type Pending<T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send>>;

/// The network of this device. Tests replace it, so none asks a name server
/// or reaches another machine.
pub(super) trait ClientNetwork: Send + Sync {
    fn lookup(&self, host: String) -> Pending<Vec<IpAddr>>;
    fn connect(&self, address: SocketAddr) -> Pending<TcpStream>;
    /// The ways to `url` that the system names, or this proxy script.
    fn proxies(&self, script: Option<Url>, url: Url) -> Pending<Vec<Hop>>;
    /// How the certificate of a proxy is checked.
    fn trust(&self) -> io::Result<Arc<ClientConfig>>;
}

pub(super) struct SystemNetwork {
    lookups: Arc<Semaphore>,
    scripts: Arc<Semaphore>,
    /// Loading and running a script for each connection would slow pages down.
    named: Arc<Named>,
    trust: OnceLock<Arc<ClientConfig>>,
}

/// A proxy script, or none for the system's settings, and an origin.
type Asked = (Option<Url>, String);
/// The answers and since when they are known.
type Named = Mutex<HashMap<Asked, (Instant, Vec<Hop>)>>;

impl SystemNetwork {
    pub(super) fn new() -> Self {
        Self {
            lookups: Arc::new(Semaphore::new(MAX_LOOKUPS)),
            scripts: Arc::new(Semaphore::new(MAX_SCRIPTS)),
            named: Arc::default(),
            trust: OnceLock::new(),
        }
    }
}

impl ClientNetwork for SystemNetwork {
    fn lookup(&self, host: String) -> Pending<Vec<IpAddr>> {
        let lookups = Arc::clone(&self.lookups);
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

    fn proxies(&self, script: Option<Url>, url: Url) -> Pending<Vec<Hop>> {
        let (scripts, named) = (Arc::clone(&self.scripts), Arc::clone(&self.named));
        Box::pin(async move {
            let asked = (script, url.origin().ascii_serialization());
            let known = |named: &Named| {
                let named = named.lock().unwrap_or_else(PoisonError::into_inner);
                named
                    .get(&asked)
                    .filter(|(since, _)| since.elapsed() < PROXIES_KEPT)
                    .map(|(_, hops)| hops.clone())
            };
            if let Some(hops) = known(&named) {
                return Ok(hops);
            }
            let permit = scripts.acquire_owned().await.map_err(io::Error::other)?;
            // Another connection to the same origin may have asked meanwhile.
            if let Some(hops) = known(&named) {
                return Ok(hops);
            }
            let script = asked.0.clone();
            let hops = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                named_by_system(script.as_ref(), &url)
            })
            .await
            .map_err(io::Error::other)??;
            let mut named = named.lock().unwrap_or_else(PoisonError::into_inner);
            named.retain(|_, (since, _)| since.elapsed() < PROXIES_KEPT);
            named.insert(asked, (Instant::now(), hops.clone()));
            Ok(hops)
        })
    }

    #[cfg(target_os = "macos")]
    fn trust(&self) -> io::Result<Arc<ClientConfig>> {
        use rustls_platform_verifier::BuilderVerifierExt;
        if let Some(trust) = self.trust.get() {
            return Ok(Arc::clone(trust));
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let trust = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .and_then(BuilderVerifierExt::with_platform_verifier)
            .map_err(io::Error::other)?
            .with_no_client_auth();
        Ok(Arc::clone(self.trust.get_or_init(|| Arc::new(trust))))
    }

    #[cfg(not(target_os = "macos"))]
    fn trust(&self) -> io::Result<Arc<ClientConfig>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(target_os = "macos")]
fn named_by_system(script: Option<&Url>, url: &Url) -> io::Result<Vec<Hop>> {
    match script {
        Some(script) => super::system_proxy::script(script, url),
        None => super::system_proxy::system(url),
    }
}

#[cfg(not(target_os = "macos"))]
fn named_by_system(script: Option<&Url>, _: &Url) -> io::Result<Vec<Hop>> {
    match script {
        Some(_) => Err(io::ErrorKind::Unsupported.into()),
        None => Ok(vec![Hop::Direct]),
    }
}

/// Where a page's connection was admitted to.
pub(super) enum Admitted {
    RuntimeLoopback(NonZeroU16),
    Client(Stream),
    /// An HTTP proxy that takes plain requests, with the login for it.
    Forwards(Stream, Option<Zeroizing<String>>),
}

/// Opens `url` as the device's proxy setting says.
///
/// A workspace on another machine never gets this network's private addresses,
/// so a proxy that looks names up itself gets none that this device knows to
/// have one.
pub(super) async fn admit(
    network: &Arc<dyn ClientNetwork>,
    url: &Url,
    setting: &str,
    reaches_client_network: bool,
) -> io::Result<Admitted> {
    // The runtime's machine is behind no proxy.
    if let WebRoute::RuntimeLoopback(port) = web_route(url, None, reaches_client_network) {
        return Ok(Admitted::RuntimeLoopback(port));
    }
    let hops = if reaches_client_network {
        match choose(setting)? {
            Choice::System => network.proxies(None, url.clone()).await?,
            Choice::Script(script) => network.proxies(Some(script), url.clone()).await?,
            Choice::Rules(rules) => rules.hops(url),
        }
    } else if let Some(proxy) = protected(setting)? {
        if let Some(port) = named_for_proxy(network, url).await? {
            return Ok(Admitted::RuntimeLoopback(port));
        }
        vec![Hop::Proxy(proxy)]
    } else {
        vec![Hop::Direct]
    };
    let mut failure = denied();
    for hop in hops {
        let opened = match hop {
            Hop::Direct => open(network, url, reaches_client_network).await,
            Hop::Proxy(proxy) => through(network, &proxy, url).await,
        };
        match opened {
            Ok(admitted) => return Ok(admitted),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

async fn through(
    network: &Arc<dyn ClientNetwork>,
    proxy: &Proxy,
    url: &Url,
) -> io::Result<Admitted> {
    if url.scheme() == "http" && matches!(proxy.kind, Kind::Http | Kind::Https) {
        let stream = proxy_dial::reach(network, proxy).await?;
        return Ok(Admitted::Forwards(stream, proxy.login.clone()));
    }
    let stream = proxy_dial::tunnel(network, proxy, url).await?;
    Ok(Admitted::Client(stream))
}

/// Whether an HTTP proxy may get this name for a workspace on another machine,
/// or the port when the name means that machine. A name that only the proxy
/// knows is given to it.
async fn named_for_proxy(
    network: &Arc<dyn ClientNetwork>,
    url: &Url,
) -> io::Result<Option<NonZeroU16>> {
    let mut route = web_route(url, None, false);
    let mut answers = Vec::new();
    if let WebRoute::Resolve { host, .. } = route {
        match network.lookup(host.to_owned()).await {
            Ok(found) if found.is_empty() => return Err(io::ErrorKind::NotFound.into()),
            Ok(found) => answers = found,
            Err(_) => return Ok(None),
        }
        route = web_route(url, Some(&answers), false);
    }
    match route {
        WebRoute::RuntimeLoopback(port) => Ok(Some(port)),
        // The proxy could pick any of the answers, so all must be permitted.
        WebRoute::Client(permitted) if permitted.len() >= answers.len() => Ok(None),
        _ => Err(denied()),
    }
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "browser dial denied")
}

/// Decides on the address, not the name: a name that means this machine is the
/// runtime's machine, and the address checked is the one connected to.
async fn open(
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
        WebRoute::Client(addresses) => {
            let stream = connect(network, addresses).await?;
            Ok(Admitted::Client(Box::new(stream)))
        }
        WebRoute::Resolve { .. } | WebRoute::Denied => Err(denied()),
    }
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
    /// The proxy the system names, in the form of the setting.
    pub(super) proxy: String,
    /// The certificate authority of the proxies on this network.
    pub(super) proxy_authority: Option<std::path::PathBuf>,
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

    fn proxies(&self, script: Option<Url>, url: Url) -> Pending<Vec<Hop>> {
        let system = if self.proxy.is_empty() {
            "direct://"
        } else {
            &self.proxy
        };
        let system = choose(system);
        Box::pin(async move {
            let Some(script) = script else {
                let Ok(Choice::Rules(rules)) = system else {
                    panic!("the system's proxy on paper has rules");
                };
                return Ok(rules.hops(&url));
            };
            assert_eq!(
                script.host_str(),
                Some("127.0.0.1"),
                "a test stays on this machine"
            );
            tokio::task::spawn_blocking(move || named_by_system(Some(&script), &url))
                .await
                .map_err(io::Error::other)?
        })
    }

    fn trust(&self) -> io::Result<Arc<ClientConfig>> {
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        let mut roots = rustls::RootCertStore::empty();
        if let Some(authority) = &self.proxy_authority {
            let authority = CertificateDer::from_pem_file(authority).map_err(io::Error::other)?;
            roots.add(authority).map_err(io::Error::other)?;
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        Ok(Arc::new(
            ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(io::Error::other)?
                .with_root_certificates(roots)
                .with_no_client_auth(),
        ))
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

        fn proxies(&self, script: Option<Url>, url: Url) -> Pending<Vec<Hop>> {
            self.paper.proxies(script, url)
        }

        fn trust(&self) -> io::Result<Arc<ClientConfig>> {
            self.paper.trust()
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
