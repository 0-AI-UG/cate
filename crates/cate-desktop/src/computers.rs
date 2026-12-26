//! The computers of this device: the list in `cate-client` kept in its
//! document, and a connection to each computer that follows its workspaces
//! while it is wanted. Nothing here starts a daemon.
use crate::{
    NetworkWorkspaceEndpoint,
    this_machine::{MachineControl, MachineRoute},
};
use cate_client::{
    ComputerState, ComputerTarget, Computers, ComputersFile, ListedWorkspace, computer_of,
    id_on_computer, workspace_id_on,
};
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock, retry_file_lock};
use cate_protocol::{
    ClientDeclaration, runtime_rpc,
    workspaces_rpc::{self as rpc, WorkspaceRefusal},
};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
};

const FILE: &str = "computers.json";
const LOCK: &str = "computers.lock";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const LOCK_WAIT: Duration = Duration::from_millis(250);
/// The longest wait between two dials of a computer that does not answer.
const MAX_REDIAL: Duration = Duration::from_secs(8);

/// How to reach the daemon of a computer.
#[derive(Clone)]
pub struct ComputerRoute(Route);

#[derive(Clone)]
enum Route {
    Machine(Arc<MachineRoute>),
    Direct(NetworkWorkspaceEndpoint),
}

impl ComputerRoute {
    /// This computer's daemon, on its socket.
    pub fn local(socket: PathBuf) -> Self {
        Self(Route::Machine(Arc::new(MachineRoute::Local(socket))))
    }

    /// A paired computer; the endpoint names no workspace.
    pub fn direct(endpoint: NetworkWorkspaceEndpoint) -> Self {
        Self(Route::Direct(endpoint))
    }

    /// A computer over SSH or WSL, through its bridge.
    pub(crate) fn machine(route: MachineRoute) -> Self {
        Self(Route::Machine(Arc::new(route)))
    }

    async fn connect(&self, declaration: ClientDeclaration) -> io::Result<MachineControl> {
        match &self.0 {
            Route::Machine(route) => Box::pin(route.connect(declaration)).await,
            Route::Direct(endpoint) => Box::pin(endpoint.computer(declaration)).await,
        }
    }
}

struct Follower {
    route: ComputerRoute,
    wake: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    list: Mutex<Computers>,
    followers: Mutex<BTreeMap<String, Follower>>,
    changed: watch::Sender<u64>,
    directory: PathBuf,
    declaration: ClientDeclaration,
    /// One write at a time, in the order of the changes.
    writing: tokio::sync::Mutex<()>,
}

/// The computers this device knows. Clones reach the same list.
#[derive(Clone)]
pub struct ComputerList(Arc<Shared>);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store(directory: &std::path::Path) -> io::Result<JsonStore<ComputersFile>> {
    JsonStore::new(&directory.join(FILE), MAX_BYTES, ComputersFile::valid).map_err(io::Error::other)
}

impl ComputerList {
    /// Reads the list kept in the device directory.
    pub async fn open(directory: PathBuf, declaration: ClientDeclaration) -> io::Result<Self> {
        let read = directory.clone();
        let file = tokio::task::spawn_blocking(move || {
            cate_foundation::prepare_private_directory(&read)?;
            let _lease = lease(&read)?;
            store(&read)?.load_strict().map_err(io::Error::other)
        })
        .await
        .map_err(io::Error::other)??;
        Ok(Self(Arc::new(Shared {
            list: Mutex::new(Computers::new(file.unwrap_or_default(), true)),
            followers: Mutex::default(),
            changed: watch::channel(0).0,
            directory,
            declaration,
            writing: tokio::sync::Mutex::new(()),
        })))
    }

