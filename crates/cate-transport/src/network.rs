//! The one way to reach a workspace or computer over the network, for every
//! client: direct TLS between pinned keys, found on this network or through
//! Cate Connect, else relayed by it.

#[cfg(target_os = "macos")]
use crate::local_discovery::Bonjour;
use crate::{
    BulkChannel, DirectConnection, DirectDialer, DirectIdentity, Frame, FrameReader, FrameWriter,
    NegotiatedConnection, TunnelChannel, connect_relay_mux, open_relay_route, relay_mux,
    rendezvous::Rendezvous,
};
use cate_protocol::{
    BulkHandle, ClientDeclaration, Compatibility, HelloInfo, Message, Reply, RpcErrorCode,
    RpcMethod, VersionInfo,
    rendezvous::{ConnectService, WorkspaceScope},
    tunnel_rpc::TunnelTicket,
};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex as CacheMutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::Mutex,
    time::{Instant, timeout_at},
};

const HANDSHAKE: Duration = Duration::from_secs(5);
const DIRECT_PROBE: Duration = Duration::from_secs(2);
#[cfg(target_os = "macos")]
mod lan;
mod pairing;
pub use pairing::{pairing_failure, redeem_anywhere};

/// What an advertisement on this network names a runtime by.
pub fn discovery_hint(runtime_pin: &[u8; 44]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(runtime_pin)
        .iter()
        .flat_map(|byte| [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]])
        .map(char::from)
        .collect()
}

/// The read half of a connection, however it goes.
pub type NetworkReader = Box<dyn AsyncRead + Send + Unpin>;
/// The write half of a connection, however it goes.
pub type NetworkWriter = Box<dyn AsyncWrite + Send + Unpin>;

trait RelayIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<S: AsyncRead + AsyncWrite + Send + Unpin> RelayIo for S {}
type RelayFuture = Pin<Box<dyn Future<Output = io::Result<Box<dyn RelayIo>>> + Send>>;
type RelayDial = dyn Fn(Instant) -> RelayFuture + Send + Sync;

/// An explicitly pinned workspace route for the desktop reconnect session.
/// Workspace TLS always authenticates the configured runtime key.
#[derive(Clone)]
pub struct NetworkWorkspaceEndpoint {
    route: Arc<NetworkRoute>,
}

struct NetworkRoute {
    identity: DirectIdentity,
    runtime: [u8; 44],
    direct: Option<DirectRoute>,
    relay: Option<Box<RelayDial>>,
    /// The workspace of the machine behind the pin that connections name.
    workspace: Option<String>,
}

/// Where this network says a runtime is, asked of the platform. Untrusted: an
/// address counts only once it passed the pinned handshake.
pub type Nearby = dyn Fn() -> Pin<Box<dyn Future<Output = Vec<SocketAddr>> + Send>> + Send + Sync;

/// The most addresses one search may have tried.
const MAX_NEARBY: usize = 8;

struct DirectRoute {
    nearby: Option<Arc<Nearby>>,
    bind: SocketAddr,
    saved: CacheMutex<Option<SocketAddr>>,
    #[cfg(target_os = "macos")]
    bonjour: Option<(Bonjour, u32)>,
    discovery: Option<(Rendezvous, WorkspaceScope)>,
    /// Say in words for people why Cate Connect did not help.
    explain: bool,
}

/// Why no way to a paired workspace was found, in Electron's words.
pub const MACHINE_OFFLINE: &str =
    "Its machine is asleep or off, or shares on its own network only.";
pub const SERVICE_UNREACHABLE: &str =
    "Cate Connect is unreachable. Check your internet connection.";
pub const NO_WAY_THROUGH: &str = "No way through. A firewall may be blocking it.";
pub const SERVICE_FAILED: &str = "Cate Connect could not open a connection.";

/// The connection card shows such a message as it is.
pub fn no_way(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NetworkUnreachable, message)
}

/// The words for a request the service did not grant.
pub fn service_failure(error: &io::Error) -> io::Error {
    no_way(match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => MACHINE_OFFLINE,
        io::ErrorKind::ResourceBusy | io::ErrorKind::InvalidData => SERVICE_FAILED,
        _ => SERVICE_UNREACHABLE,
    })
}

