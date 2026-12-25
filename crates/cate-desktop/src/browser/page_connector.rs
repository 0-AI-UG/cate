//! The way of pages of a workspace elsewhere to the network.
//!
//! Chromium in the page host gets this as its only proxy, so every connection
//! arrives here as a `CONNECT` or as a plain HTTP request, with a login that
//! is new for each launch. Cate looks the name up, checks the address and
//! opens it, or a port of the runtime's machine for an address that means
//! this machine. Pages of a workspace on this machine use Chromium's own way.

use super::{
    client_network::{self, Admitted, ClientNetwork},
    http_proxy::{self, Asked, To, Wants},
    web_proxy::Proxy,
};
use crate::WorkspaceTunnelOpening;
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    num::NonZeroU16,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, BufReader, copy_bidirectional, duplex},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use url::Url;
use zeroize::Zeroizing;

#[cfg(all(target_os = "macos", feature = "native-ui"))]
use std::sync::Weak;

/// The name in the login of a page host. The word is the launch's token.
const LOGIN_NAME: &str = "cate";
/// As many as Chromium opens for one profile. One page of a news site takes
/// dozens, and idle ones stay open for the next request.
const MAX_CONNECTIONS: usize = 256;
const MAX_PENDING_OPENINGS: usize = 8;
const HEADER_DEADLINE: Duration = Duration::from_secs(2);
const TUNNEL_DEADLINE: Duration = Duration::from_secs(8);
/// Shorter than the host waits, so that it learns the outcome.
const CLIENT_DEADLINE: Duration = Duration::from_secs(14);
const REPLY_DEADLINE: Duration = Duration::from_secs(1);
const TUNNEL_BUFFER: usize = 64 * 1024;

/// One window's lease on the connector of one browser profile. Every window
/// showing that profile shares its connector, so page network routing
/// outlives the window that launched the host.
pub struct PageConnector {
    shared: Arc<SharedConnector>,
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    window: Arc<()>,
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    page_epoch: Option<cate_model::EpochId>,
}

struct SharedConnector {
    endpoint: SocketAddr,
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    nonce: Arc<Zeroizing<[u8; 32]>>,
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    lifetime: Arc<()>,
    policy: Arc<watch::Sender<Policy>>,
    /// Any leasing window still attached may admit the next dial.
    requests: tokio::sync::Mutex<mpsc::Receiver<LoopbackDial>>,
    listener: JoinHandle<()>,
}

/// What pages may reach, and how. A connection ends when this changes.
#[derive(Clone)]
struct Policy {
    /// Pages use this device's network themselves, while every connection to
    /// the runtime is on this machine. A host that started so ends when this
    /// does.
    #[cfg_attr(not(all(target_os = "macos", feature = "native-ui")), allow(dead_code))]
    direct: bool,
    /// The device's proxy setting, which can hold a login.
    proxy: Arc<Zeroizing<String>>,
}

#[cfg_attr(not(all(target_os = "macos", feature = "native-ui")), allow(dead_code))]
fn narrow(policy: &watch::Sender<Policy>, reaches_client_network: bool) {
    policy.send_if_modified(|policy| {
        let narrower = policy.direct && !reaches_client_network;
        policy.direct &= reaches_client_network;
        narrower
    });
}

/// Immutable launch credentials associated with one live window lease.
#[cfg(all(target_os = "macos", feature = "native-ui"))]
#[derive(Clone)]
pub struct PageLaunch {
    port: u16,
    nonce: Arc<Zeroizing<[u8; 32]>>,
    connector: Weak<()>,
    window: Weak<()>,
    policy: Arc<watch::Sender<Policy>>,
    page_epoch: Option<cate_model::EpochId>,
}

#[cfg(all(target_os = "macos", feature = "native-ui"))]
impl PageLaunch {
    pub(super) fn details(&self) -> (u16, &[u8; 32]) {
        (self.port, &self.nonce)
    }

    /// The host's pages use this device's network themselves.
    pub(super) fn is_direct(&self) -> bool {
        self.policy.borrow().direct
    }

    /// The device's proxy setting, for a host whose pages go by themselves.
    pub(super) fn proxy(&self) -> Arc<Zeroizing<String>> {
        Arc::clone(&self.policy.borrow().proxy)
    }

