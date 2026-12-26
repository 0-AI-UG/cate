use crate::{
    DocumentTransportError, local_workspace::read_stop,
    machine_workspace::MachineWorkspaceEndpoint, workspace_host,
};
use cate_foundation::paths::WorkspacePaths;
use cate_protocol::{
    BulkHandle, ClientDeclaration, Compatibility, VersionInfo,
    rendezvous::{ConnectService, WorkspaceScope},
    runtime_rpc,
    tunnel_rpc::TunnelTicket,
    workspaces_rpc,
};
#[cfg(target_os = "macos")]
use cate_transport::local_discovery::Bonjour;
use cate_transport::{
    BulkChannel, DirectConnection, DirectDialer, DirectIdentity, FrameReader, FrameWriter,
    LocalAddress, LocalClientStream, NegotiatedConnection, TunnelChannel, connect_relay_mux,
    open_relay_route, relay_mux, rendezvous::Rendezvous,
};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex as CacheMutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Child,
    sync::{Mutex, watch},
    time::{Instant, timeout_at},
};

const HANDSHAKE: Duration = Duration::from_secs(5);
/// How long a machine has to open a workspace that a connection names.
const OPENING: Duration = Duration::from_secs(60);
const TUNNEL_OPEN: Duration = Duration::from_secs(10);
const DIRECT_PROBE: Duration = Duration::from_secs(2);
#[cfg(target_os = "macos")]
mod lan;
type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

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

struct DirectRoute {
    bind: SocketAddr,
    saved: CacheMutex<Option<SocketAddr>>,
    #[cfg(target_os = "macos")]
    bonjour: Option<(Bonjour, u32)>,
    discovery: Option<(Rendezvous, WorkspaceScope)>,
    /// Say in words for people why Cate Connect did not help.
    explain: bool,
}

/// Why no way to a paired workspace was found, in Electron's words.
pub(crate) const MACHINE_OFFLINE: &str =
    "Its machine is asleep or off, or shares on its own network only.";
pub(crate) const SERVICE_UNREACHABLE: &str =
    "Cate Connect is unreachable. Check your internet connection.";
pub(crate) const NO_WAY_THROUGH: &str = "No way through. A firewall may be blocking it.";
pub(crate) const SERVICE_FAILED: &str = "Cate Connect could not open a connection.";

/// The connection card shows such a message as it is.
pub(crate) fn no_way(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NetworkUnreachable, message)
}

/// The words for a request the service did not grant.
pub(crate) fn service_failure(error: &io::Error) -> io::Error {
    no_way(match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => MACHINE_OFFLINE,
        io::ErrorKind::ResourceBusy | io::ErrorKind::InvalidData => SERVICE_FAILED,
        _ => SERVICE_UNREACHABLE,
    })
}