/// A newly found address, kept only once the workspace admitted the device
/// over it.
pub struct PendingAddress {
    route: Arc<NetworkRoute>,
    observed: Option<SocketAddr>,
    address: SocketAddr,
}

impl PendingAddress {
    /// Keep the address for reconnecting, unless a newer one took its place.
    pub fn confirm(self) -> io::Result<()> {
        if let Some(direct) = &self.route.direct {
            let mut saved = direct
                .saved
                .lock()
                .map_err(|_| io::Error::other("workspace address cache unavailable"))?;
            if *saved == self.observed {
                *saved = Some(self.address);
            }
        }
        Ok(())
    }
}

/// Pinned service address and workspace scope supplied by workspace pairing.
pub struct WorkspaceRendezvous {
    pub address: SocketAddr,
    pub service_pin: [u8; 44],
    pub workspace: WorkspaceScope,
}

/// Pinned relay listener supplied by workspace pairing.
pub struct WorkspaceRelay {
    pub address: SocketAddr,
    pub service_pin: [u8; 44],
}

impl PartialEq for NetworkWorkspaceEndpoint {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.route, &other.route)
    }
}
impl Eq for NetworkWorkspaceEndpoint {}

impl NetworkWorkspaceEndpoint {
    pub fn direct(
        bind: SocketAddr,
        address: SocketAddr,
        runtime: [u8; 44],
        identity: DirectIdentity,
    ) -> io::Result<Self> {
        let direct = DirectRoute::new(bind, Some(address), None)?;
        Self::new(runtime, identity, Some(direct), None)
    }

    /// Enable LAN discovery after the saved address fails to reach pinned TLS.
    #[cfg(target_os = "macos")]
    pub fn direct_with_bonjour(
        bind: SocketAddr,
        address: SocketAddr,
        runtime: [u8; 44],
        identity: DirectIdentity,
        bonjour: Bonjour,
        interface: u32,
    ) -> io::Result<Self> {
        let mut direct = DirectRoute::new(bind, Some(address), None)?;
        direct.bonjour = Some((bonjour, interface));
        Self::new(runtime, identity, Some(direct), None)
    }

    /// Reach a paired workspace wherever it is: at its saved address, on this
    /// network, where `service` says it is now, and through the service's relay.
    pub fn from_anywhere(
        bind: SocketAddr,
        saved: SocketAddr,
        runtime: [u8; 44],
        identity: DirectIdentity,
        workspace: WorkspaceScope,
        service: &ConnectService,
        #[cfg(target_os = "macos")] bonjour: Option<(Bonjour, u32)>,
    ) -> io::Result<Self> {
        let pin = DirectIdentity::public_key_from_raw(&service.key);
        let rendezvous = Rendezvous::new(service.rendezvous(), pin, identity.clone());
        let mut direct =
            DirectRoute::new(bind, Some(saved), Some((rendezvous.clone(), workspace)))?;
        direct.explain = true;
        #[cfg(target_os = "macos")]
        {
            direct.bonjour = bonjour;
        }
        let device = identity.clone();
        let relay = service.relay();
        let dial = move |deadline| {
            let (rendezvous, device, relay) = (rendezvous.clone(), device.clone(), relay.clone());
            async move {
                let offer = rendezvous
                    .request_relay(workspace, runtime, deadline)
                    .await
                    .map_err(|error| service_failure(&error))?
                    .ok_or_else(|| no_way(SERVICE_FAILED))?;
                if device.public_key().last_chunk() != Some(&offer.device_key) {
                    return Err(no_way(SERVICE_FAILED));
                }
                open_relay_route(relay, pin, &device, offer.route, deadline)
                    .await
                    .map_err(|_| no_way(NO_WAY_THROUGH))
            }
        };
        Self::new(runtime, identity, Some(direct), Some(box_relay(dial)))
    }

    pub fn relay<S, F, D>(runtime: [u8; 44], identity: DirectIdentity, dial: F) -> io::Result<Self>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
        F: Fn(Instant) -> D + Send + Sync + 'static,
        D: Future<Output = io::Result<S>> + Send + 'static,
    {
        Self::new(runtime, identity, None, Some(box_relay(dial)))
    }

