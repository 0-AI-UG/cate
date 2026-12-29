use crate::{
    BulkResourceError, BulkResources, BulkSession, LocalClient, LocalDeviceRegistry,
    RuntimeEndpoint, direct_network::DirectNetworkOwner,
};
use cate_protocol::{
    Compatibility, MethodSpec, Reply, VersionInfo, runtime_rpc::RuntimeStopped,
    workspaces_rpc::WorkspaceRefusal,
};
use cate_transport::{
    Admission, BulkChannel, BulkTransferLimits, NegotiatedConnection, RpcRequest, RpcResponse,
    RpcService, RpcSession,
};
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

mod direct;
mod tunnel;
pub(crate) use direct::{
    Arrival, DirectEndpoint, NetworkPeer, revoke_stored_grant, same_network_problem,
    supports_managed_direct_bind,
};
pub use direct::{DirectPairingInvitation, DirectRuntimeAccess};
pub(crate) use tunnel::open_tunnel;

const MAX_CONNECTIONS: usize = 64;

/// Where the connections into a workspace come from.
pub(crate) enum Arrivals {
    /// Accepted on the workspace's own socket.
    Socket,
    /// Handed over by the machine, which answered their hello to route them.
    Machine(mpsc::Receiver<Handover>),
}

/// A connection the machine routed into this workspace, with what keeps the
/// workspace from stopping on its own until it took the connection.
pub(crate) type Handover = (Handed, crate::bulk_resources::Arrival);

/// A connection the machine routed into this workspace.
pub(crate) enum Handed {
    Local(Box<Answered>),
    /// A paired device whose hello named it.
    Network(Box<NetworkPeer>),
}

/// A connection the machine accepted and answered.
pub(crate) struct Answered {
    pub(crate) connection: NegotiatedConnection<UnixStream>,
    pub(crate) peer: Option<crate::workspace::HookPeer>,
}

enum Arrived {
    Stream(UnixStream),
    Answered(Box<Answered>),
    Network(Box<NetworkPeer>),
}

impl Arrivals {
    async fn next(&mut self, endpoint: &RuntimeEndpoint) -> io::Result<Arrived> {
        match self {
            Self::Socket => endpoint.accept().await.map(Arrived::Stream),
            Self::Machine(handed) => match handed.recv().await {
                Some((Handed::Local(answered), _)) => Ok(Arrived::Answered(answered)),
                Some((Handed::Network(peer), _)) => Ok(Arrived::Network(peer)),
                // The machine closes a workspace through its shutdown.
                None => std::future::pending().await,
            },
        }
    }
}

/// What the machine observes of a local peer before its hello is read.
pub(crate) fn hook_peer(stream: &UnixStream) -> Option<crate::workspace::HookPeer> {
    stream
        .peer_cred()
        .ok()
        .and_then(|credentials| credentials.pid())
        .and_then(|pid| u32::try_from(pid).ok())
        .map(|pid| crate::workspace::HookPeer::observe(pid, stream))
}

/// Bounded aggregate diagnostics, without peer input or private content.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LocalServeReport {
    /// Connections closed normally or by cooperative server shutdown.
    pub closed: u64,
    pub failed: u64,
    pub rejected_at_capacity: u64,
}

impl LocalServeReport {
    fn record_peer(&mut self, result: Result<io::Result<()>, tokio::task::JoinError>) {
        if matches!(result, Ok(Ok(()))) {
            self.closed = self.closed.saturating_add(1);
        } else {
            self.failed = self.failed.saturating_add(1);
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.closed = self.closed.saturating_add(other.closed);
        self.failed = self.failed.saturating_add(other.failed);
        self.rejected_at_capacity = self
            .rejected_at_capacity
            .saturating_add(other.rejected_at_capacity);
    }
}

// Handler and writer tasks retain this wrapper even if their supervisor is
// cancelled. Do not release the workspace endpoint before those tasks drop.
struct LeasedService<H, L = RuntimeEndpoint> {
    _endpoint: Arc<L>,
    service: Arc<H>,
}
impl<H: RpcService, L: Send + Sync + 'static> RpcService for LeasedService<H, L> {
    fn methods(&self) -> &'static [MethodSpec] {
        self.service.methods()
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        self.service.call(request).await
    }
    async fn respond(&self, request: RpcRequest) -> RpcResponse {
        self.service.respond(request).await
    }
}
enum PeerService<H> {
    Workspace(Arc<H>),
    Caller(Arc<crate::caller_rpc::CallerService>),
}
impl<H: RpcService> RpcService for PeerService<H> {
    fn methods(&self) -> &'static [MethodSpec] {
        match self {
            Self::Workspace(service) => service.methods(),
            Self::Caller(service) => service.methods(),
        }
    }
    async fn call(&self, request: RpcRequest) -> Reply {
        match self {
            Self::Workspace(service) => service.call(request).await,
            Self::Caller(service) => service.call(request).await,
        }
    }
    async fn respond(&self, request: RpcRequest) -> RpcResponse {
        match self {
            Self::Workspace(service) => service.respond(request).await,
            Self::Caller(service) => service.respond(request).await,
        }
    }
}

