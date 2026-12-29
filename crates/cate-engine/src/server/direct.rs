use super::{LeasedService, LocalServeReport, MAX_CONNECTIONS};
use crate::{
    BulkResources, BulkSession, LocalClient, RuntimeEndpoint, bulk_resources::BulkTransfer,
    network_home::NetworkHome,
};
use cate_protocol::{
    ClientDeclaration, Compatibility, MethodSpec, Reply, RpcError, RpcErrorCode, VersionInfo,
    rendezvous::{ConnectService, WorkspaceScope},
    runtime_rpc::{ConnectState, RuntimeStopped},
    workspaces_rpc::WorkspaceRefusal,
};
use cate_transport::{
    Admission, BulkChannel, BulkTransferLimits, DirectConnection, DirectIdentity, DirectListener,
    DirectStream, Greeting, NegotiatedConnection, RpcRequest, RpcResponse, RpcService, RpcSession,
    greet_relay, greet_relay_mux, relay_mux,
};
use std::{
    collections::BTreeMap,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, OnceLock, Weak, atomic::AtomicU64},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Semaphore, mpsc, watch},
    task::JoinSet,
    time::Instant,
};

mod advertisement;
mod approvals;
mod link;
mod pairing;
mod same_network;
use advertisement::{PendingPairing, Published};
use approvals::ApprovalRegistry;
use link::LinkScope;
pub(crate) use link::supports_bind as supports_managed_direct_bind;
pub use pairing::DirectPairingInvitation;
use pairing::InvitationSlot;
pub(crate) use same_network::same_network_problem;

type DeviceKey = [u8; 44];
type ApprovedDevices = BTreeMap<DeviceKey, Arc<()>>;
const STREAM_TIMEOUT: Duration = Duration::from_secs(5);
const RELAY_QUEUE: usize = 16;

trait RelayIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> RelayIo for T {}
type RelayStream = Box<dyn RelayIo>;

enum RelayAttachment {
    Control(RelayStream),
    Multiplexed {
        stream: RelayStream,
        offer: Option<NetworkAdmission>,
    },
}

/// Host-side administration of this running direct endpoint. Only successful
/// durable changes alter the registry. A storage failure suspends network access.
#[derive(Clone)]
pub struct DirectRuntimeAccess {
    address: SocketAddr,
    policy: Weak<DirectPolicy>,
}

impl DirectRuntimeAccess {
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub(crate) fn active_addr(&self) -> Option<SocketAddr> {
        let policy = self.policy.upgrade()?;
        (*policy.accepting.borrow()).then_some(self.address)
    }

    pub(crate) fn snapshot(
        &self,
        epoch: cate_model::EpochId,
        host_local: bool,
    ) -> io::Result<cate_protocol::runtime_rpc::DirectAccessSnapshot> {
        use cate_protocol::pairing::format_direct_device_key;
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        let bound = (*policy.accepting.borrow()).then_some(self.address);
        let pending_invitation_id = if bound.is_some() {
            policy.pending_invitation()?
        } else {
            None
        };
        let devices = policy.devices.list().to_vec();
        let approved_devices = policy
            .approved
            .borrow()
            .keys()
            .filter_map(format_direct_device_key)
            .collect();
        Ok(cate_protocol::runtime_rpc::DirectAccessSnapshot {
            epoch,
            bound,
            can_manage: host_local,
            approved_devices,
            devices,
            pending_invitation_id,
        })
    }

    /// Opt this endpoint into rendezvous. Publication runs while the runtime
    /// serves. An explicit reachable IP can replace the local bind IP, but
    /// the advertised port always comes from the bound listener.
    pub fn advertise_with_rendezvous(
        &self,
        service_address: SocketAddr,
        service_pin: [u8; 44],
        scope: WorkspaceScope,
        advertised_ip: Option<IpAddr>,
    ) -> io::Result<()> {
        self.configure_advertisement(service_address, service_pin, scope, advertised_ip, None)
    }

    /// Also accept device relay offers for this workspace. Relay coordinates
    /// are pinned independently from the rendezvous service and its responses.
    pub fn advertise_with_rendezvous_and_relay(
        &self,
        service_address: SocketAddr,
        service_pin: [u8; 44],
        scope: WorkspaceScope,
        advertised_ip: Option<IpAddr>,
        relay_address: SocketAddr,
        relay_pin: [u8; 44],
    ) -> io::Result<()> {
        let relay = advertisement::RelayConfig::new(relay_address, relay_pin)?;
        self.configure_advertisement(
            service_address,
            service_pin,
            scope,
            advertised_ip,
            Some(relay),
        )
    }

