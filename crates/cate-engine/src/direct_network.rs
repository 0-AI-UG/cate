use crate::machine_settings::MachineSettings;
use crate::{
    DirectRuntimeAccess, LocalDeviceRegistry, LocalServeReport, PushService,
    network_home::NetworkHome, server::DirectEndpoint,
};
use cate_foundation::{JsonStore, StoreError};
use cate_protocol::runtime_rpc::MachineSettingChange;
use cate_protocol::{
    RpcError, RpcErrorCode,
    runtime_rpc::{
        ConnectState, DirectNetworkChange, DirectNetworkMode, DirectNetworkSnapshot, RuntimeStopped,
    },
};
use cate_transport::{DirectIdentity, rendezvous::configured_service};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{MissedTickBehavior, interval},
};

/// The addresses behind the computer's `runtimeNetwork` choice: for
/// `sameNetwork` the managed address it binds and for `cateConnect` the port
/// it had last.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Addresses {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_bind: Option<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    connect_port: Option<u16>,
}

impl Addresses {
    fn new(mode: DirectNetworkMode, bound: Option<SocketAddr>) -> Self {
        let (direct_bind, connect_port) = match mode {
            DirectNetworkMode::Off => (None, None),
            DirectNetworkMode::Direct { bind } => (Some(bind), None),
            DirectNetworkMode::Connect => (None, bound.map(|bound| bound.port())),
        };
        Self {
            direct_bind,
            connect_port,
        }
    }

    /// The access `choice` asks for, when these addresses can give it.
    fn mode(&self, choice: &str) -> Option<DirectNetworkMode> {
        let mode = match choice {
            "off" => DirectNetworkMode::Off,
            "sameNetwork" => DirectNetworkMode::Direct {
                bind: self.direct_bind?,
            },
            "cateConnect" => DirectNetworkMode::Connect,
            _ => return None,
        };
        valid_mode(mode).then_some(mode)
    }
}

/// Where to open same-network access that was at `bound`, with `local` the
/// address of the local network now: the same address first, then `local`,
/// which only replaces an address that was itself on a local network.
fn rebind_addresses(bound: SocketAddr, local: Option<SocketAddr>) -> Vec<SocketAddr> {
    let on_local_network = |address: SocketAddr| match address.ip() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(_) => false,
    };
    let mut addresses = vec![bound];
    if on_local_network(bound)
        && let Some(local) = local.filter(|local| on_local_network(*local))
        && local.ip() != bound.ip()
    {
        addresses.push(SocketAddr::new(local.ip(), bound.port()));
        addresses.push(local);
    }
    addresses
}

fn choice(mode: DirectNetworkMode) -> &'static str {
    match mode {
        DirectNetworkMode::Off => "off",
        DirectNetworkMode::Direct { .. } => "sameNetwork",
        DirectNetworkMode::Connect => "cateConnect",
    }
}

#[derive(Clone)]
struct State {
    snapshot: DirectNetworkSnapshot,
    access: Option<DirectRuntimeAccess>,
}

impl State {
    fn snapshot(&self) -> DirectNetworkSnapshot {
        let mut snapshot = self.snapshot.clone();
        if let Some(access) = &self.access {
            snapshot.bound = access.active_addr();
            snapshot.unavailable |= snapshot.bound.is_none();
            if snapshot.mode == DirectNetworkMode::Connect {
                snapshot.connect = access.connect_state();
            }
        }
        snapshot
    }
}

enum Change {
    Network(
        DirectNetworkChange,
        oneshot::Sender<Result<DirectNetworkSnapshot, RpcError>>,
    ),
    Remove([u8; 44], oneshot::Sender<io::Result<bool>>),
}

#[derive(Clone)]
pub(crate) struct DirectNetwork {
    state: watch::Receiver<State>,
    changes: mpsc::Sender<Change>,
    push: Option<PushService>,
    devices: LocalDeviceRegistry,
}

