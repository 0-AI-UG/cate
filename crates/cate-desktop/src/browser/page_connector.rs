//! Dial requests on the authenticated private browser-host channel.
//!
//! A fixed binary record carries only the connection target. HTTP headers,
//! proxy credentials and TLS stay out of this framing. The host keeps the
//! original URL for the HTTP authority, TLS name and WebSocket handshake.
//! Each connection starts with a private 32-byte nonce followed by `CBP1`, a scheme byte
//! (HTTP=1, HTTPS=2, WS=3, WSS=4), an explicit big-endian port, a one-byte
//! host length, then that many ASCII bytes. IPv6 literals use brackets.
//! The listener authenticates and routes the request before replying with
//! one byte. Zero means that the tunnel is ready. One means denial.

use crate::WorkspaceTunnelOpening;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    num::NonZeroU16,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use zeroize::Zeroizing;

#[cfg(all(target_os = "macos", feature = "native-ui"))]
use std::sync::Weak;

pub(super) const DIAL_HEADER_BYTES: usize = 8;
pub(super) const MAX_DIAL_HOST_BYTES: usize = 254;
const VERSION: &[u8; 4] = b"CBP1";
const READY: u8 = 0;
const DENIED: u8 = 1;
const MAX_CONNECTIONS: usize = 16;
const MAX_PENDING_OPENINGS: usize = 8;
const HEADER_DEADLINE: Duration = Duration::from_secs(2);
const TUNNEL_DEADLINE: Duration = Duration::from_secs(8);
const REPLY_DEADLINE: Duration = Duration::from_secs(1);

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
    /// Any leasing window still attached may admit the next dial.
    requests: tokio::sync::Mutex<mpsc::Receiver<LoopbackDial>>,
    listener: JoinHandle<()>,
}

/// Immutable launch credentials associated with one live window lease.
#[cfg(all(target_os = "macos", feature = "native-ui"))]
#[derive(Clone)]
pub struct PageLaunch {
    port: u16,
    nonce: Arc<Zeroizing<[u8; 32]>>,
    connector: Weak<()>,
    window: Weak<()>,
    page_epoch: Option<cate_model::EpochId>,
}

#[cfg(all(target_os = "macos", feature = "native-ui"))]
impl PageLaunch {
    pub(super) fn details(&self) -> (u16, &[u8; 32]) {
        (self.port, &self.nonce)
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
    pub async fn bind(address: SocketAddr, nonce: [u8; 32]) -> io::Result<Self> {
        if address != (Ipv4Addr::LOCALHOST, 0).into() || nonce == [0; 32] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser connector requires an ephemeral IPv4 loopback address and nonce",
            ));
        }
        let listener = TcpListener::bind(address).await?;
        let endpoint = listener.local_addr()?;
        let nonce = Arc::new(Zeroizing::new(nonce));
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        let launch_nonce = nonce.clone();
        let (sender, requests) = mpsc::channel(MAX_PENDING_OPENINGS);
        let listener = tokio::spawn(serve(listener, nonce, sender));
        Ok(Self {
            shared: Arc::new(SharedConnector {
                endpoint,
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                nonce: launch_nonce,
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                lifetime: Arc::new(()),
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
pub(crate) struct PageConnectors(
    tokio::sync::Mutex<
        std::collections::BTreeMap<std::path::PathBuf, std::sync::Weak<SharedConnector>>,
    >,
);

impl PageConnectors {
    /// Lease the profile's live connector, or bind one with `nonce`.
    pub(crate) async fn lease(
        &self,
        profile: &std::path::Path,
        nonce: [u8; 32],
    ) -> io::Result<PageConnector> {
        let mut connectors = self.0.lock().await;
        connectors.retain(|_, shared| shared.strong_count() > 0);
        if let Some(shared) = connectors.get(profile).and_then(std::sync::Weak::upgrade) {
            return Ok(PageConnector {
                shared,
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                window: Arc::new(()),
                #[cfg(all(target_os = "macos", feature = "native-ui"))]
                page_epoch: None,
            });
        }
        let connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), nonce).await?;
        connectors.insert(profile.to_owned(), Arc::downgrade(&connector.shared));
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

async fn serve(
    listener: TcpListener,
    nonce: Arc<Zeroizing<[u8; 32]>>,
    requests: mpsc::Sender<LoopbackDial>,
) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = requests.closed() => return,
            _ = connections.join_next(), if !connections.is_empty() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                let Ok((socket, peer)) = accepted else { return };
                if peer.ip().is_loopback() {
                    connections.spawn(serve_connection(socket, nonce.clone(), requests.clone()));
                }
            }
        }
    }
}