    /// Let devices join from anywhere through `service`. `advertised` names one
    /// address instead of the machine's own. Blocking.
    pub(crate) fn advertise_connect(
        &self,
        service: &ConnectService,
        advertised: Option<IpAddr>,
    ) -> io::Result<()> {
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        let scope = policy.portable_scope()?;
        self.publish(
            &policy,
            advertisement::Config::connect(service, scope, self.address.port(), advertised),
        )
    }

    /// What pushes go out through; none unless access is by Cate Connect.
    pub(crate) fn push_sender(&self) -> Option<crate::push::ConnectSender> {
        let policy = self.policy.upgrade()?;
        let published = policy.published.borrow();
        let service = published.service.clone()?;
        Some(crate::push::ConnectSender::new(service, published.push))
    }

    /// How this listener stands with the service it is advertised at.
    pub(crate) fn connect_state(&self) -> ConnectState {
        self.policy
            .upgrade()
            .map(|policy| policy.published.borrow().state)
            .unwrap_or_default()
    }

    fn configure_advertisement(
        &self,
        service_address: SocketAddr,
        service_pin: [u8; 44],
        scope: WorkspaceScope,
        advertised_ip: Option<IpAddr>,
        relay: Option<advertisement::RelayConfig>,
    ) -> io::Result<()> {
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        if !*policy.accepting.borrow() {
            return Err(stopped_approval());
        }
        let endpoint = advertised_ip
            .map(|ip| SocketAddr::new(ip, self.address.port()))
            .unwrap_or(self.address);
        let config =
            advertisement::Config::new(service_address, service_pin, scope, endpoint, relay)?;
        self.publish(&policy, config)
    }

    fn publish(&self, policy: &DirectPolicy, config: advertisement::Config) -> io::Result<()> {
        if policy.link.is_some() {
            return Err(managed_relay());
        }
        if !*policy.accepting.borrow() {
            return Err(stopped_approval());
        }
        if !policy.advertisement.send_if_modified(|current| {
            if current.is_some() {
                return false;
            }
            *current = Some(config);
            true
        }) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "rendezvous advertisement is already configured",
            ));
        }
        Ok(())
    }

    /// Submit an owned stream from the relay's admission layer for workspace
    /// TLS and RPC. This queues a connection attempt under the current runtime.
    pub fn attach_relay<S>(&self, stream: S) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        self.submit_relay(RelayAttachment::Control(Box::new(stream)))
    }

    /// Submit an owned stream for multiplexed workspace TLS, control and
    /// dedicated resources, using the multiplexed relay application protocol.
    pub fn attach_relay_mux<S>(&self, stream: S) -> io::Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        self.submit_relay(RelayAttachment::Multiplexed {
            stream: Box::new(stream),
            offer: None,
        })
    }

    fn submit_relay(&self, attachment: RelayAttachment) -> io::Result<()> {
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        if policy.link.is_some() {
            return Err(managed_relay());
        }
        if !*policy.accepting.borrow() {
            return Err(stopped_approval());
        }
        policy
            .relay
            .try_send(attachment)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    io::Error::new(io::ErrorKind::WouldBlock, "relay admission queue full")
                }
                mpsc::error::TrySendError::Closed(_) => stopped_approval(),
            })
    }

    /// Record an explicit host approval and allow subsequent handshakes.
    pub async fn approve(&self, key: &DeviceKey) -> io::Result<bool> {
        self.change(*key, true).await
    }

    /// Retire a grant durably and close its connections.
    pub async fn revoke(&self, key: &DeviceKey) -> io::Result<bool> {
        self.change(*key, false).await
    }

    async fn change(&self, key: DeviceKey, approve: bool) -> io::Result<bool> {
        if !DirectIdentity::valid_public_key(&key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid direct device key",
            ));
        }
        let policy = self.policy.upgrade().ok_or_else(stopped_approval)?;
        let permit = policy.begin_edit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            policy.change(&key, approve)
        })
        .await
        .map_err(io::Error::other)?
    }
}

/// Removes a saved grant while no listener runs. Blocking.
pub(crate) fn revoke_stored_grant(home: &NetworkHome, key: &DeviceKey) -> io::Result<bool> {
    if !approvals::saved(&home.directory)? {
        return Ok(false);
    }
    let runtime_key = crate::read_direct_host_key(&home.directory)?;
    ApprovalRegistry::open(&home.directory, &home.id, runtime_key)?.change(key, false)
}