impl DirectNetwork {
    pub(crate) fn snapshot(&self, host_local: bool) -> DirectNetworkSnapshot {
        let mut snapshot = self.state.borrow().snapshot();
        snapshot.can_change &= host_local;
        snapshot
    }

    pub(crate) fn access(&self) -> Option<DirectRuntimeAccess> {
        self.state.borrow().access.clone()
    }

    /// Notified as the policy or its listener changes.
    pub(crate) fn changes(&self) -> impl Future<Output = ()> + use<> {
        let mut state = self.state.clone();
        state.mark_unchanged();
        async move {
            if state.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Device push registrations; none when their store cannot be read.
    pub(crate) fn push(&self) -> Option<&PushService> {
        self.push.as_ref()
    }

    pub(crate) fn push_sender(&self) -> Option<crate::push::ConnectSender> {
        self.access()?.push_sender()
    }

    pub(crate) async fn set(
        &self,
        request: DirectNetworkChange,
    ) -> Result<DirectNetworkSnapshot, RpcError> {
        let (reply, response) = oneshot::channel();
        self.submit(Change::Network(request, reply))?;
        response.await.map_err(|_| stopped())?
    }

    pub(crate) fn devices(&self) -> &LocalDeviceRegistry {
        &self.devices
    }

    /// Removes a device while access is off; it keeps no grant for later.
    pub(crate) async fn remove(&self, key: [u8; 44]) -> Result<io::Result<bool>, RpcError> {
        let (reply, response) = oneshot::channel();
        self.submit(Change::Remove(key, reply))?;
        response.await.map_err(|_| stopped())
    }

    fn submit(&self, change: Change) -> Result<(), RpcError> {
        self.changes.try_send(change).map_err(|cause| match cause {
            mpsc::error::TrySendError::Full(_) => error(
                RpcErrorCode::ResourceExhausted,
                "Direct network policy owner is busy",
            ),
            mpsc::error::TrySendError::Closed(_) => stopped(),
        })
    }
}

pub(crate) struct DirectNetworkOwner {
    home: Arc<NetworkHome>,
    invitation_ids: Arc<AtomicU64>,
    push: Option<PushService>,
    devices: LocalDeviceRegistry,
    state: watch::Sender<State>,
    changes: mpsc::Receiver<Change>,
    store: Option<JsonStore<Addresses>>,
    addresses: Addresses,
    settings: MachineSettings,
    initial: Option<DirectEndpoint>,
    last: Option<DirectNetworkChange>,
}

type Stop = watch::Receiver<Option<RuntimeStopped>>;

/// How often lost same-network access is opened again.
const REBIND: Duration = Duration::from_secs(2);

struct Listener {
    shutdown: watch::Sender<Option<RuntimeStopped>>,
    task: JoinHandle<LocalServeReport>,
}

impl Listener {
    async fn stop(self, notice: Option<RuntimeStopped>) -> io::Result<LocalServeReport> {
        if notice.is_some() {
            self.shutdown.send_replace(notice);
        }
        drop(self.shutdown);
        self.task.await.map_err(io::Error::other)
    }
}

impl DirectNetworkOwner {
    pub(crate) async fn open(
        home: Arc<NetworkHome>,
        devices: LocalDeviceRegistry,
        settings: MachineSettings,
    ) -> (Self, DirectNetwork) {
        let loading = home.clone();
        let (store, addresses) = tokio::task::spawn_blocking(move || {
            let mut store = JsonStore::new(
                &loading.directory.join("direct-network.json"),
                4096,
                |_: &Addresses| true,
            )?;
            let stored = store.load_strict()?;
            Ok::<_, StoreError>((store, stored))
        })
        .await
        .ok()
        .and_then(Result::ok)
        .map_or((None, None), |(store, stored)| (Some(store), stored));
        let addresses = addresses.unwrap_or_default();
        let chosen = settings.view().runtime_network();
        let connect_port = addresses.connect_port;
        let mode = addresses.mode(&chosen);
        let unmet = mode.is_none();
        let mode = mode.unwrap_or(DirectNetworkMode::Off);

        let push = open_push(&home).await;
        let invitation_ids = Arc::new(AtomicU64::new(0));
        let mut unavailable = store.is_none() || unmet;
        let binding = Binding {
            home: home.clone(),
            invitation_ids: invitation_ids.clone(),
            push: push.clone(),
            devices: devices.clone(),
        };
        let initial = match binding.listen(mode, connect_port).await {
            Ok(listener) => listener,
            Err(_) => {
                unavailable = true;
                None
            }
        };
        let access = initial.as_ref().map(DirectEndpoint::access);
        let (state, observed) = watch::channel(State {
            snapshot: DirectNetworkSnapshot {
                epoch: home.epoch.clone(),
                revision: 0,
                mode,
                bound: access.as_ref().map(DirectRuntimeAccess::local_addr),
                can_change: store.is_some(),
                unavailable,
                connect: unused_connect(),
            },
            access,
        });
        let (send, changes) = mpsc::channel(1);
        (
            Self {
                home,
                invitation_ids,
                push: push.clone(),
                devices: devices.clone(),
                state,
                changes,
                store,
                addresses,
                settings,
                initial,
                last: None,
            },
            DirectNetwork {
                state: observed,
                changes: send,
                push,
                devices,
            },
        )
    }

    pub(crate) async fn configure_manual(
        &mut self,
        bind: SocketAddr,
        identity: Option<&DirectIdentity>,
    ) -> io::Result<DirectRuntimeAccess> {
        if self.initial.is_some() || self.state.borrow().snapshot.mode != DirectNetworkMode::Off {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Direct workspace listener is already configured",
            ));
        }
        let home = self.home.clone();
        let ids = self.invitation_ids.clone();
        let push = self.push.clone();
        let devices = self.devices.clone();
        let listener = match identity {
            Some(identity) => {
                DirectEndpoint::bind(home, bind, identity, ids, push, devices, false)
                    .await?
                    .0
            }
            None => bind_stored(home, bind, ids, push, devices, false).await?,
        };
        let access = listener.access();
        let bound = access.local_addr();
        self.initial = Some(listener);
        self.store = None;
        self.state.send_modify(|state| {
            state.snapshot.mode = DirectNetworkMode::Direct { bind };
            state.snapshot.bound = Some(bound);
            state.snapshot.can_change = false;
            state.snapshot.unavailable = false;
            state.access = Some(access.clone());
        });
        Ok(access)
    }