    /// Counts every change of what the list shows.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.changed.subscribe()
    }

    pub fn read<T>(&self, read: impl FnOnce(&Computers) -> T) -> T {
        read(&locked(&self.0.list))
    }

    fn publish(&self) {
        self.0.changed.send_modify(|revision| *revision += 1);
    }

    /// Changes the list and writes what has to stay.
    pub async fn edit<T>(&self, edit: impl FnOnce(&mut Computers) -> T) -> io::Result<T> {
        let _order = self.0.writing.lock().await;
        let (result, written) = {
            let mut list = locked(&self.0.list);
            let result = edit(&mut list);
            (result, list.take_changed())
        };
        self.publish();
        if let Some(file) = written {
            let directory = self.0.directory.clone();
            tokio::task::spawn_blocking(move || {
                let _lease = lease(&directory)?;
                let mut store = store(&directory)?;
                store.load_strict().map_err(io::Error::other)?;
                store.save(&file).map_err(io::Error::other)
            })
            .await
            .map_err(io::Error::other)??;
        }
        Ok(result)
    }

    /// Adds a computer and returns its key.
    pub async fn add(&self, target: ComputerTarget) -> io::Result<String> {
        self.edit(|list| list.add(target)).await
    }

    /// Leaves the computer and drops it. Its workspaces stay on it.
    pub async fn forget(&self, key: &str) -> io::Result<bool> {
        locked(&self.0.followers).remove(key);
        self.edit(|list| list.forget(key)).await
    }

    /// Keeps the list of the computer `key` current over `route`. A computer
    /// followed already dials again at once, over the new way when it changed.
    pub fn follow(&self, key: &str, route: ComputerRoute) {
        let mut followers = locked(&self.0.followers);
        let wake = Arc::new(Notify::new());
        let list = Arc::downgrade(&self.0);
        let task = tokio::spawn(follow(
            list,
            key.to_owned(),
            route.clone(),
            Arc::clone(&wake),
        ));
        followers.insert(key.to_owned(), Follower { route, wake, task });
    }

    /// Dials a computer that is waiting to redial.
    pub fn wake(&self, key: &str) {
        if let Some(follower) = locked(&self.0.followers).get(key) {
            follower.wake.notify_one();
        }
    }

    pub fn followed(&self, key: &str) -> bool {
        locked(&self.0.followers).contains_key(key)
    }

    fn route(&self, key: &str) -> io::Result<ComputerRoute> {
        let list = locked(&self.0.list);
        let followers = locked(&self.0.followers);
        followers
            .get(key)
            .filter(|_| list.computer(key).is_some_and(|computer| computer.live))
            .map(|follower| follower.route.clone())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    "The computer is not connected.",
                )
            })
    }

    async fn call<M: cate_protocol::RpcMethod>(
        &self,
        key: &str,
        params: &M::Params,
    ) -> io::Result<M::Output> {
        let route = self.route(key)?;
        let mut machine = route.connect(self.0.declaration.clone()).await?;
        let output = machine.call::<M>(params).await;
        machine.leave().await;
        output
    }

    /// Makes a folder of a computer a workspace there and returns its id here,
    /// or why the computer does not take it.
    pub async fn add_folder(
        &self,
        key: &str,
        root: &str,
    ) -> io::Result<Result<String, WorkspaceRefusal>> {
        let added = self
            .call::<rpc::Add>(key, &rpc::AddWorkspace { root: root.into() })
            .await?;
        self.wake(key);
        Ok(match added {
            rpc::AddOutcome::Added { id } => Ok(workspace_id_on(key, &id)),
            rpc::AddOutcome::Refused { refusal } => Err(refusal),
        })
    }

    /// Renames it for everyone, only while its computer is connected.
    pub async fn rename(&self, workspace: &str, name: &str) -> io::Result<()> {
        let params = rpc::RenameWorkspace {
            id: id_on_computer(workspace).into(),
            name: name.into(),
        };
        self.call::<rpc::Rename>(computer_of(workspace), &params)
            .await
    }

    /// Closes it for everyone and takes it off its computer's list; its files
    /// stay.
    pub async fn remove(&self, workspace: &str) -> io::Result<()> {
        let params = rpc::RemoveWorkspace {
            id: id_on_computer(workspace).into(),
            stop: true,
        };
        self.call::<rpc::Remove>(computer_of(workspace), &params)
            .await
    }

    /// Closes it on its computer for everyone.
    pub async fn stop(&self, workspace: &str) -> io::Result<()> {
        let params = rpc::CloseWorkspace {
            id: id_on_computer(workspace).into(),
        };
        self.call::<rpc::Close>(computer_of(workspace), &params)
            .await
    }

    /// What leaving it would do for this device.
    pub async fn when_left(&self, workspace: &str) -> io::Result<runtime_rpc::LeaveOutcome> {
        let params = rpc::LeaveQuery {
            id: Some(id_on_computer(workspace).into()),
        };
        self.call::<rpc::WhenLeft>(computer_of(workspace), &params)
            .await
    }

    /// The rows of every computer, in sidebar order.
    pub fn entries(&self) -> Vec<ListedWorkspace> {
        self.read(Computers::entries)
    }
}