#[cfg(target_os = "macos")]
struct PendingLanAddress {
    route: Arc<NetworkRoute>,
    observed: Option<SocketAddr>,
    address: SocketAddr,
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
    pub(crate) fn from_anywhere(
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

    /// Name the workspace of the machine; without one a connection is for
    /// the runtime behind the pin itself. Call before the endpoint is shared.
    pub fn naming(mut self, workspace: Option<String>) -> Self {
        let route = Arc::get_mut(&mut self.route).expect("an endpoint names before it is shared");
        route.workspace = workspace;
        self
    }

    /// The workspace of the computer that connections name.
    pub(crate) fn named(&self) -> Option<&str> {
        self.route.workspace.as_deref()
    }

    /// A connection to the computer itself, which names no workspace.
    pub(crate) async fn computer(
        &self,
        declaration: ClientDeclaration,
    ) -> io::Result<crate::this_machine::MachineControl> {
        let control = self.dial(declaration).await?;
        Ok((*control).into_machine())
    }

    /// The workspaces of the computer behind the pin; None when the pin is a
    /// folder's own runtime, which has only that folder.
    pub(crate) async fn machine_workspaces(
        &self,
        declaration: ClientDeclaration,
    ) -> io::Result<Option<workspaces_rpc::WorkspaceList>> {
        let mut control = self.dial(declaration).await?;
        if control.compatibility != Compatibility::Compatible {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "that computer runs another version of Cate",
            ));
        }
        let listed = workspace_host::repair_call::<workspaces_rpc::List>(
            &mut control.read,
            &mut control.write,
            1,
            &(),
        )
        .await?;
        if listed.is_some() {
            // Gone on purpose, so it does not count as a device that dropped.
            workspace_host::repair_call::<runtime_rpc::Leave>(
                &mut control.read,
                &mut control.write,
                2,
                &(),
            )
            .await?;
        }
        Ok(listed)
    }

    async fn dial(&self, declaration: ClientDeclaration) -> io::Result<Box<Control>> {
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
        let mut control = Control::new(control, None);
        control.network = Some(ResourceEndpoint::Relay(
            Mutex::new(connection),
            route.workspace.clone(),
        ));
        Ok(control)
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
    ) -> io::Result<Option<Box<Control>>> {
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
        let has_alternative = self.discovery.is_some() || route.relay.is_some();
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
                control.pending_lan_address = Some(PendingLanAddress {
                    route: Arc::clone(route),
                    observed: cached,
                    address,
                });
            }
            return Ok(Some(control));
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

fn direct_control(
    dialer: DirectDialer,
    connection: DirectConnection,
    negotiated: NegotiatedConnection<cate_transport::DirectStream>,
) -> Box<Control> {
    let mut control = Control::new(negotiated, None);
    control.network = Some(ResourceEndpoint::Direct(DirectResources {
        _dialer: dialer,
        connection,
    }));
    control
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

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum WorkspaceEndpoint {
    Local(LocalAddress),
    Machine(MachineWorkspaceEndpoint),
    Network(NetworkWorkspaceEndpoint),
}

impl WorkspaceEndpoint {
    pub(crate) async fn dial(
        &self,
        declaration: ClientDeclaration,
        local_paths: Option<&WorkspacePaths>,
    ) -> Result<Box<Control>, DocumentTransportError> {
        match self {
            Self::Local(endpoint) => match dial_document(
                endpoint,
                declaration,
                local_paths.map(WorkspacePaths::workspace),
            )
            .await
            {
                Ok(connection) => Ok(Control::new(connection, None)),
                Err(DocumentTransportError::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    if endpoint.workspace().is_none()
                        && let Some(paths) = local_paths
                        && let Some(stopped) = read_stop(paths).await?
                    {
                        return Err(DocumentTransportError::WorkspaceStopped(stopped));
                    }
                    Err(error.into())
                }
                Err(error) => Err(error),
            },
            Self::Machine(endpoint) => {
                let (child, connection) = endpoint
                    .dial(declaration, Instant::now() + HANDSHAKE)
                    .await?
                    .into_parts();
                Ok(Control::new(connection, Some(child)))
            }
            Self::Network(endpoint) => Ok(endpoint.dial(declaration).await?),
        }
    }
}

pub(crate) struct DirectResources {
    _dialer: DirectDialer,
    connection: DirectConnection,
}

pub(crate) enum ResourceEndpoint {
    Local(LocalAddress),
    Machine(MachineWorkspaceEndpoint),
    Direct(DirectResources),
    Relay(Mutex<relay_mux::Connection>, Option<String>),
}

impl ResourceEndpoint {
    pub(crate) async fn bulk(
        &self,
        declaration: ClientDeclaration,
        handle: BulkHandle,
    ) -> io::Result<(BulkChannel<Reader, Writer>, Option<Child>)> {
        let deadline = Instant::now() + HANDSHAKE;
        match self {
            Self::Local(address) => {
                let stream = address.connect().await?;
                Ok((
                    bulk_channel(stream, address.hello(), declaration, handle, deadline).await?,
                    None,
                ))
            }
            Self::Machine(endpoint) => {
                let (child, stream) = endpoint.spawn(deadline).await?;
                Ok((
                    bulk_channel(stream, endpoint.hello(), declaration, handle, deadline).await?,
                    Some(child),
                ))
            }
            Self::Direct(connection) => {
                let negotiated = connection.connection.connect_bulk(handle, deadline).await?;
                Ok((negotiated_bulk_channel(negotiated)?, None))
            }
            Self::Relay(connection, workspace) => {
                let stream = timeout_at(deadline, async { connection.lock().await.open().await })
                    .await
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::TimedOut, "workspace relay resource deadline")
                    })??;
                let hello = cate_protocol::HelloInfo::from(VersionInfo::default())
                    .naming(workspace.clone());
                Ok((
                    bulk_channel(stream, hello, declaration, handle, deadline).await?,
                    None,
                ))
            }
        }
    }

    pub(crate) async fn tunnel(
        &self,
        declaration: ClientDeclaration,
        ticket: TunnelTicket,
    ) -> io::Result<(TunnelChannel<Reader, Writer>, Option<Child>)> {
        let deadline = Instant::now() + TUNNEL_OPEN;
        timeout_at(deadline, async {
            let (mut channel, child) = match self {
                Self::Local(address) => {
                    let stream = address.connect().await?;
                    (
                        tunnel_channel(stream, address.hello(), declaration, ticket, deadline)
                            .await?,
                        None,
                    )
                }
                Self::Machine(endpoint) => {
                    let (child, stream) = endpoint.spawn(deadline).await?;
                    (
                        tunnel_channel(stream, endpoint.hello(), declaration, ticket, deadline)
                            .await?,
                        Some(child),
                    )
                }
                Self::Direct(connection) => {
                    let negotiated = connection
                        .connection
                        .connect_tunnel(ticket, deadline)
                        .await?;
                    (negotiated_tunnel_channel(negotiated)?, None)
                }
                Self::Relay(connection, workspace) => {
                    let stream = connection.lock().await.open().await?;
                    let hello = cate_protocol::HelloInfo::from(VersionInfo::default())
                        .naming(workspace.clone());
                    (
                        tunnel_channel(stream, hello, declaration, ticket, deadline).await?,
                        None,
                    )
                }
            };
            channel.expect_ready().await?;
            Ok((channel, child))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "workspace tunnel opening deadline"))?
    }
}

