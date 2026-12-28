use cate_foundation::paths::WorkspacePaths;
use cate_transport::LocalLaunchSlot;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

pub const MAX_LOCAL_RUNTIME_JOBS: usize = 128;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RuntimeJobId(u64);
#[derive(Debug)]
pub enum RuntimeJobEvent {
    Exited {
        job: RuntimeJobId,
        endpoint: PathBuf,
        pid: u32,
        status: ExitStatus,
    },
    WaitFailed {
        job: RuntimeJobId,
        error: io::Error,
    },
}
struct Entry {
    endpoint: PathBuf,
    child: Option<Child>,
    active: bool,
    reported: bool,
}
struct State {
    next: u64,
    closing: bool,
    entries: BTreeMap<RuntimeJobId, Entry>,
    next_poll: Option<tokio::time::Instant>,
}
struct Shared {
    state: Mutex<State>,
    changed: Notify,
}
impl Shared {
    fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| io::Error::other("runtime job registry poisoned"))
    }
}

/// Application-owned candidate registry, independent of document connections.
/// Drive `step` in the application loop (or call nonblocking `reap` explicitly).
/// No worker/task is spawned and no live runtime is killed by this owner.
/// Keep it alive after workspace/startup handles close. Final process-exit
/// composition uses `handoff`; dropping live children is not a reaping strategy.
pub struct LocalRuntimeJobs {
    shared: Arc<Shared>,
}
impl Default for LocalRuntimeJobs {
    fn default() -> Self {
        Self::new()
    }
}
impl LocalRuntimeJobs {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    next: 0,
                    closing: false,
                    entries: BTreeMap::new(),
                    next_poll: None,
                }),
                changed: Notify::new(),
            }),
        }
    }
    pub fn tracked_jobs(&self) -> io::Result<usize> {
        Ok(self.shared.lock()?.entries.len())
    }
    pub fn candidate_pid(&self, id: RuntimeJobId) -> io::Result<Option<u32>> {
        Ok(self
            .shared
            .lock()?
            .entries
            .get(&id)
            .and_then(|entry| entry.child.as_ref().map(Child::id)))
    }
    pub fn reserve(&self, paths: &WorkspacePaths) -> io::Result<RuntimeJob> {
        self.reserve_endpoint(paths.socket())
    }
    /// A job for the runtime that will serve `endpoint`.
    pub(crate) fn reserve_endpoint(&self, endpoint: PathBuf) -> io::Result<RuntimeJob> {
        let mut state = self.shared.lock()?;
        if state.closing {
            return Err(closing());
        }
        if state.entries.len() >= MAX_LOCAL_RUNTIME_JOBS {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "runtime job capacity reached",
            ));
        }
        state.next = state
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("runtime job IDs exhausted"))?;
        let id = RuntimeJobId(state.next);
        state.entries.insert(
            id,
            Entry {
                endpoint,
                child: None,
                active: true,
                reported: false,
            },
        );
        drop(state);
        self.shared.changed.notify_one();
        Ok(RuntimeJob {
            shared: self.shared.clone(),
            id,
        })
    }
    /// Poll every exact owned child without blocking on process exit. Errors are
    /// reported per job while other children still get reaped. An active slot
    /// keeps its cached Child/status so startup cannot blindly respawn a loser.
    pub fn reap(&self) -> io::Result<Vec<RuntimeJobEvent>> {
        let mut state = self.shared.lock()?;
        let mut events = Vec::new();
        for (id, entry) in &mut state.entries {
            if entry.reported {
                continue;
            }
            let Some(child) = &mut entry.child else {
                continue;
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    entry.reported = true;
                    events.push(RuntimeJobEvent::Exited {
                        job: *id,
                        endpoint: entry.endpoint.clone(),
                        pid: child.id(),
                        status,
                    });
                }
                Ok(None) => {}
                Err(error) => events.push(RuntimeJobEvent::WaitFailed { job: *id, error }),
            }
        }
        state
            .entries
            .retain(|_, entry| entry.active || (entry.child.is_some() && !entry.reported));
        state.next_poll = state
            .entries
            .values()
            .any(|entry| entry.child.is_some() && !entry.reported)
            .then(|| tokio::time::Instant::now() + Duration::from_millis(250));
        Ok(events)
    }
    /// Cancellation only drops this wait, never an owned candidate. Poll at most
    /// periodically while unreported candidates exist; changes can wake early.
    /// The stored deadline survives cancellation. Idle owners sleep on changes
    /// rather than dedicating a blocking thread to each runtime.
    pub async fn step(&self) -> io::Result<Vec<RuntimeJobEvent>> {
        let changed = self.shared.changed.notified();
        let next = {
            let mut state = self.shared.lock()?;
            if state
                .entries
                .values()
                .any(|entry| entry.child.is_some() && !entry.reported)
            {
                Some(*state.next_poll.get_or_insert_with(|| {
                    tokio::time::Instant::now() + Duration::from_millis(250)
                }))
            } else {
                state.next_poll = None;
                None
            }
        };
        if let Some(next) = next {
            tokio::select! { () = changed => {}, () = tokio::time::sleep_until(next) => {} }
        } else {
            changed.await;
        }
        self.reap()
    }
    /// Freeze admission without transferring or dropping any candidate handle.
    pub fn close(&self) -> io::Result<()> {
        self.shared.lock()?.closing = true;
        self.shared.changed.notify_one();
        Ok(())
    }
    /// Freeze new reservations/spawns. Cancel/drop active startup handles first.
    /// Return remaining candidate ownership explicitly for another reaper or
    /// immediate application process exit; this is not runtime stop. Call `reap`
    /// first to observe exits; returned handles can also contain unobserved exits.
    pub fn handoff(&self) -> io::Result<Vec<Child>> {
        self.close()?;
        let mut state = self.shared.lock()?;
        if state.entries.values().any(|entry| entry.active) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "runtime startup jobs are still active",
            ));
        }
        state.next_poll = None;
        Ok(std::mem::take(&mut state.entries)
            .into_values()
            .filter_map(|entry| entry.child)
            .collect())
    }
}
/// Unique startup lease. Dropping it releases only the reservation: the registry
/// retains an actual child until reaped. It is deliberately not cloneable.
pub struct RuntimeJob {
    shared: Arc<Shared>,
    id: RuntimeJobId,
}
impl RuntimeJob {
    pub fn id(&self) -> RuntimeJobId {
        self.id
    }
    pub fn pid(&self) -> io::Result<Option<u32>> {
        Ok(self
            .shared
            .lock()?
            .entries
            .get(&self.id)
            .and_then(|entry| entry.child.as_ref().map(Child::id)))
    }
    /// The job starts what serves `endpoint` from now on.
    pub(crate) fn retarget(&self, endpoint: PathBuf) -> io::Result<()> {
        self.with_entry(|entry| {
            entry.endpoint = endpoint;
            Ok(())
        })
    }
    fn with_entry<T>(&self, operation: impl FnOnce(&mut Entry) -> io::Result<T>) -> io::Result<T> {
        let mut state = self.shared.lock()?;
        if state.closing {
            return Err(closing());
        }
        let entry = state
            .entries
            .get_mut(&self.id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "runtime job retired"))?;
        operation(entry)
    }
}
impl LocalLaunchSlot for RuntimeJob {
    fn check_endpoint(&self, endpoint: &Path) -> io::Result<()> {
        self.with_entry(|entry| {
            if entry.endpoint != endpoint {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "runtime job belongs to another endpoint",
                ));
            }
            Ok(())
        })
    }
    fn has_candidate(&self) -> io::Result<bool> {
        self.with_entry(|entry| Ok(entry.child.is_some()))
    }
    fn spawn_candidate(&mut self, command: &mut Command) -> io::Result<()> {
        self.with_entry(|entry| {
            if entry.child.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "startup already owns a candidate",
                ));
            }
            entry.child = Some(command.spawn()?);
            Ok(())
        })?;
        self.shared.changed.notify_one();
        Ok(())
    }
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.with_entry(|entry| {
            entry
                .child
                .as_mut()
                .map(Child::try_wait)
                .transpose()
                .map(Option::flatten)
        })
    }
}
impl Drop for RuntimeJob {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            if let Some(entry) = state.entries.get_mut(&self.id) {
                entry.active = false;
            }
            state
                .entries
                .retain(|_, entry| entry.active || (entry.child.is_some() && !entry.reported));
            drop(state);
            self.shared.changed.notify_one();
        }
    }
}
fn closing() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "runtime job registry is closing")
}