fn lease(directory: &std::path::Path) -> io::Result<PrivateFileLock> {
    retry_file_lock(LOCK_WAIT, || {
        PrivateFileLock::try_acquire(&directory.join(LOCK), FileLockMode::Exclusive)
    })
}

async fn follow(
    shared: std::sync::Weak<Shared>,
    key: String,
    route: ComputerRoute,
    wake: Arc<Notify>,
) {
    let mut wait = Duration::from_millis(250);
    let mut last_seen = None;
    loop {
        let Some(list) = shared.upgrade().map(ComputerList) else {
            return;
        };
        list.state(&key, ComputerState::Connecting);
        let declaration = list.0.declaration.clone();
        drop(list);
        let ended = watch_list(&shared, &key, &route, declaration, &mut last_seen).await;
        let Some(list) = shared.upgrade().map(ComputerList) else {
            return;
        };
        let state = match ended {
            Ok(Some(version)) => ComputerState::Incompatible { version },
            Ok(None) => return,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                ComputerState::Refused {
                    message: error.to_string(),
                    unpaired: true,
                }
            }
            Err(error) => ComputerState::Offline {
                last_seen,
                error: Some(error.to_string()),
            },
        };
        list.state(&key, state);
        drop(list);
        if tokio::time::timeout(wait, wake.notified()).await.is_err() {
            wait = (wait * 2).min(MAX_REDIAL);
        } else {
            wait = Duration::from_millis(250);
        }
    }
}

impl ComputerList {
    fn state(&self, key: &str, state: ComputerState) {
        locked(&self.0.list).set_state(key, Some(state));
        self.publish();
    }
}

/// Reports what the computer says until the connection ends. Ok with a version
/// when it speaks another protocol; None when the list is gone.
async fn watch_list(
    shared: &std::sync::Weak<Shared>,
    key: &str,
    route: &ComputerRoute,
    declaration: ClientDeclaration,
    last_seen: &mut Option<Instant>,
) -> io::Result<Option<String>> {
    let mut machine = route.connect(declaration).await?;
    if !machine.compatible() {
        return Ok(Some(machine.version().product.clone()));
    }
    // The list is all this connection is for: when it ends, nothing was lost
    // that a daemon should wait for.
    let _ = machine.try_call::<runtime_rpc::Leave>(&()).await?;
    let host = machine.try_call::<runtime_rpc::Machine>(&()).await?;
    let mut listed = machine.call::<rpc::List>(&()).await?;
    loop {
        *last_seen = Some(Instant::now());
        let Some(list) = shared.upgrade().map(ComputerList) else {
            return Ok(None);
        };
        let revision = listed.revision;
        list.edit(|list| {
            list.set_state(key, Some(ComputerState::Connected));
            list.learned(
                key,
                host.as_ref().and_then(runtime_rpc::RuntimeMachine::name),
            );
            list.received(key, &listed.workspaces);
        })
        .await?;
        drop(list);
        listed = machine
            .call::<rpc::Poll>(&rpc::WorkspaceListCursor { revision })
            .await?;
    }
}