    pub(crate) async fn serve(
        mut self,
        launch: impl Fn(DirectEndpoint, Stop) -> JoinHandle<LocalServeReport>,
        mut stopped_signal: Stop,
    ) -> io::Result<LocalServeReport> {
        let start = |endpoint| {
            let (shutdown, receiver) = watch::channel(None);
            let task = launch(endpoint, receiver);
            Listener { shutdown, task }
        };
        let mut listener = self.initial.take().map(start);
        let mut report = LocalServeReport::default();
        let mut setting = self.settings.view();
        let mut chosen = setting.runtime_network();
        // Access that ended or never came up, without anyone turning it off.
        let mut lost = listener.is_none();
        let mut retry = interval(REBIND);
        retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopped_signal.changed() => {
                    if let Some(listener) = listener {
                        let notice = stopped_signal.borrow_and_update().clone();
                        report.merge(listener.stop(notice).await?);
                    }
                    return Ok(report);
                }
                result = async { (&mut listener.as_mut().expect("running listener").task).await },
                    if listener.is_some() => {
                    listener = None;
                    if let Ok(done) = result {
                        report.merge(done);
                    }
                    self.mark_unavailable();
                    lost = true;
                }
                _ = retry.tick(), if lost && listener.is_none() => {
                    lost = !self.rebind(&chosen, &mut listener, &start).await;
                }
                Ok(()) = setting.changed() => {
                    let next = setting.runtime_network();
                    if next != std::mem::replace(&mut chosen, next.clone()) {
                        lost = false;
                        self.follow(&next, &mut listener, &mut report, &start).await;
                    }
                }
                Some(change) = self.changes.recv() => {
                    match change {
                        Change::Network(request, reply) => {
                            lost = false;
                            let result = self.apply(request, &mut listener, &mut report, &start).await;
                            let _ = reply.send(result);
                        }
                        Change::Remove(key, reply) => {
                            let _ = reply.send(self.remove(key).await);
                        }
                    }
                }
            }
        }
    }

    /// Opens same-network access again after its address went away, at the
    /// one this computer has on its local network now. Only paired devices
    /// get in, as before. False while there is nothing to open it at.
    async fn rebind(
        &mut self,
        chosen: &str,
        listener: &mut Option<Listener>,
        start: &impl Fn(DirectEndpoint) -> Listener,
    ) -> bool {
        let current = self.state.borrow().snapshot();
        let DirectNetworkMode::Direct { bind } = current.mode else {
            return true;
        };
        if self.store.is_none() || chosen != choice(current.mode) {
            return true;
        }
        let local = tokio::task::spawn_blocking(cate_transport::same_network_bind)
            .await
            .ok()
            .flatten();
        for address in rebind_addresses(bind, local) {
            let mode = DirectNetworkMode::Direct { bind: address };
            let Ok(Some(endpoint)) = self.binding().listen(mode, None).await else {
                continue;
            };
            if address != bind {
                self.keep(Addresses::new(mode, None)).await;
            }
            let access = endpoint.access();
            *listener = Some(start(endpoint));
            self.state.send_modify(|state| {
                state.snapshot.revision = state.snapshot.revision.saturating_add(1);
                state.snapshot.mode = mode;
                state.snapshot.bound = Some(access.local_addr());
                state.snapshot.unavailable = false;
                state.access = Some(access);
            });
            return true;
        }
        false
    }

    /// Records the addresses of the access in effect. One that cannot be
    /// written is found again after the next start.
    async fn keep(&mut self, addresses: Addresses) {
        let Some(mut store) = self.store.take() else {
            return;
        };
        let home = self.home.clone();
        let stored = addresses.clone();
        let saved = tokio::task::spawn_blocking(move || {
            let _lease = home;
            let result = store.save(&stored);
            (result, store)
        })
        .await;
        if let Ok((result, store)) = saved {
            self.store = Some(store);
            if result.is_ok() {
                self.addresses = addresses;
            }
        }
    }

    /// Take up a choice made in the settings file itself. One made through
    /// this owner is already in effect.
    async fn follow(
        &mut self,
        chosen: &str,
        listener: &mut Option<Listener>,
        report: &mut LocalServeReport,
        start: &impl Fn(DirectEndpoint) -> Listener,
    ) {
        let current = self.state.borrow().snapshot();
        if self.store.is_none() || choice(current.mode) == chosen {
            return;
        }
        let Some(mode) = self.addresses.mode(chosen) else {
            self.mark_unavailable();
            return;
        };
        let request = DirectNetworkChange {
            epoch: current.epoch,
            expected_revision: current.revision,
            mode,
        };
        if self.apply(request, listener, report, start).await.is_err() {
            self.mark_unavailable();
        }
    }

    async fn apply(
        &mut self,
        request: DirectNetworkChange,
        listener: &mut Option<Listener>,
        report: &mut LocalServeReport,
        start: &impl Fn(DirectEndpoint) -> Listener,
    ) -> Result<DirectNetworkSnapshot, RpcError> {
        let current = self.state.borrow().snapshot();
        if self.store.is_none() {
            return Err(error(
                RpcErrorCode::Gone,
                "Direct network policy is unavailable",
            ));
        }
        if self.last.as_ref() == Some(&request) && !current.unavailable {
            return Ok(current);
        }
        if request.epoch != current.epoch || request.expected_revision != current.revision {
            return Err(error(
                RpcErrorCode::Conflict,
                "Direct network policy changed",
            ));
        }
        if !valid_mode(request.mode)
            || matches!(request.mode, DirectNetworkMode::Direct { bind } if !crate::server::supports_managed_direct_bind(bind))
        {
            return Err(error(
                RpcErrorCode::InvalidRequest,
                "Direct requires an unscoped unicast address and a fixed port",
            ));
        }
        if request.mode == current.mode
            && (current.bound.is_some() || request.mode == DirectNetworkMode::Off)
        {
            return Ok(current);
        }
        if listener.is_some()
            && matches!(
                (current.mode, request.mode),
                (
                    DirectNetworkMode::Direct { .. },
                    DirectNetworkMode::Direct { .. }
                )
            )
        {
            return Err(error(
                RpcErrorCode::Conflict,
                "Disable the current Direct listener before enabling it again",
            ));
        }
        let revision = current.revision.checked_add(1).ok_or_else(|| {
            error(
                RpcErrorCode::ResourceExhausted,
                "Direct network revision exhausted",
            )
        })?;
        if request.mode == DirectNetworkMode::Connect && configured_service().is_none() {
            return Err(error(
                RpcErrorCode::InvalidRequest,
                ConnectState::NotSetUp.problem().expect("explained state"),
            ));
        }
        // Between two kinds of access the first one ends before the next reads
        // the grants, so that no change to them is lost.
        if request.mode != DirectNetworkMode::Off
            && let Some(active) = listener.take()
        {
            self.mark_unavailable();
            if let Ok(done) = active.stop(None).await {
                report.merge(done);
            }
        }
        // A bound listener without a supervisor cannot admit workspace traffic.
        let pending = self
            .binding()
            .listen(request.mode, None)
            .await
            .map_err(bind_error)?;
        let bound = pending
            .as_ref()
            .map(|listener| listener.access().local_addr());
        let mut store = self.store.take().expect("available Direct network store");
        let mode = request.mode;
        let addresses = Addresses::new(mode, bound);
        let home = self.home.clone();
        let stored = addresses.clone();
        let saved = tokio::task::spawn_blocking(move || {
            let _lease = home;
            let result = store.save(&stored);
            (result, store)
        })
        .await;
        let failed = match saved {
            Ok((Ok(()), store)) => {
                self.store = Some(store);
                self.addresses = addresses;
                self.settings
                    .write(MachineSettingChange {
                        key: "runtimeNetwork".into(),
                        value: choice(mode).into(),
                    })
                    .await
                    .err()
            }
            Ok((Err(StoreError::Conflict), _)) => Some(error(
                RpcErrorCode::Conflict,
                "Direct network settings changed outside the runtime",
            )),
            _ => Some(error(
                RpcErrorCode::Internal,
                "Direct network policy could not be persisted",
            )),
        };
        if let Some(failure) = failed {
            self.mark_unavailable();
            if let Some(active) = listener.take()
                && let Ok(done) = active.stop(None).await
            {
                report.merge(done);
            }
            return Err(failure);
        }
        let mut drained = true;
        if let Some(active) = listener.take() {
            match active.stop(None).await {
                Ok(done) => report.merge(done),
                Err(_) => drained = false,
            }
        }
        let access = pending.as_ref().map(DirectEndpoint::access);
        *listener = pending.map(start);
        let snapshot = DirectNetworkSnapshot {
            revision,
            mode,
            bound,
            unavailable: false,
            connect: unused_connect(),
            ..current
        };
        self.last = Some(request);
        self.state.send_replace(State { snapshot, access });
        if drained {
            Ok(self.state.borrow().snapshot())
        } else {
            Err(error(
                RpcErrorCode::Internal,
                "Direct network listener could not finish shutdown",
            ))
        }
    }

    fn binding(&self) -> Binding {
        Binding {
            home: self.home.clone(),
            invitation_ids: self.invitation_ids.clone(),
            push: self.push.clone(),
            devices: self.devices.clone(),
        }
    }

    async fn remove(&self, key: [u8; 44]) -> io::Result<bool> {
        let access = self.state.borrow().access.clone();
        if let Some(access) = access {
            return access.revoke(&key).await;
        }
        let (home, push) = (self.home.clone(), self.push.clone());
        let devices = self.devices.clone();
        tokio::task::spawn_blocking(move || {
            let revoked = crate::server::revoke_stored_grant(&home, &key)?;
            if let Some(push) = push {
                push.forget_device(&cate_foundation::device_id(&key))
                    .map_err(io::Error::other)?;
            }
            let known = devices.forget(&key).map_err(io::Error::other)?;
            Ok(revoked || known)
        })
        .await
        .map_err(io::Error::other)?
    }

    fn mark_unavailable(&self) {
        self.state.send_modify(|state| {
            state.snapshot.bound = None;
            state.snapshot.unavailable = true;
            state.snapshot.can_change &= self.store.is_some();
            state.access = None;
        });
    }
}