impl RuntimeEndpoint {
    /// Supervise pending local peers; only declared recovery methods are allowed.
    /// Composition supplies the sole acceptor and orders domain flush/shutdown
    /// separately. This does not admit devices or publish a running workspace.
    pub async fn serve_local_recovery<H: RpcService>(
        self: Arc<Self>,
        service: Arc<H>,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<LocalServeReport> {
        self.serve_local_inner(
            Arrivals::Socket,
            None,
            None,
            None,
            None,
            move |_, _| service.clone(),
            async {
                shutdown.await;
                None
            },
        )
        .await
    }

    /// Admit declared local clients only after their device record is durable.
    /// The factory receives connection-local identity/features for admitted
    /// peers, and None for public recovery peers. It never selects admission.
    pub async fn serve_local_devices<H, F>(
        self: Arc<Self>,
        registry: LocalDeviceRegistry,
        factory: F,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<LocalServeReport>
    where
        H: RpcService,
        F: Fn(Option<LocalClient>) -> Arc<H> + Send + Sync + 'static,
    {
        if !registry.belongs_to(&self) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "device registry belongs to another endpoint",
            ));
        }
        let result = self
            .serve_local_inner(
                Arrivals::Socket,
                Some(registry.clone()),
                None,
                None,
                None,
                move |client, _| factory(client),
                async {
                    shutdown.await;
                    None
                },
            )
            .await;
        let drained = registry.shutdown().await.map_err(io::Error::other);
        match result {
            Ok(report) => drained.map(|()| report),
            Err(error) => Err(error),
        }
    }

    /// Serve RPC control connections and ticketed downloads on the same local
    /// endpoint. The factory must retain its session owner for control lifetime;
    /// resource connections never enter that factory or RPC dispatch.
    pub async fn serve_local_resources<H, F>(
        self: Arc<Self>,
        registry: LocalDeviceRegistry,
        resources: BulkResources,
        factory: F,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<LocalServeReport>
    where
        H: RpcService,
        F: Fn(Option<LocalClient>, Option<BulkSession>) -> Arc<H> + Send + Sync + 'static,
    {
        self.serve_resources(
            Arrivals::Socket,
            registry,
            resources,
            None,
            None,
            factory,
            async {
                shutdown.await;
                None
            },
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn serve_resources<H, F>(
        self: Arc<Self>,
        arrivals: Arrivals,
        registry: LocalDeviceRegistry,
        resources: BulkResources,
        callers: Option<crate::caller_rpc::CallerAdmission>,
        direct: Option<DirectNetworkOwner>,
        factory: F,
        shutdown: impl Future<Output = Option<RuntimeStopped>>,
    ) -> io::Result<LocalServeReport>
    where
        H: RpcService,
        F: Fn(Option<LocalClient>, Option<BulkSession>) -> Arc<H> + Send + Sync + 'static,
    {
        if !registry.belongs_to(&self) || !resources.belongs_to(&self) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "resource/device owner belongs to another endpoint",
            ));
        }
        let result = self
            .serve_local_inner(
                arrivals,
                Some(registry.clone()),
                Some(resources),
                callers,
                direct,
                factory,
                shutdown,
            )
            .await;
        let drained = registry.shutdown().await.map_err(io::Error::other);
        match result {
            Ok(report) => drained.map(|()| report),
            Err(error) => Err(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_local_inner<H, F>(
        self: Arc<Self>,
        mut arrivals: Arrivals,
        registry: Option<LocalDeviceRegistry>,
        resources: Option<BulkResources>,
        callers: Option<crate::caller_rpc::CallerAdmission>,
        direct: Option<DirectNetworkOwner>,
        factory: F,
        shutdown: impl Future<Output = Option<RuntimeStopped>>,
    ) -> io::Result<LocalServeReport>
    where
        H: RpcService,
        F: Fn(Option<LocalClient>, Option<BulkSession>) -> Arc<H> + Send + Sync + 'static,
    {
        let factory = Arc::new(factory);
        let mut peers = JoinSet::new();
        let (stopping, stopped) = watch::channel(None);
        let mut direct = direct.map(|direct| {
            let endpoint = self.clone();
            let resources = resources
                .as_ref()
                .expect("direct workspace resources")
                .clone();
            let factory = factory.clone();
            tokio::spawn(direct.serve(
                move |listener, stop| {
                    let (endpoint, resources, factory) =
                        (endpoint.clone(), resources.clone(), factory.clone());
                    let host = move |arrival: Arrival, stopped| {
                        let (endpoint, resources, factory) =
                            (endpoint.clone(), resources.clone(), factory.clone());
                        async move {
                            // Its listener is this workspace's alone.
                            if arrival
                                .workspace()
                                .is_some_and(|named| named != endpoint.paths().runtime_id())
                            {
                                return arrival.refuse(WorkspaceRefusal::NotListed).await;
                            }
                            let peer = arrival.admit().await?;
                            peer.serve(endpoint, resources, factory, stopped).await
                        }
                    };
                    tokio::spawn(listener.serve(host, stop))
                },
                stopped.clone(),
            ))
        });
        let mut report = LocalServeReport::default();
        tokio::pin!(shutdown);
        let maximum = if resources.is_some() {
            MAX_CONNECTIONS * 2
        } else {
            MAX_CONNECTIONS
        };
        let mut expiry = tokio::time::interval(Duration::from_secs(1));
        expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let result = loop {
            tokio::select! {
                biased;
                notice = &mut shutdown => {
                    if notice.is_some() {
                        stopping.send_replace(notice);
                    }
                    break Ok(());
                }
                outcome = peers.join_next(), if !peers.is_empty() => {
                    report.record_peer(outcome.expect("nonempty peer set"));
                }
                outcome = async { direct.as_mut().expect("direct supervisor").await }, if direct.is_some() => {
                    direct = None;
                    break Err(outcome.err().map_or_else(
                        || io::Error::other("direct workspace supervisor stopped unexpectedly"),
                        io::Error::other,
                    ));
                }
                _=expiry.tick(),if resources.is_some()=> {
                    if let Err(error)=resources.as_ref().expect("resource mode").expire(tokio::time::Instant::now()) {break Err(io::Error::other(error));}
                }
                accepted = arrivals.next(&self) => {
                    let arrived = match accepted {
                        Ok(arrived) => arrived,
                        Err(error) if matches!(error.kind(),
                            io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted |
                            io::ErrorKind::ConnectionReset | io::ErrorKind::NotConnected |
                            io::ErrorKind::PermissionDenied
                        ) => {
                            report.failed = report.failed.saturating_add(1);
                            continue;
                        }
                        Err(error) => break Err(error),
                    };
                    if peers.len() >= maximum {
                        report.rejected_at_capacity = report.rejected_at_capacity.saturating_add(1);
                        drop(arrived);
                        continue;
                    }
                    let arrived = match arrived {
                        Arrived::Network(peer) => {
                            let resources = resources.clone().expect("workspace resources");
                            let (endpoint, factory) = (self.clone(), factory.clone());
                            peers.spawn(peer.serve(endpoint, resources, factory, stopped.clone()));
                            continue;
                        }
                        arrived => arrived,
                    };
                    let arrival = match &resources {
                        Some(resources) => match resources.arrival() {
                            Some(arrival) => Some(arrival),
                            None => continue,
                        },
                        None => None,
                    };
                    let factory = factory.clone();
                    let registry = registry.clone();
                    let resources=resources.clone();
                    let callers=callers.clone();
                    let endpoint = self.clone();
                    let mut stopped = stopped.clone();
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                    peers.spawn(async move {
                        let handshake = async {
                            let (connection, peer) = match arrived {
                                Arrived::Stream(stream) => {
                                    let peer = hook_peer(&stream);
                                    let connection = NegotiatedConnection::accept(
                                        stream, VersionInfo::default(), deadline,
                                    ).await?;
                                    (connection, peer)
                                }
                                Arrived::Answered(answered) => (answered.connection, answered.peer),
                                Arrived::Network(_) => unreachable!("served above"),
                            };
                            if (connection.peer_bulk().is_some() || connection.peer_tunnel().is_some()) && (resources.is_none() || connection.compatibility()!=Compatibility::Compatible) {
                                return Err(io::Error::new(io::ErrorKind::Unsupported,"resource channel unavailable for this mode/version"));
                            }
                            let client = if connection.compatibility() == Compatibility::Compatible {
                                match (&registry, connection.peer_client().cloned()) {
                                    (Some(registry), Some(declaration)) => Some(registry.admit(declaration).await.map_err(io::Error::other)?),
                                    _ => None,
                                }
                            } else { None };
                            let caller = if connection.compatibility() == Compatibility::Compatible {
                                match connection.peer_caller().cloned() {
                                    Some(token) => Some(callers.ok_or_else(||io::Error::new(io::ErrorKind::PermissionDenied,"caller API unavailable"))?.admit(token, peer).await?),
                                    None => None,
                                }
                            } else { None };
                            Ok::<_, io::Error>((connection, client, caller))
                        };
                        let (connection, client, caller) = tokio::select! {
                            biased;
                            _ = stopped.changed() => return Ok(()),
                            result = tokio::time::timeout_at(deadline, handshake) => result
                                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "local admission deadline"))??,
                        };
                        let admitted = registry.zip(client.clone());
                        let removed = async move {
                            match admitted {
                                Some((registry, client)) => registry.removed(&client).await,
                                None => std::future::pending().await,
                            }
                        };
                        // Ends the connection at a stop, with its notice, or when the device is removed.
                        let ended = async move {
                            tokio::select! {
                                biased;
                                _ = stopped.changed() => stopped.borrow_and_update().clone(),
                                () = removed => None,
                            }
                        };
                        if let Some(ticket) = connection.peer_tunnel() {
                            let client = client.ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "tunnel requires workspace admission"))?;
                            let resources = resources.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "tunnels are disabled"))?;
                            let grant = resources.claim_local_tunnel(&client, ticket).map_err(io::Error::other)?;
                            return tunnel::serve(connection, grant, async move { ended.await; }).await;
                        }
                        if let Some(handle)=connection.peer_bulk().cloned() {
                            let client=client.ok_or_else(||io::Error::new(io::ErrorKind::PermissionDenied,"resource channel requires compatible device admission"))?;
                            let resources=resources.ok_or_else(||io::Error::new(io::ErrorKind::Unsupported,"resource channels are disabled"))?;
                            let limits=BulkTransferLimits {max_bytes:handle.descriptor.length,idle_timeout:Duration::from_secs(5)};
                            let (reader,writer)=connection.into_parts();
                            let channel=BulkChannel::from_parts(reader,writer)?;
                            match resources.claim(&client,&handle) {
                                Ok(read)=>{read.send(channel,limits,async move {ended.await;}).await?;}
                                Err(BulkResourceError::Unavailable)=>{
                                    let upload=resources.claim_upload(&client,&handle).map_err(io::Error::other)?;
                                    upload.receive(channel,limits,async move {ended.await;}).await?;
                                }
                                Err(error)=>return Err(io::Error::other(error)),
                            }
                            return Ok(());
                        }
                        let scope=match(resources.as_ref(),client.as_ref()) {
                            (Some(resources),Some(client))=>Some(resources.session(client).map_err(io::Error::other)?),
                            _=>None,
                        };
                        drop(arrival);
                        let local_repair = resources.is_some()
                            && connection.compatibility() == Compatibility::RecoveryOnly
                            && connection.peer_client().is_some()
                            && connection.peer_version().compatibility > cate_protocol::COMPATIBILITY_VERSION;
                        let (admission, service) = match caller {
                            Some(caller) => (Admission::ApiCaller, PeerService::Caller(caller)),
                            None => {
                                let admission = if client.is_some() {
                                    Admission::HostWorkspaceClient
                                } else if local_repair {
                                    Admission::LocalRepair
                                } else {
                                    Admission::Pending
                                };
                                (admission, PeerService::Workspace(factory(client,scope)))
                            }
                        };
                        let service = Arc::new(LeasedService { _endpoint: endpoint, service: Arc::new(service) });
                        RpcSession::new(connection, admission, service)?
                            .serve_until_runtime_stop(ended).await
                    });
                }
            }
        };
        drop(stopping);
        while let Some(outcome) = peers.join_next().await {
            report.record_peer(outcome);
        }
        if let Some(direct) = direct {
            report.merge(direct.await.map_err(io::Error::other)??);
        }
        result.map(|()| report)
    }
}