/// A one-use tunnel opening issued by the current workspace control.
pub struct WorkspaceTunnelOpening {
    route: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    ticket: TunnelTicket,
    control_closed: watch::Receiver<()>,
}

impl WorkspaceTunnelOpening {
    pub(crate) fn new(
        route: Arc<ResourceEndpoint>,
        declaration: ClientDeclaration,
        ticket: TunnelTicket,
        control_closed: watch::Receiver<()>,
    ) -> Self {
        Self {
            route,
            declaration,
            ticket,
            control_closed,
        }
    }

    /// Open the dedicated resource independently of the workspace control.
    pub async fn connect(self) -> io::Result<WorkspaceTunnel> {
        let Self {
            route,
            declaration,
            ticket,
            mut control_closed,
        } = self;
        let (channel, child) = tokio::select! {
            biased;
            _ = control_closed.changed() => Err(tunnel_control_closed()),
            result = route.tunnel(declaration, ticket) => result,
        }?;
        Ok(WorkspaceTunnel {
            channel,
            _child: child,
            control_closed,
        })
    }
}

fn tunnel_control_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "workspace tunnel control closed",
    )
}

/// An admitted stream to a loopback port on the workspace runtime's machine.
pub struct WorkspaceTunnel {
    channel: TunnelChannel<Reader, Writer>,
    _child: Option<Child>,
    control_closed: watch::Receiver<()>,
}

impl WorkspaceTunnel {
    /// Forward until both sides finish or the issuing control closes.
    pub async fn forward(self, target: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        let Self {
            channel,
            _child,
            mut control_closed,
        } = self;
        tokio::select! {
            biased;
            _ = control_closed.changed() => Err(tunnel_control_closed()),
            result = channel.forward(target) => result,
        }
    }
}