    /// Try direct QUIC first. Only a timeout reaching authenticated TLS
    /// permits using the injected relay. Both use the same runtime pin.
    pub fn direct_with_relay<S, F, D>(
        bind: SocketAddr,
        address: SocketAddr,
        runtime: [u8; 44],
        identity: DirectIdentity,
        dial: F,
    ) -> io::Result<Self>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
        F: Fn(Instant) -> D + Send + Sync + 'static,
        D: Future<Output = io::Result<S>> + Send + 'static,
    {
        let direct = DirectRoute::new(bind, Some(address), None)?;
        Self::new(runtime, identity, Some(direct), Some(box_relay(dial)))
    }

    /// Resolve a paired workspace when its saved address cannot reach TLS.
    /// A resolved address enters the reconnect cache after a pinned handshake.
    pub fn discovered(
        bind: SocketAddr,
        saved: Option<SocketAddr>,
        runtime: [u8; 44],
        identity: DirectIdentity,
        rendezvous: WorkspaceRendezvous,
    ) -> io::Result<Self> {
        let direct = DirectRoute::discovered(bind, saved, &identity, rendezvous)?;
        Self::new(runtime, identity, Some(direct), None)
    }

    pub fn discovered_with_relay<S, F, D>(
        bind: SocketAddr,
        saved: Option<SocketAddr>,
        runtime: [u8; 44],
        identity: DirectIdentity,
        rendezvous: WorkspaceRendezvous,
        dial: F,
    ) -> io::Result<Self>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
        F: Fn(Instant) -> D + Send + Sync + 'static,
        D: Future<Output = io::Result<S>> + Send + 'static,
    {
        let direct = DirectRoute::discovered(bind, saved, &identity, rendezvous)?;
        Self::new(runtime, identity, Some(direct), Some(box_relay(dial)))
    }

    /// Discover Direct addresses and request a fresh relay route when they
    /// cannot reach authenticated TLS. The relay and workspace pins are separate.
    pub fn discovered_with_service_relay(
        bind: SocketAddr,
        saved: Option<SocketAddr>,
        runtime: [u8; 44],
        identity: DirectIdentity,
        rendezvous: WorkspaceRendezvous,
        relay: WorkspaceRelay,
    ) -> io::Result<Self> {
        let WorkspaceRelay {
            address,
            service_pin,
        } = relay;
        if address.port() == 0
            || address.ip().is_unspecified()
            || !DirectIdentity::valid_public_key(&service_pin)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pinned relay endpoint",
            ));
        }
        let discovery = rendezvous.into_service(&identity)?;
        let direct = DirectRoute::new(bind, saved, Some(discovery.clone()))?;
        let device = identity.clone();
        let dial = move |deadline| {
            let (service, scope) = discovery.clone();
            let device = device.clone();
            async move {
                let offer = service
                    .request_relay(scope, runtime, deadline)
                    .await?
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "workspace relay unavailable")
                    })?;
                if device.public_key().last_chunk() != Some(&offer.device_key) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "workspace relay offer names a different device",
                    ));
                }
                open_relay_route(address, service_pin, &device, offer.route, deadline).await
            }
        };
        Self::new(runtime, identity, Some(direct), Some(box_relay(dial)))
    }

    fn new(
        runtime: [u8; 44],
        identity: DirectIdentity,
        direct: Option<DirectRoute>,
        relay: Option<Box<RelayDial>>,
    ) -> io::Result<Self> {
        if !DirectIdentity::valid_public_key(&runtime) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pinned workspace endpoint",
            ));
        }
        Ok(Self {
            route: Arc::new(NetworkRoute {
                identity,
                runtime,
                direct,
                relay,
                workspace: None,
            }),
        })
    }

    /// Ask `nearby` when the saved address does not answer: for a platform
    /// that browses the network itself. Call before the endpoint is shared.
    pub fn with_nearby(mut self, nearby: Arc<Nearby>) -> Self {
        let route =
            Arc::get_mut(&mut self.route).expect("an endpoint is set up before it is shared");
        if let Some(direct) = &mut route.direct {
            direct.nearby = Some(nearby);
        }
        self
    }

    /// Name the workspace of the machine; without one a connection is for
    /// the runtime behind the pin itself. Call before the endpoint is shared.
    pub fn naming(mut self, workspace: Option<String>) -> Self {
        let route = Arc::get_mut(&mut self.route).expect("an endpoint names before it is shared");
        route.workspace = workspace;
        self
    }

    /// The workspace of the computer that connections name.
    pub fn named(&self) -> Option<&str> {
        self.route.workspace.as_deref()
    }

    /// Connect by the first way that reaches the pinned runtime: its saved
    /// address, this network, where Cate Connect says it is, then the relay.
    pub async fn dial(&self, declaration: ClientDeclaration) -> io::Result<Box<NetworkSession>> {
        let route = &self.route;
        let version = VersionInfo::default();
        if declaration.public_key != *route.identity.public_key() || !declaration.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace declaration does not match its TLS identity",
            ));
        }
        if let Some(direct) = &route.direct
            && let Some(control) = direct.dial(route, &version, &declaration).await?
        {
            return Ok(control);
        }
        let relay = route.relay.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "no reachable discovered workspace endpoint",
            )
        })?;
        let deadline = Instant::now() + HANDSHAKE;
        let explain = route.direct.as_ref().is_some_and(|direct| direct.explain);
        let stream = timeout_at(deadline, relay(deadline))
            .await
            .map_err(|_| match explain {
                true => no_way(NO_WAY_THROUGH),
                false => {
                    io::Error::new(io::ErrorKind::TimedOut, "workspace relay opening deadline")
                }
            })??;
        let (connection, control) = connect_relay_mux(
            stream,
            &route.identity,
            route.runtime,
            cate_protocol::HelloInfo::from(version).naming(route.workspace.clone()),
            declaration,
            deadline,
        )
        .await
        .map_err(|error| match error.kind() {
            // Not the paired runtime, or it refuses this device.
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData => error,
            _ if explain => no_way(SERVICE_FAILED),
            _ => error,
        })?;
        Ok(NetworkSession::new(
            control,
            NetworkResources(std::sync::Arc::new(Resources::Relay(
                Mutex::new(connection),
                route.workspace.clone(),
            ))),
        ))
    }
}