async fn serve_connection(
    mut socket: TcpStream,
    nonce: Arc<Zeroizing<[u8; 32]>>,
    requests: mpsc::Sender<LoopbackDial>,
) {
    let result = async {
        let port = timeout(HEADER_DEADLINE, read_loopback_port(&mut socket, &nonce)).await??;
        timeout(TUNNEL_DEADLINE, async {
            let (reply, opening) = oneshot::channel();
            requests
                .try_send(LoopbackDial { port, reply })
                .map_err(|_| io::Error::other("workspace browser dial is unavailable"))?;
            opening
                .await
                .map_err(|_| io::Error::other("workspace browser dial was retired"))??
                .connect()
                .await
        })
        .await?
    }
    .await;
    let status = if result.is_ok() { READY } else { DENIED };
    if timeout(REPLY_DEADLINE, socket.write_u8(status))
        .await
        .is_ok_and(|result| result.is_ok())
        && let Ok(tunnel) = result
    {
        let _ = tunnel.forward(socket).await;
    }
}

async fn read_loopback_port(
    socket: &mut (impl AsyncRead + Unpin),
    nonce: &[u8; 32],
) -> io::Result<NonZeroU16> {
    let mut provided = Zeroizing::new([0; 32]);
    socket.read_exact(&mut *provided).await?;
    let difference = provided
        .iter()
        .zip(nonce)
        .fold(0, |difference, (actual, expected)| {
            difference | (actual ^ expected)
        });
    if difference != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "browser dial denied",
        ));
    }
    let mut header = [0; DIAL_HEADER_BYTES];
    socket.read_exact(&mut header).await?;
    let header = DialHeader::decode(header)?;
    let mut host = [0; MAX_DIAL_HOST_BYTES];
    let host = &mut host[..header.host_bytes()];
    socket.read_exact(host).await?;
    let authority = header.authority(host)?;
    let loopback = match authority.host {
        DialHost::Ip(ip) => {
            let ip = ip.to_canonical();
            ip.is_loopback() || ip.is_unspecified()
        }
        DialHost::Domain(name) => {
            let name = name.strip_suffix('.').unwrap_or(&name);
            name == "localhost" || name.ends_with(".localhost")
        }
    };
    if !loopback {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "browser dial denied",
        ));
    }
    Ok(authority.port)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DialScheme {
    Http,
    Https,
    Ws,
    Wss,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum DialHost {
    Ip(IpAddr),
    Domain(Box<str>),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct DialAuthority {
    pub(super) scheme: DialScheme,
    pub(super) host: DialHost,
    pub(super) port: NonZeroU16,
}

#[derive(Debug)]
pub(super) struct DialHeader {
    scheme: DialScheme,
    port: NonZeroU16,
    host_bytes: usize,
}

impl DialHeader {
    /// Validate the fixed header before reading the host from the wire.
    pub(super) fn decode(bytes: [u8; DIAL_HEADER_BYTES]) -> io::Result<Self> {
        if &bytes[..4] != VERSION {
            return Err(invalid("unrecognized browser dial version"));
        }
        let scheme = match bytes[4] {
            1 => DialScheme::Http,
            2 => DialScheme::Https,
            3 => DialScheme::Ws,
            4 => DialScheme::Wss,
            _ => return Err(invalid("unsupported browser dial scheme")),
        };
        let port = NonZeroU16::new(u16::from_be_bytes([bytes[5], bytes[6]]))
            .ok_or_else(|| invalid("browser dial requires an explicit nonzero port"))?;
        let host_bytes = usize::from(bytes[7]);
        if !(1..=MAX_DIAL_HOST_BYTES).contains(&host_bytes) {
            return Err(invalid("browser dial host exceeds its length limits"));
        }
        Ok(Self {
            scheme,
            port,
            host_bytes,
        })
    }

    pub(super) fn host_bytes(&self) -> usize {
        self.host_bytes
    }

    pub(super) fn authority(self, bytes: &[u8]) -> io::Result<DialAuthority> {
        if bytes.len() != self.host_bytes {
            return Err(invalid(
                "browser dial host length disagrees with its header",
            ));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid("invalid browser dial host"))?;
        let host = parse_host(text).ok_or_else(|| invalid("invalid browser dial host"))?;
        Ok(DialAuthority {
            scheme: self.scheme,
            host,
            port: self.port,
        })
    }
}

fn parse_host(text: &str) -> Option<DialHost> {
    if let Some(ipv6) = text
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
    {
        return Some(DialHost::Ip(IpAddr::V6(ipv6.parse::<Ipv6Addr>().ok()?)));
    }
    if let Ok(ipv4) = text.parse::<Ipv4Addr>() {
        return Some(DialHost::Ip(IpAddr::V4(ipv4)));
    }

    // The sender normalizes international names to ASCII. Domain names use
    // lowercase DNS labels and may retain the final dot for absolute lookup.
    let name = text.strip_suffix('.').unwrap_or(text);
    if name.len() > 253
        || !name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
    {
        return None;
    }
    let last = name.rsplit('.').next()?;
    // Reject legacy numeric IPv4 spellings before the DNS resolver can
    // interpret them. Only a typed literal from the branch above is accepted.
    if last.bytes().all(|byte| byte.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .is_some_and(|tail| tail.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return None;
    }
    Some(DialHost::Domain(text.into()))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_NONCE: [u8; 32] = [17; 32];

    fn header(scheme: u8, port: u16, length: u8) -> [u8; DIAL_HEADER_BYTES] {
        let [high, low] = port.to_be_bytes();
        [b'C', b'B', b'P', b'1', scheme, high, low, length]
    }

    fn authority(scheme: u8, port: u16, host: &[u8]) -> io::Result<DialAuthority> {
        let request = DialHeader::decode(header(scheme, port, host.len().try_into().unwrap()))?;
        assert_eq!(request.host_bytes(), host.len());
        request.authority(host)
    }

    #[test]
    fn page_connector_preserves_the_original_scheme_and_explicit_port() {
        for (tag, scheme, port, text, host) in [
            (
                1,
                DialScheme::Http,
                80,
                "127.0.0.1",
                DialHost::Ip(Ipv4Addr::LOCALHOST.into()),
            ),
            (
                2,
                DialScheme::Https,
                443,
                "example.test",
                DialHost::Domain("example.test".into()),
            ),
            (
                3,
                DialScheme::Ws,
                8001,
                "[::1]",
                DialHost::Ip(Ipv6Addr::LOCALHOST.into()),
            ),
            (
                4,
                DialScheme::Wss,
                65535,
                "xn--bcher-kva.example.",
                DialHost::Domain("xn--bcher-kva.example.".into()),
            ),
        ] {
            let request = authority(tag, port, text.as_bytes()).unwrap();
            assert_eq!(
                request,
                DialAuthority {
                    scheme,
                    host,
                    port: NonZeroU16::new(port).unwrap()
                }
            );
        }
    }

    #[test]
    fn page_connector_rejects_invalid_headers_and_body_lengths() {
        let mut wrong_version = header(1, 80, 9);
        wrong_version[3] = b'2';
        for bytes in [
            wrong_version,
            header(5, 80, 9),
            header(1, 0, 9),
            header(1, 80, 0),
            header(1, 80, 255),
        ] {
            assert!(DialHeader::decode(bytes).is_err());
        }
        for body in [b"localhost".as_slice(), b"localhost\r\n"] {
            assert!(
                DialHeader::decode(header(1, 80, 10))
                    .unwrap()
                    .authority(body)
                    .is_err()
            );
        }
        let maximum = format!(
            "{}.{}.{}.{}.",
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(61)
        );
        assert_eq!(maximum.len(), MAX_DIAL_HOST_BYTES);
        assert_eq!(
            authority(1, 80, maximum.as_bytes()).unwrap().host,
            DialHost::Domain(maximum.into())
        );
    }

    #[test]
    fn page_connector_rejects_untyped_or_injected_authorities() {
        for host in [
            b"localhost\r\n".as_slice(),
            b"local host",
            b"local\0host",
            b"bad\xff",
            b"user@host",
            b"localhost:80",
            b"example.test/path",
            b"example%2etest",
            b"example..test",
            b"EXAMPLE.test",
            b"example.test..",
            b"-host.test",
            b"::1",
            b"[fe80::1%lo0]",
            b"127.1",
            b"2130706433",
            b"0x7f000001",
            b"0177.0.0.1",
        ] {
            assert!(authority(1, 80, host).is_err(), "{host:?}");
        }
    }

    async fn connector() -> PageConnector {
        PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), TEST_NONCE)
            .await
            .unwrap()
    }

    async fn peer(
        connector: &PageConnector,
        nonce: &[u8; 32],
        scheme: u8,
        port: u16,
        host: &[u8],
    ) -> TcpStream {
        let mut socket = TcpStream::connect(connector.endpoint()).await.unwrap();
        let mut request = Vec::from(nonce.as_slice());
        request.extend_from_slice(&header(scheme, port, host.len().try_into().unwrap()));
        request.extend_from_slice(host);
        socket.write_all(&request).await.unwrap();
        socket
    }

    async fn status(peer: &mut TcpStream) -> u8 {
        timeout(HEADER_DEADLINE, peer.read_u8())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn page_connector_denies_unauthenticated_and_nonloopback_peers_before_dispatch() {
        let connector = connector().await;
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        assert_eq!(
            connector.page_launch().details(),
            (connector.endpoint().port(), &TEST_NONCE)
        );
        let mut unauthenticated = TcpStream::connect(connector.endpoint()).await.unwrap();
        unauthenticated.write_all(&[18; 32]).await.unwrap();
        assert_eq!(status(&mut unauthenticated).await, DENIED);
        let denied_hosts = [
            b"example.test".as_slice(),
            b"203.0.113.12",
            b"169.254.169.254",
            b"192.168.1.2",
            b"[::ffff:192.168.1.2]",
            b"notlocalhost",
            b"localhost.example.test",
            b"localhost\r\n",
            b"127.1",
        ];
        for scheme in 1..=4 {
            for host in denied_hosts {
                let mut denied = peer(&connector, &TEST_NONCE, scheme, 8000, host).await;
                assert_eq!(
                    status(&mut denied).await,
                    DENIED,
                    "scheme {scheme}, {host:?}"
                );
            }
        }
        assert!(matches!(
            connector.shared.requests.try_lock().unwrap().try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn page_connector_dispatches_the_exact_port_and_waits_for_workspace_admission() {
        let mut connector = connector().await;
        for (offset, host) in [
            b"localhost".as_slice(),
            b"sub.localhost.",
            b"127.0.0.2",
            b"[::1]",
            b"[::ffff:127.0.0.1]",
            b"0.0.0.0",
            b"[::]",
        ]
        .into_iter()
        .enumerate()
        {
            let port = 8000 + u16::try_from(offset).unwrap();
            let mut accepted = peer(&connector, &TEST_NONCE, 4, port, host).await;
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
            assert_eq!(status(&mut accepted).await, DENIED);
        }
    }

    #[tokio::test]
    async fn page_connector_retirement_closes_an_authenticated_socket_awaiting_an_opening() {
        let mut connector = connector().await;
        let mut socket = peer(&connector, &TEST_NONCE, 1, 9000, b"localhost").await;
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
        let mut original = profiles.lease(profile, TEST_NONCE).await.unwrap();
        let mut pending = peer(&original, &TEST_NONCE, 1, 9000, b"localhost").await;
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
            profiles.lease(profile, nonce),
            profiles.lease(profile, nonce)
        );
        let mut first = first.unwrap();
        let second = second.unwrap();
        let neighboring = profiles
            .lease(std::path::Path::new("neighbor"), [25; 32])
            .await
            .unwrap();
        assert_eq!(first.endpoint(), second.endpoint());
        assert_ne!(first.endpoint(), neighboring.endpoint());
        let mut stale = peer(&first, &TEST_NONCE, 1, 9001, b"localhost").await;
        let mut foreign = peer(&neighboring, &nonce, 1, 9001, b"localhost").await;
        assert_eq!(status(&mut stale).await, DENIED);
        assert_eq!(status(&mut foreign).await, DENIED);
        let mut current = peer(&second, &nonce, 1, 9002, b"localhost").await;
        let opening = timeout(HEADER_DEADLINE, first.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(opening.port().get(), 9002);
        opening.complete(Err(io::Error::other("fixture rejected this opening")));
        assert_eq!(status(&mut current).await, DENIED);
    }

    #[tokio::test]
    async fn a_profile_connector_keeps_routing_after_the_launching_window_closes() {
        let connectors = PageConnectors::default();
        let profile = std::path::Path::new("profile");
        let mut launching = connectors.lease(profile, TEST_NONCE).await.unwrap();
        // The nonce of a later lease is unused while the connector lives.
        let mut other = connectors.lease(profile, [18; 32]).await.unwrap();
        let separate = connectors
            .lease(std::path::Path::new("other-profile"), TEST_NONCE)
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

        let mut first = peer(&launching, &TEST_NONCE, 1, 9000, b"localhost").await;
        let request = timeout(HEADER_DEADLINE, launching.next_request())
            .await
            .unwrap()
            .unwrap();
        request.complete(Err(io::Error::other("fixture denial")));
        assert_eq!(status(&mut first).await, DENIED);
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        let closed = launching.page_launch();
        drop(launching);
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        assert!(!closed.is_live() && closed.connector_is_live());

        // The page another window shows still reaches its workspace.
        let mut later = peer(&other, &TEST_NONCE, 1, 9001, b"localhost").await;
        let request = timeout(HEADER_DEADLINE, other.next_request())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.port().get(), 9001);
        drop(request);
        assert_eq!(status(&mut later).await, DENIED);

        drop(other);
        #[cfg(all(target_os = "macos", feature = "native-ui"))]
        {
            assert!(!closed.connector_is_live());
            let rebound = connectors.lease(profile, TEST_NONCE).await.unwrap();
            assert!(!rebound.page_launch().same_connector(&closed));
        }
    }
}

#[cfg(test)]
#[path = "page_connector/phase2_desktop_web_partitions.rs"]
mod phase2_desktop_web_partitions;
