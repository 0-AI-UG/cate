use crate::RuntimeEndpoint;
use cate_foundation::{JsonStore, StoreError, device_id};
use cate_protocol::{ClientDeclaration, ClientFeature};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_DEVICES: usize = 128;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_WORKERS: usize = 8;

/// Identity and features of a workspace client after admission. Constructed
/// only by the server after validating the peer's authority for this endpoint.
#[derive(Debug, Clone)]
pub struct LocalClient {
    device_id: String,
    name: String,
    features: BTreeSet<ClientFeature>,
    endpoint: Weak<RuntimeEndpoint>,
    host_local: bool,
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
            endpoint: Arc::downgrade(endpoint),
            host_local: false,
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
    pub(crate) fn host_local(&self) -> bool {
        self.host_local
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    public_key: Vec<u8>,
    name: String,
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
                id == &device_id(&device.public_key)
                    && ClientDeclaration {
                        public_key: device.public_key.clone(),
                        name: device.name.clone(),
                        features: vec![],
                    }
                    .valid()
            })
    }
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
    _lease: Lease,
}
#[derive(Clone)]
pub struct LocalDeviceRegistry {
    state: Arc<Mutex<State>>,
    endpoint: Arc<RuntimeEndpoint>,
    workers: Arc<tokio::sync::Semaphore>,
    accepting: Arc<AtomicBool>,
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
        let state = tokio::task::spawn_blocking(move || {
            let mut store = JsonStore::new(
                &lease.0.paths().directory().join("devices.json"),
                MAX_BYTES,
                Stored::valid,
            )?;
            let stored = store.load_strict()?;
            Ok::<_, StoreError>(State {
                store,
                stored,
                blocked: false,
                _lease: lease,
            })
        })
        .await
        .map_err(|_| io::Error::other("device load worker failed"))??;
        Ok(LocalDeviceRegistry {
            state: Arc::new(Mutex::new(state)),
            endpoint: self,
            workers: Arc::new(tokio::sync::Semaphore::new(MAX_WORKERS)),
            accepting: Arc::new(AtomicBool::new(true)),
        })
    }
}
impl LocalDeviceRegistry {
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
        Arc::ptr_eq(&self.endpoint, endpoint)
    }
    /// Only the local server calls this after OS-user and compatibility checks.
    pub(crate) async fn admit(
        &self,
        declaration: ClientDeclaration,
    ) -> Result<LocalClient, StoreError> {
        if !declaration.valid() {
            return Err(StoreError::InvalidValue);
        }
        if !self.accepting.load(Ordering::Acquire) {
            return Err(
                io::Error::new(io::ErrorKind::BrokenPipe, "local device registry stopped").into(),
            );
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
            return Err(
                io::Error::new(io::ErrorKind::BrokenPipe, "local device registry stopped").into(),
            );
        }
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut state = state
                .lock()
                .map_err(|_| io::Error::other("device writer poisoned"))?;
            if state.blocked {
                return Err(StoreError::Conflict);
            }
            let result = (|| {
                if state.store.read_only()? != state.stored {
                    return Err(StoreError::Conflict);
                }
                let client = LocalClient {
                    host_local: true,
                    ..LocalClient::from_admitted_declaration(&state._lease.0, &declaration)
                };
                let id = &client.device_id;
                let device = Device {
                    public_key: declaration.public_key.clone(),
                    name: declaration.name.clone(),
                };
                let mut next = state.stored.clone().unwrap_or(Stored {
                    format: 1,
                    devices: BTreeMap::new(),
                });
                if next.devices.get(id) != Some(&device) {
                    if !next.devices.contains_key(id) && next.devices.len() >= MAX_DEVICES {
                        return Err(StoreError::TooLarge);
                    }
                    next.devices.insert(id.clone(), device);
                    state.store.save(&next)?;
                    state.stored = Some(next);
                }
                Ok(client)
            })();
            if result
                .as_ref()
                .is_err_and(|error| !matches!(error, StoreError::TooLarge))
            {
                state.blocked = true;
            }
            result
        })
        .await
        .map_err(|_| io::Error::other("device save worker failed"))?
    }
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
                    tasks.push(tokio::spawn(async move { registry.admit(ClientDeclaration {public_key:vec![key], name:format!("fixture-{key}"), features:vec![]}).await }));
                }
                while registry.workers.available_permits() != 0 { tokio::task::yield_now().await; }
                for task in tasks { task.abort(); assert!(task.await.unwrap_err().is_cancelled()); }
                assert_eq!(registry.workers.available_permits(), 0);
                assert!(matches!(registry.admit(ClientDeclaration {public_key:vec![99], name:"excess".into(), features:vec![]}).await,
                    Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock));
                let draining = registry.clone();
                let shutdown = tokio::spawn(async move {draining.shutdown().await});
                while registry.accepting.load(Ordering::Acquire) {tokio::task::yield_now().await;}
                assert!(!shutdown.is_finished(), "native work is still pending");
                release.send(()).unwrap(); holder.join().unwrap();
                shutdown.await.unwrap().unwrap();
                assert!(matches!(registry.admit(ClientDeclaration {public_key:vec![99], name:"stopped".into(), features:vec![]}).await,
                    Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe));
                let state = registry.state.lock().unwrap();
                assert_eq!(state.stored.as_ref().unwrap().devices.len(), 8);
            }).await.unwrap();
        });
    }
}