fn stopped_approval() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "direct device approval owner stopped",
    )
}

fn managed_relay() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Same-network Direct cannot use a relay or rendezvous",
    )
}

struct DirectPolicy {
    identity: DirectIdentity,
    listener: DirectListener,
    link: Option<LinkScope>,
    relay: mpsc::Sender<RelayAttachment>,
    advertisement: watch::Sender<Option<advertisement::Config>>,
    pairing: watch::Sender<Option<PendingPairing>>,
    published: watch::Sender<Published>,
    approved: watch::Sender<ApprovedDevices>,
    registry: Mutex<ApprovalRegistry>,
    edits: Arc<Semaphore>,
    accepting: watch::Sender<bool>,
    invitation: Mutex<InvitationSlot>,
    invitation_ids: Arc<AtomicU64>,
    pairing_scope: OnceLock<WorkspaceScope>,
    // A revoked device's push registration goes with its grant.
    push: Option<crate::PushService>,
    devices: crate::LocalDeviceRegistry,
    /// Where invitations are answered, whoever asks for one.
    executor: tokio::runtime::Handle,
    // A cancelled host waiter can drop its future while the save still owns
    // the lease. The next runtime may start only after it finishes.
    home: Arc<NetworkHome>,
}

impl DirectPolicy {
    fn begin_edit(&self) -> io::Result<tokio::sync::OwnedSemaphorePermit> {
        if !*self.accepting.borrow() {
            return Err(stopped_approval());
        }
        let permit = self.edits.clone().try_acquire_owned().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "direct device approval update in progress",
            )
        })?;
        if !*self.accepting.borrow() {
            return Err(stopped_approval());
        }
        Ok(permit)
    }

    fn change(&self, key: &DeviceKey, approve: bool) -> io::Result<bool> {
        let mut registry = self
            .registry
            .lock()
            .map_err(|_| io::Error::other("direct device registry lock poisoned"))?;
        let result = registry.change(key, approve).and_then(|changed| {
            if changed {
                self.listener.set_approved_clients(&registry.keys())?;
                self.approved.send_modify(|approved| {
                    if approve {
                        approved.insert(*key, Arc::new(()));
                    } else {
                        approved.remove(key);
                    }
                });
            }
            Ok(changed)
        });
        if result
            .as_ref()
            .is_err_and(|error| error.kind() != io::ErrorKind::InvalidInput)
        {
            self.accepting.send_replace(false);
            self.approved.send_replace(BTreeMap::new());
            let _ = self.listener.set_approved_clients(&[]);
        }
        // Also on a repeated revoke, so a failed cleanup can be retried.
        if !approve
            && result.is_ok()
            && let Some(push) = &self.push
        {
            push.forget_device(&cate_foundation::device_id(key))
                .map_err(io::Error::other)?;
        }
        let changed = result?;
        if approve {
            // The grant stands without a record; its next connection adds one.
            let _ = self.devices.paired([key]);
            return Ok(changed);
        }
        let known = self.devices.forget(key).map_err(io::Error::other)?;
        Ok(changed || known)
    }
}

pub(crate) struct DirectEndpoint {
    access: DirectRuntimeAccess,
    policy: Arc<DirectPolicy>,
    identity: DirectIdentity,
    relay: mpsc::Receiver<RelayAttachment>,
}

impl Drop for DirectEndpoint {
    fn drop(&mut self) {
        self.policy.accepting.send_replace(false);
    }
}