/// What every listener of this workspace is bound with.
struct Binding {
    home: Arc<NetworkHome>,
    invitation_ids: Arc<AtomicU64>,
    push: Option<PushService>,
    devices: LocalDeviceRegistry,
}

impl Binding {
    /// Opens the listener `mode` asks for. `port` is the one access from
    /// anywhere had last: devices try it first.
    async fn listen(
        &self,
        mode: DirectNetworkMode,
        port: Option<u16>,
    ) -> io::Result<Option<DirectEndpoint>> {
        let bind = |address, managed| {
            bind_stored(
                self.home.clone(),
                address,
                self.invitation_ids.clone(),
                self.push.clone(),
                self.devices.clone(),
                managed,
            )
        };
        match mode {
            DirectNetworkMode::Off => Ok(None),
            DirectNetworkMode::Direct { bind: address } => bind(address, true).await.map(Some),
            DirectNetworkMode::Connect => {
                let service = configured_service()
                    .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
                let (listen, advertised) = connect_addresses();
                let mut opened = bind(SocketAddr::new(listen, port.unwrap_or(0)), false).await;
                if port.is_some()
                    && matches!(&opened, Err(error) if error.kind() == io::ErrorKind::AddrInUse)
                {
                    opened = bind(SocketAddr::new(listen, 0), false).await;
                }
                let listener = opened?;
                let access = listener.access();
                tokio::task::spawn_blocking(move || access.advertise_connect(&service, advertised))
                    .await
                    .map_err(io::Error::other)??;
                Ok(Some(listener))
            }
        }
    }
}