    /// The window holding this lease is still open.
    pub(super) fn is_live(&self) -> bool {
        self.window.strong_count() > 0
    }

    /// The same window's lease.
    pub(super) fn matches(&self, other: &Self) -> bool {
        self.window.ptr_eq(&other.window)
    }

    /// Some window still leases this launch's connector.
    pub(super) fn connector_is_live(&self) -> bool {
        self.connector.strong_count() > 0
    }

    pub(super) fn same_connector(&self, other: &Self) -> bool {
        self.connector.ptr_eq(&other.connector)
    }

    pub(super) fn shares_pages(&self, other: &Self) -> bool {
        self.page_epoch.is_some()
            && self.page_epoch == other.page_epoch
            && self.same_connector(other)
    }

    pub(super) fn retains_pages(&self) -> bool {
        self.page_epoch.is_some()
    }
}

impl PageConnector {
    /// Bind a fresh IPv4 loopback endpoint. Supply a fresh random nonce for
    /// this host and carry it to the host on the authenticated launch channel.
    /// Its pages reach public hosts and the runtime's machine.
    pub async fn bind(address: SocketAddr, nonce: [u8; 32]) -> io::Result<Self> {
        Self::bind_with(address, nonce, false, "", client_network::current()).await
    }

    async fn bind_with(
        address: SocketAddr,
        nonce: [u8; 32],
        reaches_client_network: bool,
        proxy: &str,
        network: Arc<dyn ClientNetwork>,
    ) -> io::Result<Self> {
        if address != (Ipv4Addr::LOCALHOST, 0).into() || nonce == [0; 32] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser connector requires an ephemeral IPv4 loopback address and nonce",
            ));
        }
        let listener = TcpListener::bind(address).await?;
        let endpoint = listener.local_addr()?;
        // Chromium has no way to our names on paper.
        #[cfg(any(test, feature = "e2e"))]
        let reaches_client_network = reaches_client_network && !client_network::is_on_paper();
        let nonce = Arc::new(Zeroizing::new(nonce));
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        let launch_nonce = nonce.clone();
        let (sender, requests) = mpsc::channel(MAX_PENDING_OPENINGS);
        let (policy, followed) = watch::channel(Policy {
            direct: reaches_client_network,
            proxy: Arc::new(Zeroizing::new(proxy.to_owned())),
        });
        let policy = Arc::new(policy);
        let dialer = Arc::new(Dialer {
            nonce,
            requests: sender,
            network,
            policy: followed,
        });
        let listener = tokio::spawn(serve(listener, dialer));
        Ok(Self {
            shared: Arc::new(SharedConnector {
                endpoint,
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                nonce: launch_nonce,
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                lifetime: Arc::new(()),
                policy,
                requests: tokio::sync::Mutex::new(requests),
                listener,
            }),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            window: Arc::new(()),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            page_epoch: None,
        })
    }

    /// Another window's lease on this connector.
    pub fn lease(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            window: Arc::new(()),
            #[cfg(all(target_os = "macos", feature = "native-ui"))]
            page_epoch: self.page_epoch.clone(),
        }
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub(crate) fn for_page_epoch(mut self, epoch: cate_model::EpochId) -> Self {
        self.page_epoch = Some(epoch);
        self
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.shared.endpoint
    }

    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    pub fn page_launch(&self) -> PageLaunch {
        PageLaunch {
            port: self.shared.endpoint.port(),
            nonce: self.shared.nonce.clone(),
            connector: Arc::downgrade(&self.shared.lifetime),
            window: Arc::downgrade(&self.window),
            policy: Arc::clone(&self.shared.policy),
            page_epoch: self.page_epoch.clone(),
        }
    }

    /// Only a workspace attachment of this profile may prepare this opening.
    /// Leasing windows wait in turn; a closed window's turn passes on.
    pub async fn next_request(&mut self) -> Option<LoopbackDial> {
        let mut requests = self.shared.requests.lock().await;
        loop {
            let request = requests.recv().await?;
            if !request.reply.is_closed() {
                return Some(request);
            }
        }
    }
}

impl Drop for SharedConnector {
    fn drop(&mut self) {
        // The accept task owns its connection tasks in a JoinSet. Dropping
        // the task drops the set and cancels pending openings and forwarding.
        self.listener.abort();
    }
}