impl DirectEndpoint {
    pub(crate) async fn bind(
        home: Arc<NetworkHome>,
        address: SocketAddr,
        identity: &DirectIdentity,
        invitation_ids: Arc<AtomicU64>,
        push: Option<crate::PushService>,
        devices: crate::LocalDeviceRegistry,
        managed: bool,
    ) -> io::Result<(Self, DirectRuntimeAccess)> {
        let loading = home.clone();
        let runtime_key = *identity.public_key();
        let recorded = devices.clone();
        let (link, registry) = tokio::task::spawn_blocking(move || {
            let link = managed.then(|| LinkScope::discover(address)).transpose()?;
            let registry = ApprovalRegistry::open(&loading.directory, &loading.id, runtime_key)?;
            recorded.hide_host(runtime_key).map_err(io::Error::other)?;
            // Devices granted access before records named them.
            let _ = recorded.paired(&registry.keys());
            Ok::<_, io::Error>((link, registry))
        })
        .await
        .map_err(io::Error::other)??;
        let keys = registry.keys();
        let listener = match link {
            Some(scope) => DirectListener::bind_filtered(address, identity, &keys, move |peer| {
                scope.allows(peer)
            })?,
            None => DirectListener::bind(address, identity, &keys)?,
        };
        let address = listener.local_addr()?;
        let (approved, _) =
            watch::channel(keys.into_iter().map(|key| (key, Arc::new(()))).collect());
        let (submissions, relay) = mpsc::channel(RELAY_QUEUE);
        let policy = Arc::new(DirectPolicy {
            identity: identity.clone(),
            listener,
            link,
            relay: submissions,
            advertisement: watch::Sender::new(None),
            pairing: watch::Sender::new(None),
            published: watch::Sender::default(),
            approved,
            registry: Mutex::new(registry),
            edits: Arc::new(Semaphore::new(1)),
            accepting: watch::Sender::new(true),
            invitation: Mutex::new(InvitationSlot::default()),
            invitation_ids,
            pairing_scope: OnceLock::new(),
            push,
            devices,
            executor: tokio::runtime::Handle::current(),
            home,
        });
        let access = DirectRuntimeAccess {
            address,
            policy: Arc::downgrade(&policy),
        };
        Ok((
            Self {
                access: access.clone(),
                policy,
                identity: identity.clone(),
                relay,
            },
            access,
        ))
    }

    pub(crate) fn access(&self) -> DirectRuntimeAccess {
        self.access.clone()
    }