pub(crate) struct Control {
    pub(crate) version: VersionInfo,
    pub(crate) compatibility: Compatibility,
    pub(crate) read: FrameReader<Reader>,
    pub(crate) write: FrameWriter<Writer>,
    _child: Option<Child>,
    network: Option<ResourceEndpoint>,
    #[cfg(target_os = "macos")]
    pending_lan_address: Option<PendingLanAddress>,
    tunnel_lifetime: watch::Sender<()>,
}

impl Control {
    fn into_machine(self) -> crate::this_machine::MachineControl {
        crate::this_machine::MachineControl::from_parts(
            self.compatibility,
            self.version,
            self.read,
            self.write,
            Some(Box::new((self._child, self.network, self.tunnel_lifetime))),
        )
    }

    pub(crate) fn new<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
        connection: NegotiatedConnection<S>,
        child: Option<Child>,
    ) -> Box<Self> {
        let version = connection.peer_version().clone();
        let compatibility = connection.compatibility();
        let (read, write) = connection.into_parts();
        Box::new(Self {
            version,
            compatibility,
            read: read.map_io(|io| Box::new(io) as Reader),
            write: write.map_io(|io| Box::new(io) as Writer),
            _child: child,
            network: None,
            #[cfg(target_os = "macos")]
            pending_lan_address: None,
            tunnel_lifetime: watch::channel(()).0,
        })
    }

    /// Commit the candidate only after the normal workspace document flow
    /// has confirmed admission on this control connection.
    #[cfg(target_os = "macos")]
    pub(crate) fn confirm_workspace_admission(&mut self) -> io::Result<()> {
        if let Some(candidate) = self.pending_lan_address.take() {
            let direct = candidate
                .route
                .direct
                .as_ref()
                .expect("LAN discovery route owns its Direct cache");
            let mut saved = direct
                .saved
                .lock()
                .map_err(|_| io::Error::other("workspace address cache unavailable"))?;
            if *saved == candidate.observed {
                *saved = Some(candidate.address);
            }
        }
        Ok(())
    }

    pub(crate) fn tunnel_lifetime(&self) -> watch::Receiver<()> {
        self.tunnel_lifetime.subscribe()
    }

    pub(crate) fn take_resource_route(&mut self, endpoint: &WorkspaceEndpoint) -> ResourceEndpoint {
        match endpoint {
            WorkspaceEndpoint::Local(address) => ResourceEndpoint::Local(address.clone()),
            WorkspaceEndpoint::Machine(endpoint) => ResourceEndpoint::Machine(endpoint.clone()),
            WorkspaceEndpoint::Network(_) => self
                .network
                .take()
                .expect("network control owns its resource route"),
        }
    }
}

/// What a runtime that will not serve the workspace says, in the words the
/// connection states already have.
fn refused(error: io::Error, folder: Option<&Path>) -> DocumentTransportError {
    use cate_protocol::workspaces_rpc::WorkspaceRefusal;
    match error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<WorkspaceRefusal>())
    {
        Some(refusal) => refused_workspace(refusal.clone(), folder),
        None => error.into(),
    }
}

/// A refusal of the machine for `folder`, as the connection states know it.
pub(crate) fn refused_workspace(
    refusal: cate_protocol::workspaces_rpc::WorkspaceRefusal,
    folder: Option<&Path>,
) -> DocumentTransportError {
    use cate_protocol::workspaces_rpc::WorkspaceRefusal;
    match (&refusal, folder) {
        (WorkspaceRefusal::Nested { root, .. }, Some(folder)) => {
            DocumentTransportError::WorkspaceOverlap(cate_foundation::WorkspaceOverlap {
                requested: folder.to_owned(),
                active: root.into(),
            })
        }
        (WorkspaceRefusal::MissingFolder { .. }, _) => {
            io::Error::new(io::ErrorKind::NotFound, refusal.to_string()).into()
        }
        _ => io::Error::other(refusal).into(),
    }
}