/// Where access from anywhere listens, and the one address it names to others
/// instead of all the machine's own. `CATE_ENGINE_CONNECT_ADDRESSES`, as
/// `<listen>,<named>`, keeps a development or test run off the network.
fn connect_addresses() -> (IpAddr, Option<IpAddr>) {
    std::env::var("CATE_ENGINE_CONNECT_ADDRESSES")
        .ok()
        .and_then(|value| {
            let (listen, named) = value.split_once(',')?;
            Some((listen.parse().ok()?, Some(named.parse().ok()?)))
        })
        .unwrap_or((Ipv4Addr::UNSPECIFIED.into(), None))
}

fn unused_connect() -> ConnectState {
    if configured_service().is_some() {
        ConnectState::Off
    } else {
        ConnectState::NotSetUp
    }
}

async fn bind_stored(
    home: Arc<NetworkHome>,
    bind: SocketAddr,
    invitation_ids: Arc<AtomicU64>,
    push: Option<PushService>,
    devices: LocalDeviceRegistry,
    managed: bool,
) -> io::Result<DirectEndpoint> {
    let loading = home.clone();
    let identity = tokio::task::spawn_blocking(move || {
        crate::direct_identity::load_or_create(&loading.directory)
    })
    .await
    .map_err(io::Error::other)??;
    DirectEndpoint::bind(
        home,
        bind,
        &identity,
        invitation_ids,
        push,
        devices,
        managed,
    )
    .await
    .map(|(listener, _)| listener)
}

