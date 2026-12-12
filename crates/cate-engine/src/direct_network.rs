use crate::{
    DirectRuntimeAccess, LocalDeviceRegistry, LocalServeReport, PushService, RuntimeEndpoint,
    server::DirectEndpoint,
};
use cate_foundation::{JsonStore, StoreError};
use cate_protocol::{
    RpcError, RpcErrorCode,
    runtime_rpc::{DirectNetworkChange, DirectNetworkMode, DirectNetworkSnapshot, RuntimeStopped},
};
use cate_transport::DirectIdentity;
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::SocketAddr,
    sync::{Arc, atomic::AtomicU64},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

/// The catalog's `runtimeNetwork` choice and, for `sameNetwork`, the managed
/// address it binds. Cate Connect has no native relay yet.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    runtime_network: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_bind: Option<SocketAddr>,
}

impl Stored {
    fn new(mode: DirectNetworkMode) -> Self {
        match mode {
            DirectNetworkMode::Off => Self {
                runtime_network: "off".into(),
                direct_bind: None,
            },
            DirectNetworkMode::Direct { bind } => Self {
                runtime_network: "sameNetwork".into(),
                direct_bind: Some(bind),
            },
        }
    }

    fn mode(&self) -> Option<DirectNetworkMode> {
        let mode = match (self.runtime_network.as_str(), self.direct_bind) {
            ("off", None) => DirectNetworkMode::Off,
            ("sameNetwork", Some(bind)) => DirectNetworkMode::Direct { bind },
            _ => return None,
        };
        (cate_model::settings::SettingsTable::workspace()
            .validate("runtimeNetwork", &self.runtime_network.as_str().into())
            && valid_mode(mode))
        .then_some(mode)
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

    /// Device push registrations; none when their store cannot be read.
    pub(crate) fn push(&self) -> Option<&PushService> {
        self.push.as_ref()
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
    endpoint: Arc<RuntimeEndpoint>,
    invitation_ids: Arc<AtomicU64>,
    push: Option<PushService>,
    devices: LocalDeviceRegistry,
    state: watch::Sender<State>,
    changes: mpsc::Receiver<Change>,
    store: Option<JsonStore<Stored>>,
    initial: Option<DirectEndpoint>,
    last: Option<DirectNetworkChange>,
}

type Stop = watch::Receiver<Option<RuntimeStopped>>;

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
        endpoint: Arc<RuntimeEndpoint>,
        devices: LocalDeviceRegistry,
    ) -> (Self, DirectNetwork) {
        let loading = endpoint.clone();
        let (store, mode) = tokio::task::spawn_blocking(move || {
            let mut store = JsonStore::new(
                &loading.paths().directory().join("direct-network.json"),
                4096,
                |value: &Stored| value.mode().is_some(),
            )?;
            let stored = store.load_strict()?;
            Ok::<_, StoreError>((
                store,
                stored
                    .and_then(|stored| stored.mode())
                    .unwrap_or(DirectNetworkMode::Off),
            ))
        })
        .await
        .ok()
        .and_then(Result::ok)
        .map_or((None, DirectNetworkMode::Off), |(store, mode)| {
            (Some(store), mode)
        });

        let push = open_push(&endpoint).await;
        let invitation_ids = Arc::new(AtomicU64::new(0));
        let mut unavailable = store.is_none();
        let initial = match mode {
            DirectNetworkMode::Off => None,
            DirectNetworkMode::Direct { bind } => {
                match bind_stored(
                    endpoint.clone(),
                    bind,
                    invitation_ids.clone(),
                    push.clone(),
                    devices.clone(),
                    true,
                )
                .await
                {
                    Ok(listener) => Some(listener),
                    Err(_) => {
                        unavailable = true;
                        None
                    }
                }
            }
        };
        let access = initial.as_ref().map(DirectEndpoint::access);
        let (state, observed) = watch::channel(State {
            snapshot: DirectNetworkSnapshot {
                epoch: endpoint.epoch().clone(),
                revision: 0,
                mode,
                bound: access.as_ref().map(DirectRuntimeAccess::local_addr),
                can_change: store.is_some(),
                unavailable,
            },
            access,
        });
        let (send, changes) = mpsc::channel(1);
        (
            Self {
                endpoint,
                invitation_ids,
                push: push.clone(),
                devices: devices.clone(),
                state,
                changes,
                store,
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
        let endpoint = self.endpoint.clone();
        let ids = self.invitation_ids.clone();
        let push = self.push.clone();
        let devices = self.devices.clone();
        let listener = match identity {
            Some(identity) => {
                DirectEndpoint::bind(endpoint, bind, identity, ids, push, devices, false)
                    .await?
                    .0
            }
            None => bind_stored(endpoint, bind, ids, push, devices, false).await?,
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
                }
                Some(change) = self.changes.recv() => {
                    match change {
                        Change::Network(request, reply) => {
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
        if listener.is_some() && request.mode != DirectNetworkMode::Off {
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
        // A bound listener without a supervisor cannot admit workspace traffic.
        let pending = match request.mode {
            DirectNetworkMode::Off => None,
            DirectNetworkMode::Direct { bind } => Some(
                bind_stored(
                    self.endpoint.clone(),
                    bind,
                    self.invitation_ids.clone(),
                    self.push.clone(),
                    self.devices.clone(),
                    true,
                )
                .await
                .map_err(bind_error)?,
            ),
        };
        let mut store = self.store.take().expect("available Direct network store");
        let mode = request.mode;
        let endpoint = self.endpoint.clone();
        let saved = tokio::task::spawn_blocking(move || {
            let _lease = endpoint;
            let result = store.save(&Stored::new(mode));
            (result, store)
        })
        .await;
        match saved {
            Ok((Ok(()), store)) => self.store = Some(store),
            failure => {
                self.mark_unavailable();
                if let Some(active) = listener.take()
                    && let Ok(done) = active.stop(None).await
                {
                    report.merge(done);
                }
                let failure = if matches!(failure, Ok((Err(StoreError::Conflict), _))) {
                    error(
                        RpcErrorCode::Conflict,
                        "Direct network settings changed outside the runtime",
                    )
                } else {
                    error(
                        RpcErrorCode::Internal,
                        "Direct network policy could not be persisted",
                    )
                };
                return Err(failure);
            }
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
            bound: access.as_ref().map(DirectRuntimeAccess::local_addr),
            unavailable: false,
            ..current
        };
        self.last = Some(request);
        self.state.send_replace(State {
            snapshot: snapshot.clone(),
            access,
        });
        if drained {
            Ok(snapshot)
        } else {
            Err(error(
                RpcErrorCode::Internal,
                "Direct network listener could not finish shutdown",
            ))
        }
    }

    async fn remove(&self, key: [u8; 44]) -> io::Result<bool> {
        let access = self.state.borrow().access.clone();
        if let Some(access) = access {
            return access.revoke(&key).await;
        }
        let (endpoint, push) = (self.endpoint.clone(), self.push.clone());
        let devices = self.devices.clone();
        tokio::task::spawn_blocking(move || {
            let revoked = crate::server::revoke_stored_grant(endpoint.paths(), &key)?;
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

async fn bind_stored(
    endpoint: Arc<RuntimeEndpoint>,
    bind: SocketAddr,
    invitation_ids: Arc<AtomicU64>,
    push: Option<PushService>,
    devices: LocalDeviceRegistry,
    managed: bool,
) -> io::Result<DirectEndpoint> {
    let loading = endpoint.clone();
    let identity = tokio::task::spawn_blocking(move || {
        crate::direct_identity::load_or_create(loading.paths().directory())
    })
    .await
    .map_err(io::Error::other)??;
    DirectEndpoint::bind(
        endpoint,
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
async fn open_push(endpoint: &Arc<RuntimeEndpoint>) -> Option<PushService> {
    let loading = endpoint.clone();
    tokio::task::spawn_blocking(move || {
        let paths = loading.paths();
        let workspace = paths
            .workspace()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        PushService::open(
            &paths.directory().join("push.json"),
            paths.runtime_id().to_owned(),
            workspace,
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
        DirectNetworkMode::Off => true,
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
    fn the_network_file_holds_the_catalog_runtime_network_choice() {
        let bind: SocketAddr = "192.168.1.20:4500".parse().unwrap();
        for (mode, stored) in [
            (DirectNetworkMode::Off, json!({"runtimeNetwork": "off"})),
            (
                DirectNetworkMode::Direct { bind },
                json!({"runtimeNetwork": "sameNetwork", "directBind": "192.168.1.20:4500"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(Stored::new(mode)).unwrap(), stored);
            let read: Stored = serde_json::from_value(stored).unwrap();
            assert_eq!(read.mode(), Some(mode));
        }
        // Cate Connect has no native relay; mismatched pairs and the old
        // shape are not admitted (clean cut).
        for stored in [
            json!({"runtimeNetwork": "cateConnect"}),
            json!({"runtimeNetwork": "sameNetwork"}),
            json!({"runtimeNetwork": "off", "directBind": "192.168.1.20:4500"}),
            json!({"runtimeNetwork": "lan"}),
        ] {
            let read: Stored = serde_json::from_value(stored).unwrap();
            assert_eq!(read.mode(), None);
        }
        assert!(serde_json::from_value::<Stored>(json!({"version": 1, "mode": "off"})).is_err());
    }
}