pub(crate) async fn dial_document(
    address: &LocalAddress,
    declaration: ClientDeclaration,
    folder: Option<&Path>,
) -> Result<NegotiatedConnection<LocalClientStream>, DocumentTransportError> {
    // The machine answers once the workspace is open, which takes long in a
    // large folder.
    let wait = if address.workspace().is_some() {
        OPENING
    } else {
        HANDSHAKE
    };
    let deadline = Instant::now() + wait;
    let connected = timeout_at(deadline, async {
        let stream = address.connect().await?;
        let version = VersionInfo::default();
        match address.workspace() {
            Some(workspace) => {
                NegotiatedConnection::connect_workspace(
                    stream,
                    version,
                    declaration,
                    workspace.to_owned(),
                    deadline,
                )
                .await
            }
            None => {
                NegotiatedConnection::connect_client(stream, version, declaration, deadline).await
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "document connection deadline"))?;
    connected.map_err(|error| refused(error, folder))
}

async fn bulk_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
    hello: impl Into<cate_protocol::HelloInfo>,
    declaration: ClientDeclaration,
    handle: BulkHandle,
    deadline: Instant,
) -> io::Result<BulkChannel<Reader, Writer>> {
    let negotiated =
        NegotiatedConnection::connect_bulk(stream, hello, declaration, handle, deadline).await?;
    negotiated_bulk_channel(negotiated)
}

fn negotiated_bulk_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    connection: NegotiatedConnection<S>,
) -> io::Result<BulkChannel<Reader, Writer>> {
    let (read, write) = connection.into_parts();
    BulkChannel::from_parts(
        read.map_io(|io| Box::new(io) as Reader),
        write.map_io(|io| Box::new(io) as Writer),
    )
}

async fn tunnel_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    stream: S,
    hello: impl Into<cate_protocol::HelloInfo>,
    declaration: ClientDeclaration,
    ticket: TunnelTicket,
    deadline: Instant,
) -> io::Result<TunnelChannel<Reader, Writer>> {
    let negotiated =
        NegotiatedConnection::connect_tunnel(stream, hello, declaration, ticket, deadline).await?;
    negotiated_tunnel_channel(negotiated)
}

fn negotiated_tunnel_channel<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    connection: NegotiatedConnection<S>,
) -> io::Result<TunnelChannel<Reader, Writer>> {
    let (read, write) = connection.into_parts();
    TunnelChannel::from_parts(
        read.map_io(|io| Box::new(io) as Reader),
        write.map_io(|io| Box::new(io) as Writer),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::SigningKey;
    use cate_transport::Frame;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex, split},
        net::UdpSocket,
        time::timeout,
    };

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

    #[tokio::test]
    async fn active_tunnel_stops_when_the_desktop_control_is_retired() {
        let (wire, runtime) = duplex(256);
        let (target, mut browser) = duplex(256);
        let (control, control_closed) = watch::channel(());
        let (reader, writer) = split(wire);
        let tunnel = WorkspaceTunnel {
            channel: TunnelChannel::from_parts(
                FrameReader::new(Box::new(reader) as Reader),
                FrameWriter::new(Box::new(writer) as Writer),
            )
            .unwrap(),
            _child: None,
            control_closed,
        };
        let hold_runtime_open = async {
            let mut runtime = FrameReader::new(runtime);
            browser.write_all(b"request").await.unwrap();
            assert!(matches!(
                runtime.next_frame().await.unwrap(),
                Some(Frame::Binary(bytes)) if bytes.as_ref() == b"request"
            ));

            browser
                .write_all(b"queued before retirement")
                .await
                .unwrap();
            drop(control);
            assert!(runtime.next_frame().await.unwrap().is_none());
            assert_eq!(browser.read(&mut [0]).await.unwrap(), 0);
        };
        let (result, ()) = timeout(Duration::from_secs(1), async {
            tokio::join!(tunnel.forward(target), hold_runtime_open)
        })
        .await
        .expect("tunnel retirement without a runtime-side close");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotConnected);
    }
}