/// Opens the device push registrations beside the Direct grants. A damaged
/// store leaves pushes unavailable rather than replacing it.
async fn open_push(home: &Arc<NetworkHome>) -> Option<PushService> {
    let loading = home.clone();
    tokio::task::spawn_blocking(move || {
        PushService::open(
            &loading.directory.join("push.json"),
            loading.id.clone(),
            notice_clock,
        )
    })
    .await
    .ok()
    .and_then(Result::ok)
}

/// Panel-less notices stay distinct on the device by their send time.
fn notice_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn valid_mode(mode: DirectNetworkMode) -> bool {
    match mode {
        DirectNetworkMode::Off | DirectNetworkMode::Connect => true,
        DirectNetworkMode::Direct { bind } => {
            let ip = bind.ip().to_canonical();
            bind.port() != 0
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && ip != std::net::Ipv4Addr::BROADCAST
        }
    }
}

fn bind_error(cause: io::Error) -> RpcError {
    let code = match cause.kind() {
        io::ErrorKind::AddrNotAvailable => {
            return error(
                RpcErrorCode::Conflict,
                "Direct requires an address on one active local interface",
            );
        }
        io::ErrorKind::AddrInUse => RpcErrorCode::Conflict,
        _ => RpcErrorCode::Internal,
    };
    error(code, "Direct endpoint could not be opened")
}

