use crate::RuntimeEndpoint;
use cate_foundation::{JsonStore, StoreError, device_id};
use cate_protocol::{
    ClientDeclaration, ClientFeature, pairing::format_direct_device_key,
    runtime_rpc::WorkspaceDevice,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;

const MAX_DEVICES: usize = 256;
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// File transfers connect too, so a device's time is not saved each time.
const SEEN_INTERVAL_MS: u64 = 60_000;
const MAX_WORKERS: usize = 8;

/// Identity and features of a workspace client after admission. Constructed
/// only by the server after validating the peer's authority for this endpoint.
#[derive(Debug, Clone)]
pub struct LocalClient {
    device_id: String,
    name: String,
    features: BTreeSet<ClientFeature>,
    kind: cate_protocol::DeviceKind,
    endpoint: Weak<RuntimeEndpoint>,
    host_local: bool,
    /// How often this device had been removed when it was admitted.
    removals: u64,
}
impl LocalClient {
    pub(crate) fn from_admitted_declaration(
        endpoint: &Arc<RuntimeEndpoint>,
        declaration: &ClientDeclaration,
    ) -> Self {
        Self {
            device_id: device_id(&declaration.public_key),
            name: declaration.name.clone(),
            features: declaration.supported_features(),
            kind: declaration.kind,
            endpoint: Arc::downgrade(endpoint),
            host_local: false,
            removals: 0,
        }
    }
    pub(crate) fn belongs_to(&self, endpoint: &Arc<RuntimeEndpoint>) -> bool {
        self.endpoint
            .upgrade()
            .is_some_and(|owned| Arc::ptr_eq(&owned, endpoint))
    }
    pub fn device_id(&self) -> &str {
        &self.device_id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn features(&self) -> &BTreeSet<ClientFeature> {
        &self.features
    }
    /// How other viewers are told who holds a terminal.
    pub(crate) fn holder(&self) -> cate_protocol::screen_rpc::Holder {
        cate_protocol::screen_rpc::Holder {
            name: self.name.clone(),
            kind: self.kind,
        }
    }
    pub(crate) fn host_local(&self) -> bool {
        self.host_local
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    public_key: Vec<u8>,
    /// Empty for a paired device that has not connected yet.
    name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    paired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_seen_ms: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    devices: BTreeMap<String, Device>,
}
impl Stored {
    fn valid(&self) -> bool {
        self.format == 1
            && self.devices.len() <= MAX_DEVICES
            && self.devices.iter().all(|(id, device)| {
                let unnamed = device.paired && device.name.is_empty();
                id == &device_id(&device.public_key)
                    && ClientDeclaration {
                        kind: Default::default(),
                        public_key: device.public_key.clone(),
                        name: if unnamed {
                            "-".into()
                        } else {
                            device.name.clone()
                        },
                        features: vec![],
                    }
                    .valid()
            })
    }

    fn list(&self, host_key: Option<[u8; 44]>) -> Vec<WorkspaceDevice> {
        self.devices
            .values()
            .filter_map(|device| {
                let key = device.public_key.as_slice().try_into().ok()?;
                if host_key.as_ref() == Some(key) {
                    return None;
                }
                Some(WorkspaceDevice {
                    device_key: format_direct_device_key(key)?,
                    name: device.name.clone(),
                    paired: device.paired,
                    last_seen_ms: device.last_seen_ms,
                })
            })
            .collect()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}
struct Lease(Arc<RuntimeEndpoint>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.devices_owned.store(false, Ordering::Release);
    }
}
struct State {
    store: JsonStore<Stored>,
    stored: Option<Stored>,
    blocked: bool,
    /// The runtime's own key, which its admin commands connect with.
    host_key: Option<[u8; 44]>,
    listed: watch::Sender<Arc<Vec<WorkspaceDevice>>>,
    /// How often each device was removed; a change ends its connections.
    removals: watch::Sender<BTreeMap<String, u64>>,
    /// Keeps the single writer's claim while any view of it lives.
    _lease: Box<dyn std::any::Any + Send>,
}
impl State {
    /// Saves what `edit` makes of the records, if anything changed.
    fn update<T>(
        &mut self,
        edit: impl FnOnce(&mut BTreeMap<String, Device>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if self.blocked {
            return Err(StoreError::Conflict);
        }
        let result = (|| {
            if self.store.read_only()? != self.stored {
                return Err(StoreError::Conflict);
            }
            let mut next = self.stored.clone().unwrap_or(Stored {
                format: 1,
                devices: BTreeMap::new(),
            });
            let output = edit(&mut next.devices)?;
            if next.devices.len() > MAX_DEVICES {
                return Err(StoreError::TooLarge);
            }
            let unchanged = match &self.stored {
                Some(stored) => *stored == next,
                None => next.devices.is_empty(),
            };
            if !unchanged {
                self.store.save(&next)?;
                self.stored = Some(next);
                self.publish();
            }
            Ok(output)
        })();
        if result
            .as_ref()
            .is_err_and(|error| !matches!(error, StoreError::TooLarge))
        {
            self.blocked = true;
        }
        result
    }

    /// A known device is marked seen under the name it gives now.
    fn connected(&mut self, declaration: &ClientDeclaration) -> Result<(), StoreError> {
        let id = device_id(&declaration.public_key);
        let now = now_ms();
        self.update(|devices| {
            let device = devices.entry(id.clone()).or_insert_with(|| Device {
                public_key: declaration.public_key.clone(),
                name: String::new(),
                paired: false,
                last_seen_ms: Some(now),
            });
            device.name.clone_from(&declaration.name);
            Ok(())
        })?;
        self.mark_seen(&id, now);
        Ok(())
    }

    /// Only the list shows the time, so a failed save refuses no one.
    fn mark_seen(&mut self, id: &str, now: u64) {
        let Some(mut next) = self.stored.clone() else {
            return;
        };
        let Some(device) = next.devices.get_mut(id) else {
            return;
        };
        if device
            .last_seen_ms
            .is_some_and(|seen| (seen..seen.saturating_add(SEEN_INTERVAL_MS)).contains(&now))
        {
            return;
        }
        device.last_seen_ms = Some(now);
        if self.store.save(&next).is_ok() {
            self.stored = Some(next);
            self.publish();
        } else if let Ok(stored) = self.store.load_strict() {
            self.stored = stored;
        }
    }

    fn publish(&self) {
        let listed = self
            .stored
            .as_ref()
            .map(|stored| stored.list(self.host_key));
        self.listed
            .send_replace(Arc::new(listed.unwrap_or_default()));
    }
}
#[derive(Clone)]
pub struct LocalDeviceRegistry {
    state: Arc<Mutex<State>>,
    /// The workspace whose local clients it admits; none for the machine's.
    endpoint: Option<Arc<RuntimeEndpoint>>,
    workers: Arc<tokio::sync::Semaphore>,
    accepting: Arc<AtomicBool>,
    listed: watch::Receiver<Arc<Vec<WorkspaceDevice>>>,
    removals: watch::Receiver<BTreeMap<String, u64>>,
}
impl RuntimeEndpoint {
    /// Claim the single local-device writer. Invalid security evidence remains
    /// in place and fails startup; it is never quarantined into a fresh default.
    pub async fn open_local_devices(self: Arc<Self>) -> Result<LocalDeviceRegistry, StoreError> {
        self.devices_owned
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "local device registry is already owned",
                )
            })?;
        let lease = Lease(self.clone());
        let directory = self.paths().directory().to_owned();
        let mut registry = LocalDeviceRegistry::open(directory, Box::new(lease)).await?;
        registry.endpoint = Some(self);
        Ok(registry)
    }
}
impl LocalDeviceRegistry {
    pub(crate) async fn open(
        directory: std::path::PathBuf,
        lease: Box<dyn std::any::Any + Send>,
    ) -> Result<Self, StoreError> {
        let state = tokio::task::spawn_blocking(move || {
            let mut store =
                JsonStore::new(&directory.join("devices.json"), MAX_BYTES, Stored::valid)?;
            let stored = store.load_strict()?;
            let host_key = crate::read_direct_host_key(&directory).ok();
            let state = State {
                store,
                stored,
                blocked: false,
                host_key,
                listed: watch::Sender::default(),
                removals: watch::Sender::default(),
                _lease: lease,
            };
            state.publish();
            Ok::<_, StoreError>(state)
        })
        .await
        .map_err(|_| io::Error::other("device load worker failed"))??;
        Ok(LocalDeviceRegistry {
            listed: state.listed.subscribe(),
            removals: state.removals.subscribe(),
            state: Arc::new(Mutex::new(state)),
            endpoint: None,
            workers: Arc::new(tokio::sync::Semaphore::new(MAX_WORKERS)),
            accepting: Arc::new(AtomicBool::new(true)),
        })
    }

    /// The same records, admitting the local clients of one workspace. It
    /// stops on its own.
    pub(crate) fn for_workspace(&self, endpoint: Arc<RuntimeEndpoint>) -> Self {
        Self {
            endpoint: Some(endpoint),
            workers: Arc::new(tokio::sync::Semaphore::new(MAX_WORKERS)),
            accepting: Arc::new(AtomicBool::new(true)),
            ..self.clone()
        }
    }

    /// Stop submitting admissions and wait for every submitted native job,
    /// including work whose asynchronous waiter was cancelled. Existing handles
    /// remain stopped; drop them before claiming a new owner.
    pub async fn shutdown(&self) -> Result<(), StoreError> {
        self.accepting.store(false, Ordering::Release);
        let _idle = self
            .workers
            .clone()
            .acquire_many_owned(MAX_WORKERS as u32)
            .await
            .map_err(|_| io::Error::other("device worker permits closed"))?;
        Ok(())
    }

    pub(crate) fn belongs_to(&self, endpoint: &Arc<RuntimeEndpoint>) -> bool {
        self.endpoint
            .as_ref()
            .is_some_and(|owned| Arc::ptr_eq(owned, endpoint))
    }
    /// Every device that has opened this workspace, or paired to.
    pub(crate) fn list(&self) -> Arc<Vec<WorkspaceDevice>> {
        self.listed.borrow().clone()
    }

    /// Waits until the device behind this local connection is removed.
    pub(crate) async fn removed(&self, client: &LocalClient) {
        let mut removals = self.removals.clone();
        let removed = removals.wait_for(|removals| {
            removals.get(&client.device_id).copied().unwrap_or(0) != client.removals
        });
        if removed.await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Only the local server calls this after OS-user and compatibility checks.
    pub(crate) async fn admit(
        &self,
        declaration: ClientDeclaration,
    ) -> Result<LocalClient, StoreError> {
        let endpoint = self.endpoint.clone().ok_or(StoreError::InvalidValue)?;
        self.submit(declaration, move |state, declaration| {
            state.connected(&declaration)?;
            let client = LocalClient::from_admitted_declaration(&endpoint, &declaration);
            let removals = state.removals.borrow().get(&client.device_id).copied();
            Ok(LocalClient {
                host_local: true,
                removals: removals.unwrap_or(0),
                ..client
            })
        })
        .await
    }

    /// Records a connection its network grant already admitted.
    pub(crate) async fn seen(&self, declaration: ClientDeclaration) -> Result<(), StoreError> {
        self.submit(declaration, |state, declaration| {
            state.connected(&declaration)
        })
        .await
    }

    async fn submit<T: Send + 'static>(
        &self,
        declaration: ClientDeclaration,
        work: impl FnOnce(&mut State, ClientDeclaration) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        if !declaration.valid() {
            return Err(StoreError::InvalidValue);
        }
        let stopped = || io::Error::new(io::ErrorKind::BrokenPipe, "local device registry stopped");
        if !self.accepting.load(Ordering::Acquire) {
            return Err(stopped().into());
        }
        let permit = self.workers.clone().try_acquire_owned().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "local admission I/O capacity reached",
            )
        })?;
        // Close the race with shutdown acquiring all permits after the first
        // check. No job can start after shutdown has finished its drain.
        if !self.accepting.load(Ordering::Acquire) {
            return Err(stopped().into());
        }
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(&mut *lock(&state)?, declaration)
        })
        .await
        .map_err(|_| io::Error::other("device save worker failed"))?
    }

    /// Keeps the runtime's own key out of the list. Blocking.
    pub(crate) fn hide_host(&self, key: [u8; 44]) -> Result<(), StoreError> {
        let mut state = lock(&self.state)?;
        state.host_key = Some(key);
        state.publish();
        Ok(())
    }

    /// Records devices that hold a network grant. Blocking; the grant's own
    /// worker calls it.
    pub(crate) fn paired<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a [u8; 44]>,
    ) -> Result<(), StoreError> {
        lock(&self.state)?.update(|devices| {
            for key in keys {
                devices
                    .entry(device_id(key))
                    .or_insert_with(|| Device {
                        public_key: key.to_vec(),
                        name: String::new(),
                        paired: false,
                        last_seen_ms: None,
                    })
                    .paired = true;
            }
            Ok(())
        })
    }

    /// Removes the device's record and ends its local connections. One that
    /// joined as the machine's user comes back when it connects again.
    /// Blocking, as `paired`.
    pub(crate) fn forget(&self, key: &[u8; 44]) -> Result<bool, StoreError> {
        let id = device_id(key);
        let mut state = lock(&self.state)?;
        let known = state.update(|devices| Ok(devices.remove(&id).is_some()))?;
        if known {
            state
                .removals
                .send_modify(|removals| *removals.entry(id).or_default() += 1);
        }
        Ok(known)
    }
}