/// Process-wide connectors, one per browser profile, leased by windows.
#[derive(Default)]
pub(crate) struct PageConnectors(tokio::sync::Mutex<Connectors>);

#[derive(Default)]
struct Connectors {
    /// The device's proxy setting, for the next connector too.
    proxy: Arc<Zeroizing<String>>,
    live: std::collections::BTreeMap<std::path::PathBuf, std::sync::Weak<SharedConnector>>,
}

impl PageConnectors {
    pub(super) async fn set_proxy(&self, setting: &str) {
        let mut connectors = self.0.lock().await;
        if connectors.proxy.as_str() == setting {
            return;
        }
        connectors.proxy = Arc::new(Zeroizing::new(setting.to_owned()));
        for shared in connectors
            .live
            .values()
            .filter_map(std::sync::Weak::upgrade)
        {
            let proxy = Arc::clone(&connectors.proxy);
            shared.policy.send_modify(|policy| policy.proxy = proxy);
        }
    }

    /// Lease the profile's live connector, or bind one with `nonce`. A
    /// workspace on another machine takes this device's private network away.
    #[cfg_attr(not(all(target_os = "macos", feature = "native-ui")), allow(dead_code))]
    pub(crate) async fn lease(
        &self,
        profile: &std::path::Path,
        nonce: [u8; 32],
        reaches_client_network: bool,
    ) -> io::Result<PageConnector> {
        let mut connectors = self.0.lock().await;
        connectors
            .live
            .retain(|_, shared| shared.strong_count() > 0);
        if let Some(shared) = connectors
            .live
            .get(profile)
            .and_then(std::sync::Weak::upgrade)
        {
            narrow(&shared.policy, reaches_client_network);
            return Ok(PageConnector {
                shared,
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                window: Arc::new(()),
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                page_epoch: None,
            });
        }
        let connector = PageConnector::bind_with(
            (Ipv4Addr::LOCALHOST, 0).into(),
            nonce,
            reaches_client_network,
            &connectors.proxy,
            client_network::current(),
        )
        .await?;
        connectors
            .live
            .insert(profile.to_owned(), Arc::downgrade(&connector.shared));
        Ok(connector)
    }
}

/// A browser dial awaiting a one-use opening from the workspace owner.
pub struct LoopbackDial {
    port: NonZeroU16,
    reply: oneshot::Sender<io::Result<WorkspaceTunnelOpening>>,
}

impl LoopbackDial {
    pub fn port(&self) -> NonZeroU16 {
        self.port
    }

    pub fn complete(self, result: io::Result<WorkspaceTunnelOpening>) {
        let _ = self.reply.send(result);
    }
}

/// What one page connection needs to find its way.
struct Dialer {
    nonce: Arc<Zeroizing<[u8; 32]>>,
    requests: mpsc::Sender<LoopbackDial>,
    network: Arc<dyn ClientNetwork>,
    policy: watch::Receiver<Policy>,
}

async fn serve(listener: TcpListener, dialer: Arc<Dialer>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = dialer.requests.closed() => return,
            _ = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let Ok((socket, peer)) = accepted else { return };
                if peer.ip().is_loopback() {
                    let dialer = Arc::clone(&dialer);
                    connections.spawn(async move { dialer.serve(socket).await });
                }
            }
        }
    }
}

enum Opened {
    Runtime(Box<crate::WorkspaceTunnel>),
    Site(TcpStream),
    Proxy(TcpStream, Proxy),
}

const DENIED: &str = "403 Forbidden";
const UNREACHED: &str = "502 Bad Gateway";

impl Dialer {
    async fn serve(&self, socket: TcpStream) {
        let _ = socket.set_nodelay(true);
        let mut page = BufReader::new(socket);
        let Ok(Ok(asked)) = timeout(HEADER_DEADLINE, Asked::read(&mut page)).await else {
            return refuse(&mut page, "400 Bad Request", "").await;
        };
        if !self.admits(asked.login()) {
            const ASK: &str = "Proxy-Authenticate: Basic realm=\"cate\"\r\n";
            return refuse(&mut page, "407 Proxy Authentication Required", ASK).await;
        }
        let mut followed = self.policy.clone();
        let proxy = Arc::clone(&followed.borrow_and_update().proxy);
        let (Wants::Tunnel(url) | Wants::Request(url)) = &asked.wants;
        let opened = match self.open(url, &proxy).await {
            Ok(opened) => opened,
            // Chromium would show an answer to a plain request as the page.
            Err(_) if matches!(asked.wants, Wants::Request(_)) => {
                let _ = page.shutdown().await;
                return;
            }
            Err(error) => {
                let status = if error.kind() == io::ErrorKind::PermissionDenied {
                    DENIED
                } else {
                    UNREACHED
                };
                return refuse(&mut page, status, "").await;
            }
        };
        tokio::select! {
            _ = carry(&mut page, opened, asked) => {}
            _ = followed.changed() => {}
        }
    }