impl DirectRoute {
    fn new(
        bind: SocketAddr,
        saved: Option<SocketAddr>,
        discovery: Option<(Rendezvous, WorkspaceScope)>,
    ) -> io::Result<Self> {
        if saved.is_some_and(|address| address.port() == 0 || address.ip().is_unspecified()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pinned workspace endpoint",
            ));
        }
        Ok(Self {
            nearby: None,
            bind,
            saved: CacheMutex::new(saved),
            #[cfg(target_os = "macos")]
            bonjour: None,
            discovery,
            explain: false,
        })
    }

    fn discovered(
        bind: SocketAddr,
        saved: Option<SocketAddr>,
        identity: &DirectIdentity,
        config: WorkspaceRendezvous,
    ) -> io::Result<Self> {
        Self::new(bind, saved, Some(config.into_service(identity)?))
    }

    async fn dial(
        &self,
        route: &Arc<NetworkRoute>,
        version: &VersionInfo,
        declaration: &ClientDeclaration,
    ) -> io::Result<Option<Box<NetworkSession>>> {
        let cached = *self
            .saved
            .lock()
            .map_err(|_| io::Error::other("workspace address cache unavailable"))?;
        let dialer = DirectDialer::bind(self.bind, &route.identity, route.runtime)?
            .naming(route.workspace.clone());
        let probe = |address, probe_deadline, deadline| {
            dialer.connect_session_with_probe_deadline(
                address,
                version.clone(),
                declaration.clone(),
                probe_deadline,
                deadline,
            )
        };
        let has_alternative =
            self.discovery.is_some() || route.relay.is_some() || self.nearby.is_some();
        #[cfg(target_os = "macos")]
        let has_alternative = has_alternative || self.bonjour.is_some();
        let mut saved_timeout = None;
        if let Some(address) = cached {
            let budget = if has_alternative {
                DIRECT_PROBE
            } else {
                HANDSHAKE
            };
            let now = Instant::now();
            match probe(address, now + budget, now + HANDSHAKE).await {
                Ok((connection, control)) => {
                    return Ok(Some(direct_control(dialer, connection, control)));
                }
                Err(error) if has_alternative && DirectDialer::is_reachability_timeout(&error) => {
                    saved_timeout = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        // Without an answer nearby soon, the service knows more.
        #[cfg(target_os = "macos")]
        let budget = if self.explain {
            DIRECT_PROBE
        } else {
            HANDSHAKE
        };
        #[cfg(target_os = "macos")]
        if let Some((address, connection, control)) =
            lan::connect(self, cached, &dialer, route, version, declaration, budget).await?
        {
            let mut control = direct_control(dialer, connection, control);
            if control.compatibility == Compatibility::Compatible {
                control.pending_address = Some(PendingAddress {
                    route: Arc::clone(route),
                    observed: cached,
                    address,
                });
            }
            return Ok(Some(control));
        }
        if let Some(nearby) = &self.nearby {
            for address in nearby()
                .await
                .into_iter()
                .filter(|address| {
                    Some(*address) != cached && address.is_ipv4() == self.bind.is_ipv4()
                })
                .take(MAX_NEARBY)
            {
                let now = Instant::now();
                let probed = dialer
                    .probe_discovered_session(
                        address,
                        version.clone(),
                        declaration.clone(),
                        now + DIRECT_PROBE,
                        now + HANDSHAKE,
                    )
                    .await?;
                if let Some((connection, control)) = probed {
                    let mut control = direct_control(dialer, connection, control);
                    if control.compatibility == Compatibility::Compatible {
                        control.pending_address = Some(PendingAddress {
                            route: Arc::clone(route),
                            observed: cached,
                            address,
                        });
                    }
                    return Ok(Some(control));
                }
            }
        }
        let Some((service, scope)) = &self.discovery else {
            if route.relay.is_none()
                && let Some(error) = saved_timeout
            {
                return Err(error);
            }
            return Ok(None);
        };
        let endpoints = service
            .lookup(*scope, route.runtime, Instant::now() + HANDSHAKE)
            .await
            .and_then(|found| {
                found.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "rendezvous workspace unavailable")
                })
            })
            .map_err(|error| match self.explain {
                true => service_failure(&error),
                false => error,
            })?;
        // The relay carries a workspace whose addresses do not answer soon.
        let deadline = Instant::now()
            + if self.explain {
                DIRECT_PROBE
            } else {
                HANDSHAKE
            };
        let mut candidates = endpoints
            .quic
            .into_iter()
            .filter(|address| Some(*address) != cached && address.is_ipv4() == self.bind.is_ipv4())
            .collect::<Vec<_>>()
            .into_iter();
        while let Some(address) = candidates.next() {
            let budget =
                deadline.saturating_duration_since(Instant::now()) / (candidates.len() as u32 + 1);
            if budget.is_zero() {
                break;
            }
            let now = Instant::now();
            match probe(address, now + budget, now + HANDSHAKE).await {
                Ok((connection, control)) => {
                    self.remember(address)?;
                    return Ok(Some(direct_control(dialer, connection, control)));
                }
                Err(error) if DirectDialer::is_reachability_timeout(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    fn remember(&self, address: SocketAddr) -> io::Result<()> {
        *self
            .saved
            .lock()
            .map_err(|_| io::Error::other("workspace address cache unavailable"))? = Some(address);
        Ok(())
    }
}

impl WorkspaceRendezvous {
    fn into_service(self, identity: &DirectIdentity) -> io::Result<(Rendezvous, WorkspaceScope)> {
        if self.address.port() == 0
            || self.address.ip().is_unspecified()
            || !DirectIdentity::valid_public_key(&self.service_pin)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pinned rendezvous endpoint",
            ));
        }
        let service = Rendezvous::new(self.address, self.service_pin, identity.clone());
        Ok((service, self.workspace))
    }
}