fn lock(state: &Mutex<State>) -> io::Result<std::sync::MutexGuard<'_, State>> {
    state
        .lock()
        .map_err(|_| io::Error::other("device writer poisoned"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, path::Path, time::Duration};

    #[test]
    fn cancelled_admission_waiters_cannot_enqueue_unbounded_native_writers() {
        tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("project"); fs::create_dir(&root).unwrap();
                let endpoint = Arc::new(crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap().acquire_local_endpoint().unwrap());
                let registry = endpoint.open_local_devices().await.unwrap();
                let state = registry.state.clone();
                let (ready, waiting) = tokio::sync::oneshot::channel();
                let (release, released) = std::sync::mpsc::channel();
                // Hold the real writer's mutex on another thread so submitted
                // native jobs remain pending while their async waiters cancel.
                let holder = std::thread::spawn(move || {
                    let _guard = state.lock().unwrap();
                    ready.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(10)).unwrap();
                });
                waiting.await.unwrap();
                let mut tasks = Vec::new();
                for key in 0..8 {
                    let registry = registry.clone();
                    tasks.push(tokio::spawn(async move { registry.admit(ClientDeclaration { kind: Default::default(),public_key:vec![key], name:format!("fixture-{key}"), features:vec![]}).await }));
                }
                while registry.workers.available_permits() != 0 { tokio::task::yield_now().await; }
                for task in tasks { task.abort(); assert!(task.await.unwrap_err().is_cancelled()); }
                assert_eq!(registry.workers.available_permits(), 0);
                assert!(matches!(registry.admit(ClientDeclaration { kind: Default::default(),public_key:vec![99], name:"excess".into(), features:vec![]}).await,
                    Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock));
                let draining = registry.clone();
                let shutdown = tokio::spawn(async move {draining.shutdown().await});
                while registry.accepting.load(Ordering::Acquire) {tokio::task::yield_now().await;}
                assert!(!shutdown.is_finished(), "native work is still pending");
                release.send(()).unwrap(); holder.join().unwrap();
                shutdown.await.unwrap().unwrap();
                assert!(matches!(registry.admit(ClientDeclaration { kind: Default::default(),public_key:vec![99], name:"stopped".into(), features:vec![]}).await,
                    Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe));
                let state = registry.state.lock().unwrap();
                assert_eq!(state.stored.as_ref().unwrap().devices.len(), 8);
            }).await.unwrap();
        });
    }

    #[tokio::test]
    async fn earlier_records_load_and_an_unsaved_time_refuses_no_one() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let mut key = [5; 44];
        key[..12].copy_from_slice(&[
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 3, 33, 0,
        ]);
        let declaration = ClientDeclaration {
            kind: Default::default(),
            public_key: key.to_vec(),
            name: "Laptop".into(),
            features: vec![],
        };
        let directory = endpoint.paths().directory().to_owned();
        let record = directory.join("devices.json");
        let registry = endpoint.clone().open_local_devices().await.unwrap();
        registry.admit(declaration.clone()).await.unwrap();
        drop(registry);
        // What earlier versions stored.
        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        let device = stored["devices"][device_id(&key)].as_object_mut().unwrap();
        device.remove("last_seen_ms").unwrap();
        assert_eq!(device.len(), 2);
        fs::write(&record, serde_json::to_vec(&stored).unwrap()).unwrap();

        let registry = endpoint.open_local_devices().await.unwrap();
        let listed = registry.list();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].paired, listed[0].last_seen_ms), (false, None));

        // A locked file stands for a full disk: it reads, and no save replaces it.
        #[cfg(target_os = "macos")]
        {
            let lock = |flag| {
                let status = std::process::Command::new("/usr/bin/chflags")
                    .arg(flag)
                    .arg(&record)
                    .status();
                assert!(status.unwrap().success());
            };
            lock("uchg");
            let admitted = registry.admit(declaration.clone()).await;
            lock("nouchg");
            admitted.unwrap();
            assert_eq!(registry.list()[0].last_seen_ms, None);
        }
        registry.admit(declaration).await.unwrap();
        assert!(registry.list()[0].last_seen_ms.is_some());
        assert!(registry.forget(&key).unwrap());
        assert!(registry.list().is_empty());
    }
}