    /// Accept until `stopped`, handing each arrival to `host`, which answers
    /// or refuses its hello.
    pub(crate) async fn serve<S, F>(
        mut self,
        host: S,
        mut stopped: watch::Receiver<Option<RuntimeStopped>>,
    ) -> LocalServeReport
    where
        S: Fn(Arrival, watch::Receiver<Option<RuntimeStopped>>) -> F + Send + Sync + 'static,
        F: Future<Output = io::Result<()>> + Send + 'static,
    {
        let host = Arc::new(host);
        #[cfg(target_os = "macos")]
        let home = self.policy.home.clone();
        let mut report = LocalServeReport::default();
        let mut peers = JoinSet::new();
        let mut relayed = JoinSet::new();
        let mut advertiser = Box::pin(advertisement::serve(
            self.identity.clone(),
            advertisement::Link {
                config: self.policy.advertisement.subscribe(),
                accepting: self.policy.accepting.subscribe(),
                approved: self.policy.approved.subscribe(),
                pairing: self.policy.pairing.subscribe(),
                published: self.policy.published.clone(),
                attachments: self.policy.relay.clone(),
            },
        ));
        let mut advertising = true;
        let link = self.policy.link;
        #[cfg(target_os = "macos")]
        let port = std::num::NonZeroU16::new(self.access.address.port());
        #[cfg(target_os = "macos")]
        let runtime_pin = *self.identity.public_key();
        #[cfg(target_os = "macos")]
        let mut lan_accepting = self.policy.accepting.subscribe();
        let mut lan = Box::pin(async {
            #[cfg(target_os = "macos")]
            {
                let publish = async {
                    if let (Some(link), Some(port)) = (link, port)
                        && let Some(bonjour) = home.bonjour().await
                        && let Ok(_lease) = bonjour
                            .advertise(link.bonjour_interface(), port, &runtime_pin)
                            .await
                    {
                        std::future::pending::<()>().await;
                    }
                };
                tokio::select! {
                    biased;
                    _ = lan_accepting.wait_for(|accepting| !accepting) => {}
                    () = publish => {}
                }
            }
        });
        let mut lan_active = cfg!(target_os = "macos");
        let retired = async move {
            match link {
                Some(link) => link.retired().await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(retired);
        'serving: loop {
            let accepting = self
                .policy
                .listener
                .greet_session(VersionInfo::default(), Instant::now() + STREAM_TIMEOUT);
            tokio::pin!(accepting);
            let accepted = loop {
                tokio::select! {
                    biased;
                    _ = stopped.changed() => break 'serving,
                    () = &mut retired => break 'serving,
                    () = &mut advertiser, if advertising => { advertising = false; }
                    () = &mut lan, if lan_active => { lan_active = false; }
                    result = peers.join_next(), if !peers.is_empty() => {
                        report.record_peer(result.expect("nonempty direct peer set"));
                    }
                    result = relayed.join_next(), if !relayed.is_empty() => {
                        report.record_peer(result.expect("nonempty relay peer set"));
                    }
                    accepted = &mut accepting => break accepted,
                    Some(stream) = self.relay.recv() => {
                        if relayed.len() >= MAX_CONNECTIONS {
                            report.rejected_at_capacity = report.rejected_at_capacity.saturating_add(1);
                            continue;
                        }
                        let greeting = greet_attachment(
                            stream,
                            self.identity.clone(),
                            (self.policy.approved.subscribe(), self.policy.devices.clone()),
                            stopped.clone(),
                        );
                        let (host, stopped) = (host.clone(), stopped.clone());
                        relayed.spawn(async move {
                            match greeting.await? {
                                Some(arrival) => host(arrival, stopped).await,
                                None => Ok(()),
                            }
                        });
                    }
                }
            };
            let (connection, greeting) = match accepted {
                Ok(connection) => connection,
                Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
                Err(_) => {
                    report.failed = report.failed.saturating_add(1);
                    continue;
                }
            };
            if peers.len() >= MAX_CONNECTIONS {
                report.rejected_at_capacity = report.rejected_at_capacity.saturating_add(1);
                continue;
            }
            let arrival = Arrival {
                greeted: Greeted::Direct(connection, greeting),
                approved: self.policy.approved.subscribe(),
                grants: None,
                devices: self.policy.devices.clone(),
                link,
            };
            peers.spawn(host(arrival, stopped.clone()));
        }
        drop(lan);
        self.policy.accepting.send_replace(false);
        // A network-only stop closes the private stop channel without a
        // runtime epoch notice. Fence this listener's grants immediately.
        if stopped.borrow().is_none() {
            self.policy.listener.close();
            self.policy.approved.send_replace(BTreeMap::new());
        }
        if advertising {
            advertiser.await;
        }
        self.relay.close();
        while self.relay.try_recv().is_ok() {}
        // Join any submitted save before the endpoint lease is released.
        let _idle = self.policy.edits.acquire().await;
        self.policy.drain_invitations().await;
        while let Some(result) = peers.join_next().await {
            report.record_peer(result);
        }
        while let Some(result) = relayed.join_next().await {
            report.record_peer(result);
        }
        self.policy.listener.close();
        report
    }
}

type Stopped = watch::Receiver<Option<RuntimeStopped>>;
type RelayedStream = cate_transport::RelayStream<RelayStream>;

/// A paired device whose hello was read and not yet answered.
enum Greeted {
    Direct(DirectConnection, Greeting<DirectStream>),
    Mux(relay_mux::Connection, Greeting<relay_mux::Substream>),
    Relay(Box<Greeting<RelayedStream>>),
}

enum Joined {
    Direct(DirectConnection, NegotiatedConnection<DirectStream>),
    Mux(
        relay_mux::Connection,
        NegotiatedConnection<relay_mux::Substream>,
    ),
    Relay(Box<NegotiatedConnection<RelayedStream>>),
}

/// One paired device at the door: what it asks for, and nothing of it admitted.
pub(crate) struct Arrival {
    greeted: Greeted,
    approved: watch::Receiver<ApprovedDevices>,
    /// The keys its handshake was checked against, when not the live ones.
    grants: Option<ApprovedDevices>,
    devices: crate::LocalDeviceRegistry,
    link: Option<LinkScope>,
}

impl Arrival {
    fn hello(&self) -> &cate_protocol::HelloInfo {
        match &self.greeted {
            Greeted::Direct(_, greeting) => greeting.hello(),
            Greeted::Mux(_, greeting) => greeting.hello(),
            Greeted::Relay(greeting) => greeting.hello(),
        }
    }

    /// Whether it speaks this version.
    pub(crate) fn compatible(&self) -> bool {
        match &self.greeted {
            Greeted::Direct(_, greeting) => greeting.compatibility(),
            Greeted::Mux(_, greeting) => greeting.compatibility(),
            Greeted::Relay(greeting) => greeting.compatibility(),
        }
        .eq(&Compatibility::Compatible)
    }

    /// The workspace its hello names; without one it asks for the machine.
    pub(crate) fn workspace(&self) -> Option<&str> {
        self.hello().workspace.as_deref()
    }