/// An admitted control connection and the way to open more beside it.
pub struct NetworkSession {
    pub version: VersionInfo,
    pub compatibility: Compatibility,
    pub read: FrameReader<NetworkReader>,
    pub write: FrameWriter<NetworkWriter>,
    pub resources: NetworkResources,
    /// An address to keep once the workspace has admitted this device.
    pub pending_address: Option<PendingAddress>,
}

impl NetworkSession {
    fn new<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
        connection: NegotiatedConnection<S>,
        resources: NetworkResources,
    ) -> Box<Self> {
        let version = connection.peer_version().clone();
        let compatibility = connection.compatibility();
        let (read, write) = connection.into_parts();
        Box::new(Self {
            version,
            compatibility,
            read: read.map_io(|io| Box::new(io) as NetworkReader),
            write: write.map_io(|io| Box::new(io) as NetworkWriter),
            resources,
            pending_address: None,
        })
    }
}

/// What bulk data and tunnels of a network connection go through.
#[derive(Clone)]
pub struct NetworkResources(std::sync::Arc<Resources>);

enum Resources {
    Direct {
        _dialer: Box<DirectDialer>,
        connection: DirectConnection,
    },
    Relay(Mutex<relay_mux::Connection>, Option<String>),
}

impl NetworkResources {
    pub async fn bulk(
        &self,
        declaration: ClientDeclaration,
        handle: BulkHandle,
        deadline: Instant,
    ) -> io::Result<BulkChannel<NetworkReader, NetworkWriter>> {
        match &*self.0 {
            Resources::Direct { connection, .. } => {
                negotiated_bulk_channel(connection.connect_bulk(handle, deadline).await?)
            }
            Resources::Relay(connection, workspace) => {
                let stream = timeout_at(deadline, async { connection.lock().await.open().await })
                    .await
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "workspace relay resource deadline")
                    })??;
                let hello = HelloInfo::from(VersionInfo::default()).naming(workspace.clone());
                bulk_channel(stream, hello, declaration, handle, deadline).await
            }
        }
    }

    /// A tunnel to a loopback port of the runtime's machine; the caller waits
    /// for it to be ready.
    pub async fn tunnel(
        &self,
        declaration: ClientDeclaration,
        ticket: TunnelTicket,
        deadline: Instant,
    ) -> io::Result<TunnelChannel<NetworkReader, NetworkWriter>> {
        match &*self.0 {
            Resources::Direct { connection, .. } => {
                negotiated_tunnel_channel(connection.connect_tunnel(ticket, deadline).await?)
            }
            Resources::Relay(connection, workspace) => {
                let stream = connection.lock().await.open().await?;
                let hello = HelloInfo::from(VersionInfo::default()).naming(workspace.clone());
                tunnel_channel(stream, hello, declaration, ticket, deadline).await
            }
        }
    }
}