fn stopped() -> RpcError {
    error(RpcErrorCode::Gone, "Direct network policy owner stopped")
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_network_access_only_moves_from_one_local_network_address_to_another() {
        let at = |address: &str| address.parse::<SocketAddr>().unwrap();
        let home = at("192.168.1.20:4500");
        assert_eq!(
            rebind_addresses(home, Some(at("10.0.0.7:6000"))),
            [home, at("10.0.0.7:4500"), at("10.0.0.7:6000")]
        );
        assert_eq!(rebind_addresses(home, None), [home]);
        assert_eq!(
            rebind_addresses(home, Some(at("192.168.1.20:6000"))),
            [home]
        );
        assert_eq!(rebind_addresses(home, Some(at("203.0.113.5:6000"))), [home]);
        for bound in ["127.0.0.1:4500", "203.0.113.5:4500", "[fd00::1]:4500"] {
            assert_eq!(
                rebind_addresses(at(bound), Some(at("10.0.0.7:6000"))),
                [at(bound)]
            );
        }
    }

    #[test]
    fn the_computers_setting_chooses_the_network_and_a_file_keeps_its_addresses() {
        let bind: SocketAddr = "192.168.1.20:4500".parse().unwrap();
        for (mode, name, stored) in [
            (DirectNetworkMode::Off, "off", json!({})),
            (
                DirectNetworkMode::Direct { bind },
                "sameNetwork",
                json!({"directBind": "192.168.1.20:4500"}),
            ),
            (
                DirectNetworkMode::Connect,
                "cateConnect",
                json!({"connectPort": 4500}),
            ),
        ] {
            assert_eq!(choice(mode), name);
            assert_eq!(
                serde_json::to_value(Addresses::new(mode, Some(bind))).unwrap(),
                stored
            );
            let read: Addresses = serde_json::from_value(stored).unwrap();
            assert_eq!(read.mode(name), Some(mode));
        }
        // A choice without its address, or an unknown one, opens nothing.
        assert_eq!(Addresses::default().mode("sameNetwork"), None);
        assert_eq!(Addresses::default().mode("lan"), None);
        assert!(serde_json::from_value::<Addresses>(json!({"runtimeNetwork": "off"})).is_err());
    }
}