    pub(crate) async fn refuse(self, refusal: WorkspaceRefusal) -> io::Result<()> {
        let deadline = Instant::now() + STREAM_TIMEOUT;
        match self.greeted {
            Greeted::Direct(connection, greeting) => {
                greeting.refuse(refusal, deadline).await?;
                // Ending the connection at once would lose the reason.
                let _ = tokio::time::timeout_at(deadline, connection.closed()).await;
                Ok(())
            }
            Greeted::Mux(connection, greeting) => {
                greeting.refuse(refusal, deadline).await?;
                connection.close().await
            }
            Greeted::Relay(greeting) => greeting.refuse(refusal, deadline).await,
        }
    }

    /// Answer its hello, and admit it if its grant still stands.
    pub(crate) async fn admit(self) -> io::Result<NetworkPeer> {
        if let Some(link) = self.link
            && !link.verify().await
        {
            return Err(denied());
        }
        let deadline = Instant::now() + STREAM_TIMEOUT;
        let (joined, compatibility, declaration) = match self.greeted {
            Greeted::Direct(connection, greeting) => {
                let control = greeting.answer(deadline).await?;
                let (compatibility, client) =
                    (control.compatibility(), control.peer_client().cloned());
                if compatibility != Compatibility::Compatible {
                    // Ending the connection at once would lose the version.
                    let _ = tokio::time::timeout_at(deadline, connection.closed()).await;
                }
                (Joined::Direct(connection, control), compatibility, client)
            }
            Greeted::Mux(connection, greeting) => {
                let control = greeting.answer(deadline).await?;
                let (compatibility, client) =
                    (control.compatibility(), control.peer_client().cloned());
                (Joined::Mux(connection, control), compatibility, client)
            }
            Greeted::Relay(greeting) => {
                let control = greeting.answer(deadline).await?;
                let (compatibility, client) =
                    (control.compatibility(), control.peer_client().cloned());
                (Joined::Relay(Box::new(control)), compatibility, client)
            }
        };
        let declaration = declaration.ok_or_else(denied)?;
        let admission = admit(
            compatibility,
            &declaration,
            self.approved,
            self.grants.as_ref(),
        )?;
        record(&self.devices, declaration.clone()).await;
        Ok(NetworkPeer {
            joined,
            declaration,
            admission,
        })
    }
}

/// An admitted device's session.
pub(crate) struct NetworkPeer {
    joined: Joined,
    declaration: ClientDeclaration,
    admission: NetworkAdmission,
}

impl NetworkPeer {
    pub(crate) fn declaration(&self) -> &ClientDeclaration {
        &self.declaration
    }

    /// Serve it as a client of the workspace behind `endpoint`, with the
    /// resource streams its connection opens.
    pub(crate) async fn serve<H, F>(
        self,
        endpoint: Arc<RuntimeEndpoint>,
        resources: BulkResources,
        factory: Arc<F>,
        stopped: Stopped,
    ) -> io::Result<()>
    where
        H: RpcService,
        F: Fn(Option<LocalClient>, Option<BulkSession>) -> Arc<H> + Send + Sync + 'static,
    {
        let client = LocalClient::from_admitted_declaration(&endpoint, &self.declaration);
        let scope = resources
            .direct_session(&client)
            .map_err(io::Error::other)?;
        let session = scope.id();
        let admission = self.admission;
        match self.joined {
            Joined::Direct(connection, control) => {
                let control = serve_control(
                    control,
                    endpoint,
                    factory(Some(client), Some(scope)),
                    admission.clone(),
                    stopped.clone(),
                );
                tokio::pin!(control);
                let mut transfers = JoinSet::new();
                let result = loop {
                    tokio::select! {
                        result = &mut control => break result,
                        _ = transfers.join_next(), if !transfers.is_empty() => {},
                        incoming = connection.accept_bulk_stream(), if transfers.len() < DirectConnection::MAX_RESOURCE_STREAMS => {
                            let Ok(stream) = incoming else { break control.await };
                            transfers.spawn(serve_resource(
                                stream.accept_resource(Instant::now() + STREAM_TIMEOUT),
                                resources.clone(), session, admission.clone(), stopped.clone(),
                            ));
                        }
                    }
                };
                transfers.shutdown().await;
                result
            }
            Joined::Mux(connection, control) => {
                serve_relay_resources(
                    (connection, control),
                    endpoint,
                    factory(Some(client), Some(scope)),
                    resources,
                    session,
                    admission,
                    stopped,
                )
                .await
            }
            // The control-only relay has no resource stream on which to claim
            // a ticket.
            Joined::Relay(control) => {
                let workspace = factory(Some(client), None);
                serve_control(*control, endpoint, workspace, admission, stopped).await
            }
        }
    }