fn direct_control(
    dialer: DirectDialer,
    connection: DirectConnection,
    negotiated: NegotiatedConnection<crate::DirectStream>,
) -> Box<NetworkSession> {
    NetworkSession::new(
        negotiated,
        NetworkResources(std::sync::Arc::new(Resources::Direct {
            _dialer: Box::new(dialer),
            connection,
        })),
    )
}

fn box_relay<S, F, D>(dial: F) -> Box<RelayDial>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    F: Fn(Instant) -> D + Send + Sync + 'static,
    D: Future<Output = io::Result<S>> + Send + 'static,
{
    Box::new(move |deadline| {
        let connecting = dial(deadline);
        Box::pin(async move {
            connecting
                .await
                .map(|stream| Box::new(stream) as Box<dyn RelayIo>)
        })
    })
}

/// The bulk connection for `handle` over a stream of one's own.
pub async fn bulk_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
    hello: impl Into<HelloInfo>,
    declaration: ClientDeclaration,
    handle: BulkHandle,
    deadline: Instant,
) -> io::Result<BulkChannel<NetworkReader, NetworkWriter>> {
    let negotiated =
        NegotiatedConnection::connect_bulk(stream, hello, declaration, handle, deadline).await?;
    negotiated_bulk_channel(negotiated)
}

fn negotiated_bulk_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    connection: NegotiatedConnection<S>,
) -> io::Result<BulkChannel<NetworkReader, NetworkWriter>> {
    let (read, write) = connection.into_parts();
    BulkChannel::from_parts(
        read.map_io(|io| Box::new(io) as NetworkReader),
        write.map_io(|io| Box::new(io) as NetworkWriter),
    )
}

/// The tunnel for `ticket` over a stream of one's own.
pub async fn tunnel_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
    hello: impl Into<HelloInfo>,
    declaration: ClientDeclaration,
    ticket: TunnelTicket,
    deadline: Instant,
) -> io::Result<TunnelChannel<NetworkReader, NetworkWriter>> {
    let negotiated =
        NegotiatedConnection::connect_tunnel(stream, hello, declaration, ticket, deadline).await?;
    negotiated_tunnel_channel(negotiated)
}