    fn admits(&self, login: &[u8]) -> bool {
        let expected = login_value(&self.nonce);
        login.len() == expected.len()
            && login
                .iter()
                .zip(expected.as_bytes())
                .fold(0, |difference, (given, expected)| {
                    difference | (given ^ expected)
                })
                == 0
    }

    async fn open(&self, target: &Url, proxy: &str) -> io::Result<Opened> {
        let admitted = timeout(
            CLIENT_DEADLINE,
            client_network::admit(&self.network, target, proxy),
        )
        .await??;
        let port = match admitted {
            Admitted::RuntimeLoopback(port) => port,
            Admitted::Site(stream) => return Ok(Opened::Site(stream)),
            Admitted::Proxy(stream, proxy) => return Ok(Opened::Proxy(stream, proxy)),
        };
        timeout(TUNNEL_DEADLINE, async {
            let (reply, opening) = oneshot::channel();
            self.requests
                .try_send(LoopbackDial { port, reply })
                .map_err(|_| io::Error::other("workspace browser dial is unavailable"))?;
            opening
                .await
                .map_err(|_| io::Error::other("workspace browser dial was retired"))??
                .connect()
                .await
                .map(|tunnel| Opened::Runtime(Box::new(tunnel)))
        })
        .await?
    }
}

/// `Basic` and the login a page host gives.
fn login_value(nonce: &[u8; 32]) -> Zeroizing<String> {
    use base64::Engine;
    use std::fmt::Write as _;
    let mut plain = Zeroizing::new(format!("{LOGIN_NAME}:"));
    for byte in nonce {
        let _ = write!(plain, "{byte:02x}");
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(plain.as_bytes());
    Zeroizing::new(format!("Basic {encoded}"))
}

async fn refuse(page: &mut BufReader<TcpStream>, status: &str, field: &str) {
    let answer =
        format!("HTTP/1.1 {status}\r\n{field}Content-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = timeout(REPLY_DEADLINE, async {
        page.write_all(answer.as_bytes()).await?;
        page.shutdown().await
    })
    .await;
}

