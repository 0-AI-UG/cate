use crate::DocumentTransportError;
use cate_foundation::{InstalledEngine, InstalledEngineUse};
use cate_protocol::{BuildInfo, PROTOCOL_NAME, VersionInfo, verify_engine_metadata};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

pub const MAX_ENGINE_VERIFICATIONS: usize = 4;

/// One application-owned admission budget, shared across workspace opens.
/// Construction starts no work. Cancellation releases a waiting caller, while
/// admitted workers retain their permit and exact probe until cleanup finishes.
#[derive(Clone)]
pub struct InstalledEngineVerifier {
    shared: Arc<Shared>,
}
struct State {
    closing: bool,
    active: usize,
}
struct Shared {
    slots: Arc<Semaphore>,
    state: Mutex<State>,
    idle: Notify,
}
impl Shared {
    fn state(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("engine verifier state poisoned"))
    }
}
struct Admitted {
    shared: Arc<Shared>,
    permit: Option<OwnedSemaphorePermit>,
}
impl Drop for Admitted {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            drop(self.permit.take());
            state.active -= 1;
            if state.active == 0 {
                self.shared.idle.notify_waiters();
            }
        }
    }
}
impl Default for InstalledEngineVerifier {
    fn default() -> Self {
        Self::new()
    }
}
impl InstalledEngineVerifier {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                slots: Arc::new(Semaphore::new(MAX_ENGINE_VERIFICATIONS)),
                state: Mutex::new(State {
                    closing: false,
                    active: 0,
                }),
                idle: Notify::new(),
            }),
        }
    }
    /// Capacity only; a closed verifier rejects work even with free slots.
    pub fn available_slots(&self) -> usize {
        self.shared.slots.available_permits()
    }
    /// Commit admission closure across all clones, including queued callers.
    /// Already admitted work retains ownership until actual cleanup.
    pub fn close(&self) -> io::Result<()> {
        let mut state = self.shared.state()?;
        state.closing = true;
        self.shared.slots.close();
        Ok(())
    }
    /// Close admission and return WouldBlock until admitted work has ended.
    pub fn try_drain(&self) -> io::Result<()> {
        self.close()?;
        if self.shared.state()?.active != 0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "engine verification is still active",
            ));
        }
        Ok(())
    }
    /// Close admission and wait. Cancellation drops only this wait; closure and
    /// worker ownership persist across retries.
    pub async fn drain(&self) -> io::Result<()> {
        self.close()?;
        loop {
            let idle = self.shared.idle.notified();
            if self.shared.state()?.active == 0 {
                return Ok(());
            }
            idle.await;
        }
    }
    pub async fn verify(
        &self,
        installed: &InstalledEngine,
    ) -> Result<PathBuf, DocumentTransportError> {
        Ok(self
            .verify_for_start(installed)
            .await?
            .executable()
            .to_owned())
    }

    pub(crate) async fn verify_for_start(
        &self,
        installed: &InstalledEngine,
    ) -> Result<InstalledEngineUse, DocumentTransportError> {
        let permit = self
            .shared
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| {
                io::Error::new(io::ErrorKind::BrokenPipe, "engine verification is closing")
            })?;
        let admitted = {
            let mut state = self.shared.state()?;
            if state.closing {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "engine verification is closing",
                )
                .into());
            }
            state.active += 1;
            Admitted {
                shared: self.shared.clone(),
                permit: Some(permit),
            }
        };
        let installed = installed.clone();
        tokio::task::spawn_blocking(move || {
            let _admitted = admitted;
            let release = installed.release().manifest();
            let expected = VersionInfo {
                product: release.version.clone(),
                compatibility: release.compatibility,
                protocol: PROTOCOL_NAME.to_owned(),
                build: Some(Box::new(BuildInfo {
                    id: Some(release.build.clone()),
                    target: release.target.clone(),
                })),
            };
            let lease = installed.acquire_use()?;
            verify_engine_metadata(&lease.version_output()?, &expected)?;
            installed.verified_executable()?;
            Ok(lease)
        })
        .await
        .map_err(io::Error::other)?
    }
}