fn negotiated_tunnel_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    connection: NegotiatedConnection<S>,
) -> io::Result<TunnelChannel<NetworkReader, NetworkWriter>> {
    let (read, write) = connection.into_parts();
    TunnelChannel::from_parts(
        read.map_io(|io| Box::new(io) as NetworkReader),
        write.map_io(|io| Box::new(io) as NetworkWriter),
    )
}

/// One request and its answer on a connection nothing else uses. None when the
/// peer does not know the method.
pub async fn call<M: RpcMethod>(
    read: &mut FrameReader<impl AsyncRead + Unpin>,
    write: &mut FrameWriter<impl AsyncWrite + Unpin>,
    id: u64,
    params: &M::Params,
) -> io::Result<Option<M::Output>> {
    let request = Frame::Control(M::request(id, params).map_err(io::Error::other)?);
    tokio::time::timeout(
        Duration::from_millis(u64::from(M::SPEC.timeout_ms)),
        async {
            write.enqueue(&request)?;
            write.flush().await?;
            let (response, reply) = match read.next_frame().await? {
                Some(Frame::Control(Message::Response { id, reply })) => (id, reply),
                // The workspace was closed for everyone.
                Some(Frame::Control(Message::RuntimeStopped(notice))) => {
                    return Err(io::Error::other(cate_foundation::WorkspaceStopped {
                        epoch: notice.epoch,
                    }));
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "runtime repair reply missing",
                    ));
                }
            };
            if response != id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected runtime repair reply ID",
                ));
            }
            match reply {
                Reply::Ok(value) => M::decode_output(value).map(Some).map_err(io::Error::other),
                Reply::Error(error) if error.code == RpcErrorCode::MethodNotFound => Ok(None),
                Reply::Error(error) => Err(io::Error::other(format!(
                    "runtime repair refused: {:?}",
                    error.code
                ))),
            }
        },
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "runtime repair reply deadline"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::SigningKey;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::{net::UdpSocket, time::timeout};

    fn identity() -> DirectIdentity {
        let (_, secret) = SigningKey::generate().unwrap();
        DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
    }

    #[tokio::test]
    #[ignore = "gap: workspace-dial-reports-only-the-last-path-failure"]
    async fn network_dial_failure_retains_both_direct_timeout_and_relay_offline() {
        let owner = identity();
        let client = identity();
        let bind = "127.0.0.1:0".parse().unwrap();
        let unanswered = UdpSocket::bind(bind).await.unwrap();
        let relay_attempts = Arc::new(AtomicUsize::new(0));
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: client.public_key().to_vec(),
            name: "Private network diagnostics fixture".into(),
            features: vec![],
        };
        let endpoint = NetworkWorkspaceEndpoint::direct_with_relay(
            bind,
            unanswered.local_addr().unwrap(),
            *owner.public_key(),
            client,
            {
                let relay_attempts = Arc::clone(&relay_attempts);
                move |_| {
                    relay_attempts.fetch_add(1, Ordering::Relaxed);
                    async {
                        Err::<tokio::io::DuplexStream, _>(io::Error::new(
                            io::ErrorKind::NotFound,
                            "relay workspace is offline",
                        ))
                    }
                }
            },
        )
        .unwrap();
        let (direct_seen, result) = tokio::join!(
            async {
                let mut datagram = [0; 1500];
                timeout(DIRECT_PROBE, unanswered.recv(&mut datagram))
                    .await
                    .unwrap()
                    .unwrap()
            },
            timeout(HANDSHAKE + DIRECT_PROBE, endpoint.dial(declaration)),
        );
        assert!(direct_seen > 0);
        assert_eq!(relay_attempts.load(Ordering::Relaxed), 1);
        let error = result
            .unwrap()
            .err()
            .expect("silent Direct and offline Relay cannot connect");
        let detail = error.to_string();
        assert!(detail.contains("relay workspace is offline"), "{detail}");
        assert!(
            detail.to_ascii_lowercase().contains("direct"),
            "connection diagnostics should keep the prior Direct timeout and the Relay result: {detail}"
        );
    }
}