async fn carry(page: &mut BufReader<TcpStream>, opened: Opened, asked: Asked) -> io::Result<()> {
    const READY: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";
    if let Wants::Tunnel(url) = &asked.wants {
        return match opened {
            Opened::Runtime(tunnel) => {
                page.write_all(READY).await?;
                tunnel.forward(page).await
            }
            Opened::Site(mut stream) => {
                page.write_all(READY).await?;
                copy_bidirectional(page, &mut stream).await.map(drop)
            }
            Opened::Proxy(mut stream, proxy) => {
                let connected = timeout(
                    CLIENT_DEADLINE,
                    http_proxy::connect(&mut stream, proxy.login.as_ref(), url),
                );
                if !connected.await.is_ok_and(|connected| connected.is_ok()) {
                    refuse(page, UNREACHED, "").await;
                    return Ok(());
                }
                page.write_all(READY).await?;
                copy_bidirectional(page, &mut stream).await.map(drop)
            }
        };
    }
    match opened {
        Opened::Runtime(tunnel) => {
            let (near, far) = duplex(TUNNEL_BUFFER);
            tokio::select! {
                done = http_proxy::forward(page, near, To::Site, asked) => done,
                // Its end reaches the page through the pipe first.
                never = async {
                    let _ = tunnel.forward(far).await;
                    std::future::pending().await
                } => never,
            }
        }
        Opened::Site(stream) => http_proxy::forward(page, stream, To::Site, asked).await,
        Opened::Proxy(stream, proxy) => {
            let to = To::Proxy(proxy.login.as_ref());
            http_proxy::forward(page, stream, to, asked).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use tokio::io::AsyncReadExt;

    pub(super) const TEST_NONCE: [u8; 32] = [17; 32];

    async fn connector() -> PageConnector {
        PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), TEST_NONCE)
            .await
            .unwrap()
    }

    /// A page host asks for a tunnel to this host.
    pub(super) async fn tunnel(
        connector: &PageConnector,
        nonce: &[u8; 32],
        port: u16,
        host: &str,
    ) -> TcpStream {
        asks(connector, nonce, &format!("CONNECT {host}:{port}")).await
    }

    pub(super) async fn asks(
        connector: &PageConnector,
        nonce: &[u8; 32],
        request: &str,
    ) -> TcpStream {
        let mut socket = TcpStream::connect(connector.endpoint()).await.unwrap();
        let login = login_value(nonce);
        let request = format!(
            "{request} HTTP/1.1\r\nHost: ignored\r\nProxy-Authorization: {}\r\n\r\n",
            login.as_str()
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        socket
    }

    /// The status of the answer, whose head is read to its end.
    pub(super) async fn status(peer: &mut TcpStream) -> u16 {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let byte = timeout(CLIENT_DEADLINE, peer.read_u8()).await.unwrap();
            head.push(byte.unwrap());
        }
        String::from_utf8(head).unwrap()[9..12].parse().unwrap()
    }

    #[tokio::test]
    async fn page_connector_denies_unauthenticated_and_nonloopback_peers_before_dispatch() {
        let connector = connector().await;
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        assert_eq!(
            connector.page_launch().details(),
            (connector.endpoint().port(), &TEST_NONCE)
        );
        for login in ["", "Proxy-Authorization: Basic Y2F0ZTphYg==\r\n"] {
            for request in ["CONNECT localhost:80", "GET http://localhost/"] {
                let mut foreign = TcpStream::connect(connector.endpoint()).await.unwrap();
                let request = format!("{request} HTTP/1.1\r\n{login}\r\n");
                foreign.write_all(request.as_bytes()).await.unwrap();
                assert_eq!(status(&mut foreign).await, 407);
            }
        }
        let mut foreign = tunnel(&connector, &[18; 32], 80, "localhost").await;
        assert_eq!(status(&mut foreign).await, 407);
        for (host, refused) in [
            ("example.test", 502),
            ("203.0.113.12", 502),
            ("169.254.169.254", 403),
            ("192.168.1.2", 403),
            ("0xc0a80102", 403),
            ("[::ffff:192.168.1.2]", 403),
            ("[fe80::1]", 403),
            ("notlocalhost", 502),
            ("localhost.example.test", 502),
        ] {
            let mut denied = tunnel(&connector, &TEST_NONCE, 8000, host).await;
            assert_eq!(status(&mut denied).await, refused, "{host}");
            let request = format!("GET http://{host}:8000/a");
            let mut denied = asks(&connector, &TEST_NONCE, &request).await;
            assert_eq!(denied.read(&mut [0]).await.unwrap(), 0, "{host}");
        }
        assert!(matches!(
            connector.shared.requests.try_lock().unwrap().try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    /// A connector on a network where `names` have one listener on this
    /// machine at port 443 of each of their addresses.
    async fn on_paper(names: &[(&str, &[&str])]) -> (PageConnector, TcpListener) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut paper = client_network::PaperNetwork::default();
        for (name, addresses) in names {
            let addresses: Vec<IpAddr> =
                addresses.iter().map(|text| text.parse().unwrap()).collect();
            for address in &addresses {
                paper.listeners.insert(
                    SocketAddr::new(*address, 443),
                    listener.local_addr().unwrap(),
                );
            }
            paper.names.insert((*name).to_owned(), addresses);
        }
        let connector = PageConnector::bind_with(
            (Ipv4Addr::LOCALHOST, 0).into(),
            TEST_NONCE,
            false,
            "",
            Arc::new(paper),
        )
        .await
        .unwrap();
        (connector, listener)
    }

    #[tokio::test]
    async fn a_public_host_is_reached_from_this_device_without_the_workspace() {
        let (connector, site) = on_paper(&[("shop.example", &["93.184.216.34"])]).await;
        for host in ["shop.example", "SHOP.example", "93.184.216.34"] {
            let mut page = tunnel(&connector, &TEST_NONCE, 443, host).await;
            assert_eq!(status(&mut page).await, 200);
            let (mut answer, _) = site.accept().await.unwrap();
            page.write_all(b"asked").await.unwrap();
            let mut heard = [0; 5];
            answer.read_exact(&mut heard).await.unwrap();
            answer.write_all(&heard).await.unwrap();
            drop(answer);
            let mut told = Vec::new();
            page.read_to_end(&mut told).await.unwrap();
            assert_eq!(told, b"asked");
        }
        let mut unknown = tunnel(&connector, &TEST_NONCE, 443, "nowhere.example").await;
        assert_eq!(status(&mut unknown).await, 502);
        assert!(connector.shared.requests.try_lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_plain_request_reaches_its_site_without_the_login() {
        let (connector, site) = on_paper(&[("shop.example", &["93.184.216.34"])]).await;
        let mut page = asks(&connector, &TEST_NONCE, "GET http://shop.example:443/a?b").await;
        let (mut answer, _) = site.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(answer.read_u8().await.unwrap());
        }
        assert_eq!(
            String::from_utf8(head).unwrap(),
            "GET /a?b HTTP/1.1\r\nHost: shop.example:443\r\nConnection: close\r\n\r\n"
        );
        answer
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
            .await
            .unwrap();
        drop(answer);
        let mut told = String::new();
        page.read_to_string(&mut told).await.unwrap();
        assert!(told.starts_with("HTTP/1.1 200 OK\r\n") && told.ends_with("\r\n\r\nhi"));
    }

    #[tokio::test]
    async fn the_private_addresses_of_this_network_stay_closed() {
        let (connector, _site) = on_paper(&[
            ("printer.example", &["192.168.1.9"]),
            ("both.example", &["10.0.0.9", "93.184.216.34"]),
        ])
        .await;
        for host in ["printer.example", "192.168.1.9"] {
            let mut page = tunnel(&connector, &TEST_NONCE, 443, host).await;
            assert_eq!(status(&mut page).await, 403, "{host}");
        }
        let mut public = tunnel(&connector, &TEST_NONCE, 443, "both.example").await;
        assert_eq!(status(&mut public).await, 200);
    }

    #[tokio::test]
    async fn a_runtime_also_seen_through_a_network_ends_the_direct_way() {
        let connectors = PageConnectors::default();
        let profile = std::path::Path::new("both-ways");
        let near = connectors.lease(profile, TEST_NONCE, true).await.unwrap();
        assert!(near.shared.policy.borrow().direct);
        let _far = connectors.lease(profile, TEST_NONCE, false).await.unwrap();
        assert!(!near.shared.policy.borrow().direct);
        let _again = connectors.lease(profile, TEST_NONCE, true).await.unwrap();
        assert!(!near.shared.policy.borrow().direct);
    }

    #[tokio::test]
    async fn a_name_that_means_this_machine_is_the_runtimes_machine() {
        let (mut connector, _site) =
            on_paper(&[("dev.example", &["93.184.216.34", "127.0.0.1"])]).await;
        let mut page = tunnel(&connector, &TEST_NONCE, 443, "dev.example").await;
        let request = timeout(HEADER_DEADLINE, connector.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.port().get(), 443);
        drop(request);
        assert_eq!(status(&mut page).await, 502);
    }

    #[tokio::test]
    async fn page_connector_dispatches_the_exact_port_and_waits_for_workspace_admission() {
        let mut connector = connector().await;
        for (offset, host) in [
            "localhost",
            "sub.localhost.",
            "127.0.0.2",
            "127.1",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "0.0.0.0",
            "[::]",
        ]
        .into_iter()
        .enumerate()
        {
            let port = 8000 + u16::try_from(offset).unwrap();
            let mut accepted = tunnel(&connector, &TEST_NONCE, port, host).await;
            let request = timeout(HEADER_DEADLINE, connector.next_request())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(request.port().get(), port);
            let mut byte = [0];
            assert_eq!(
                accepted.try_read(&mut byte).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            request.complete(Err(io::Error::other(
                "fixture workspace rejected the opening",
            )));
            assert_eq!(status(&mut accepted).await, 502);
        }
    }

    #[tokio::test]
    async fn page_connector_retirement_closes_an_authenticated_socket_awaiting_an_opening() {
        let mut connector = connector().await;
        let mut socket = tunnel(&connector, &TEST_NONCE, 9000, "localhost").await;
        let request = timeout(HEADER_DEADLINE, connector.next_request())
            .await
            .unwrap()
            .unwrap();
        drop(connector);
        let error = timeout(HEADER_DEADLINE, socket.read_u8())
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(request.reply.is_closed());
    }

    #[tokio::test]
    async fn a_reopened_profile_retires_pending_dials_and_requires_its_new_launch_nonce() {
        let profiles = PageConnectors::default();
        let profile = std::path::Path::new("reopened-profile");
        let mut original = profiles.lease(profile, TEST_NONCE, true).await.unwrap();
        let mut pending = tunnel(&original, &TEST_NONCE, 9000, "localhost").await;
        let opening = timeout(HEADER_DEADLINE, original.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(opening.port().get(), 9000);
        drop(original);
        assert_eq!(
            timeout(HEADER_DEADLINE, pending.read_u8())
                .await
                .unwrap()
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(opening.reply.is_closed());

        let nonce = [24; 32];
        let (first, second) = tokio::join!(
            profiles.lease(profile, nonce, true),
            profiles.lease(profile, nonce, true)
        );
        let mut first = first.unwrap();
        let second = second.unwrap();
        let neighboring = profiles
            .lease(std::path::Path::new("neighbor"), [25; 32], true)
            .await
            .unwrap();
        assert_eq!(first.endpoint(), second.endpoint());
        assert_ne!(first.endpoint(), neighboring.endpoint());
        let mut stale = tunnel(&first, &TEST_NONCE, 9001, "localhost").await;
        let mut foreign = tunnel(&neighboring, &nonce, 9001, "localhost").await;
        assert_eq!(status(&mut stale).await, 407);
        assert_eq!(status(&mut foreign).await, 407);
        let mut current = tunnel(&second, &nonce, 9002, "localhost").await;
        let opening = timeout(HEADER_DEADLINE, first.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(opening.port().get(), 9002);
        opening.complete(Err(io::Error::other("fixture rejected this opening")));
        assert_eq!(status(&mut current).await, 502);
    }

    #[tokio::test]
    async fn a_profile_connector_keeps_routing_after_the_launching_window_closes() {
        let connectors = PageConnectors::default();
        let profile = std::path::Path::new("profile");
        let mut launching = connectors.lease(profile, TEST_NONCE, true).await.unwrap();
        // The nonce of a later lease is unused while the connector lives.
        let mut other = connectors.lease(profile, [18; 32], true).await.unwrap();
        let separate = connectors
            .lease(std::path::Path::new("other-profile"), TEST_NONCE, true)
            .await
            .unwrap();
        assert_eq!(launching.endpoint(), other.endpoint());
        assert_ne!(launching.endpoint(), separate.endpoint());
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        {
            let (launch, shown) = (launching.page_launch(), other.page_launch());
            assert!(launch.same_connector(&shown) && !launch.matches(&shown));
            assert!(!launch.same_connector(&separate.page_launch()));
        }

        let mut first = tunnel(&launching, &TEST_NONCE, 9000, "localhost").await;
        let request = timeout(HEADER_DEADLINE, launching.next_request())
            .await
            .unwrap()
            .unwrap();
        request.complete(Err(io::Error::other("fixture denial")));
        assert_eq!(status(&mut first).await, 502);
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        let closed = launching.page_launch();
        drop(launching);
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        assert!(!closed.is_live() && closed.connector_is_live());

        // The page another window shows still reaches its workspace.
        let mut later = tunnel(&other, &TEST_NONCE, 9001, "localhost").await;
        let request = timeout(HEADER_DEADLINE, other.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.port().get(), 9001);
        drop(request);
        assert_eq!(status(&mut later).await, 502);

        drop(other);
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        {
            assert!(!closed.connector_is_live());
            let rebound = connectors.lease(profile, TEST_NONCE, true).await.unwrap();
            assert!(!rebound.page_launch().same_connector(&closed));
        }
    }
}

#[cfg(test)]
#[path = "page_connector/phase2_desktop_web_partitions.rs"]
mod phase2_desktop_web_partitions;

#[cfg(test)]
#[path = "page_connector/proxies.rs"]
mod proxies;