    /// Serve it a service that has no resource streams, as the machine's.
    pub(crate) async fn serve_control_only<H, L>(
        self,
        lease: Arc<L>,
        service: Arc<H>,
        stopped: Stopped,
    ) -> io::Result<()>
    where
        H: RpcService,
        L: Send + Sync + 'static,
    {
        match self.joined {
            Joined::Direct(connection, control) => {
                let result = serve_control(control, lease, service, self.admission, stopped).await;
                drop(connection);
                result
            }
            Joined::Mux(connection, control) => {
                let result = serve_control(control, lease, service, self.admission, stopped).await;
                let closed = connection.close().await;
                result.and(closed)
            }
            Joined::Relay(control) => {
                serve_control(*control, lease, service, self.admission, stopped).await
            }
        }
    }
}

async fn greet_attachment(
    stream: RelayAttachment,
    identity: DirectIdentity,
    (approved, devices): (watch::Receiver<ApprovedDevices>, crate::LocalDeviceRegistry),
    mut stopped: Stopped,
) -> io::Result<Option<Arrival>> {
    let grants = if let RelayAttachment::Multiplexed {
        offer: Some(offer), ..
    } = &stream
    {
        BTreeMap::from([(offer.key, offer.grant.clone())])
    } else {
        approved.borrow().clone()
    };
    let keys: Vec<_> = grants.keys().copied().collect();
    let deadline = Instant::now() + STREAM_TIMEOUT;
    let greeted = match stream {
        RelayAttachment::Multiplexed { stream, mut offer } => {
            let (connection, greeting) = tokio::select! {
                biased;
                _ = stopped.changed() => return Ok(None),
                _ = async {
                    match &mut offer {
                        Some(offer) => offer.revoked().await,
                        None => std::future::pending().await,
                    }
                } => return Ok(None),
                result = greet_relay_mux(stream, &identity, &keys, VersionInfo::default(), deadline) => result?,
            };
            Greeted::Mux(connection, greeting)
        }
        RelayAttachment::Control(stream) => {
            let greeting = tokio::select! {
                biased;
                _ = stopped.changed() => return Ok(None),
                result = greet_relay(stream, &identity, &keys, VersionInfo::default(), deadline) => result?,
            };
            Greeted::Relay(Box::new(greeting))
        }
    };
    Ok(Some(Arrival {
        greeted,
        approved,
        grants: Some(grants),
        devices,
        link: None,
    }))
}

async fn serve_relay_resources<H: RpcService>(
    (mut connection, control): (
        relay_mux::Connection,
        NegotiatedConnection<relay_mux::Substream>,
    ),
    endpoint: Arc<RuntimeEndpoint>,
    workspace: Arc<H>,
    resources: BulkResources,
    session: u64,
    admission: NetworkAdmission,
    stopped: watch::Receiver<Option<RuntimeStopped>>,
) -> io::Result<()> {
    let declaration = control.peer_client().cloned().ok_or_else(denied)?;
    let control = serve_control(
        control,
        endpoint,
        workspace,
        admission.clone(),
        stopped.clone(),
    );
    tokio::pin!(control);
    let mut transfers = JoinSet::new();
    let result = loop {
        tokio::select! {
            result = &mut control => break result,
            _ = transfers.join_next(), if !transfers.is_empty() => {},
            incoming = connection.accept(), if transfers.len() < relay_mux::RESOURCE_STREAMS => {
                let Ok(stream) = incoming else { break control.await };
                let declaration = declaration.clone();
                let negotiating = async move {
                    NegotiatedConnection::accept_resource(
                        stream, VersionInfo::default(), &declaration, Instant::now() + STREAM_TIMEOUT,
                    ).await
                };
                transfers.spawn(serve_resource(
                    negotiating, resources.clone(), session, admission.clone(), stopped.clone(),
                ));
            }
        }
    };
    transfers.shutdown().await;
    let closed = connection.close().await;
    result.and(closed)
}

/// Notes the admitted device's name and time. The grant alone admits it.
async fn record(devices: &crate::LocalDeviceRegistry, declaration: ClientDeclaration) {
    let _ = devices.seen(declaration).await;
}

fn admit(
    compatibility: Compatibility,
    declaration: &ClientDeclaration,
    approved: watch::Receiver<ApprovedDevices>,
    handshake_grants: Option<&ApprovedDevices>,
) -> io::Result<NetworkAdmission> {
    if compatibility != Compatibility::Compatible {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "network workspace peer is incompatible",
        ));
    }
    let key: DeviceKey = declaration
        .public_key
        .as_slice()
        .try_into()
        .map_err(|_| denied())?;
    let grant = match handshake_grants {
        Some(grants) => grants.get(&key).cloned(),
        None => approved.borrow().get(&key).cloned(),
    }
    .ok_or_else(denied)?;
    let admission = NetworkAdmission {
        key,
        grant,
        approved,
    };
    if !admission.active() {
        return Err(denied());
    }
    Ok(admission)
}

async fn serve_control<S, H, L>(
    control: NegotiatedConnection<S>,
    lease: Arc<L>,
    workspace: Arc<H>,
    mut admission: NetworkAdmission,
    mut stopped: watch::Receiver<Option<RuntimeStopped>>,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: RpcService,
    L: Send + Sync + 'static,
{
    let service = Arc::new(LeasedService {
        _endpoint: lease,
        service: Arc::new(NetworkService {
            workspace,
            admission: admission.clone(),
        }),
    });
    RpcSession::new(control, Admission::WorkspaceClient, service)?
        .serve_until_runtime_stop(async {
            tokio::select! {
                biased;
                _ = admission.revoked() => None,
                _ = stopped.changed() => stopped.borrow_and_update().clone(),
            }
        })
        .await
}

async fn serve_resource<S: AsyncRead + AsyncWrite + Unpin>(
    negotiating: impl Future<Output = io::Result<NegotiatedConnection<S>>>,
    resources: BulkResources,
    session: u64,
    mut admission: NetworkAdmission,
    mut stopped: watch::Receiver<Option<RuntimeStopped>>,
) -> io::Result<()> {
    let transferring = async {
        let connection = negotiating.await?;
        if let Some(ticket) = connection.peer_tunnel() {
            let grant = resources
                .claim_direct_tunnel(session, ticket)
                .map_err(io::Error::other)?;
            return super::tunnel::serve(connection, grant, std::future::pending()).await;
        }
        let handle = connection.peer_bulk().cloned().ok_or_else(denied)?;
        let transfer = resources
            .claim_direct(session, &handle)
            .map_err(io::Error::other)?;
        let limits = BulkTransferLimits {
            max_bytes: handle.descriptor.length,
            idle_timeout: STREAM_TIMEOUT,
        };
        let (reader, writer) = connection.into_parts();
        let channel = BulkChannel::from_parts(reader, writer)?;
        match transfer {
            BulkTransfer::Download(read) => {
                read.send(channel, limits, std::future::pending()).await?;
            }
            BulkTransfer::Upload(upload) => {
                upload
                    .receive(channel, limits, std::future::pending())
                    .await?;
            }
        }
        Ok(())
    };
    tokio::select! {
        biased;
        _ = admission.revoked() => Ok(()),
        _ = stopped.wait_for(Option::is_some) => Ok(()),
        result = transferring => result,
    }
}

#[derive(Clone)]
struct NetworkAdmission {
    key: DeviceKey,
    grant: Arc<()>,
    approved: watch::Receiver<ApprovedDevices>,
}

impl NetworkAdmission {
    fn active(&self) -> bool {
        same_grant(&self.approved.borrow(), &self.key, &self.grant)
    }

    async fn revoked(&mut self) {
        let _ = self
            .approved
            .wait_for(|approved| !same_grant(approved, &self.key, &self.grant))
            .await;
    }
}

struct NetworkService<H> {
    workspace: Arc<H>,
    admission: NetworkAdmission,
}

impl<H: RpcService> RpcService for NetworkService<H> {
    fn methods(&self) -> &'static [MethodSpec] {
        self.workspace.methods()
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        if self.admission.active() {
            self.workspace.call(request).await
        } else {
            revoked_reply()
        }
    }

    async fn respond(&self, request: RpcRequest) -> RpcResponse {
        if self.admission.active() {
            self.workspace.respond(request).await
        } else {
            revoked_reply().into()
        }
    }
}

fn same_grant(approved: &ApprovedDevices, key: &DeviceKey, grant: &Arc<()>) -> bool {
    approved
        .get(key)
        .is_some_and(|active| Arc::ptr_eq(active, grant))
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "network workspace device is not approved",
    )
}

fn revoked_reply() -> Reply {
    Reply::Error(RpcError {
        code: RpcErrorCode::Unauthorized,
        message: "network workspace device approval revoked".into(),
    })
}
