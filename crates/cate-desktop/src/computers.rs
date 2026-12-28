//! The computers of this device: the list in `cate-client` kept in its
//! document, and a connection to each computer that follows its workspaces
//! while it is wanted. Nothing here starts a daemon.
use crate::{
    DesktopWorkspace, NetworkWorkspaceEndpoint,
    machine_folders::{created, folder_failure, listed},
    this_machine::{MachineControl, MachineRoute, StoppedThere},
};
use cate_client::{
    ComputerState, ComputerTarget, Computers, ComputersFile, ListedComputer, ListedWorkspace,
    Redial, THIS_COMPUTER, UpdateState, computer_of, id_on_computer, lost, paired_key,
    workspace_id_on,
};
use cate_foundation::{FileLockMode, JsonStore, PrivateFileLock, retry_file_lock};
use cate_protocol::VersionInfo;
use cate_protocol::{
    ClientDeclaration,
    machine_folders::{FolderListing, FolderReply},
    runtime_rpc,
    workspaces_rpc::{self as rpc, WorkspaceRefusal},
};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinHandle};

const FILE: &str = "computers.json";
const LOCK: &str = "computers.lock";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const LOCK_WAIT: Duration = Duration::from_millis(250);
/// A computer with its workspaces as this device opens them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarComputer {
    pub computer: ListedComputer,
    /// In sidebar order. Each one's `devices` are the others that are there.
    pub workspaces: Vec<(DesktopWorkspace, ListedWorkspace)>,
}

impl DesktopWorkspace {
    /// The key of the computer it is on, as the computer list names it.
    pub fn computer_key(&self) -> String {
        match self {
            Self::Local(_) => THIS_COMPUTER.to_owned(),
            Self::Remote { target, .. } => {
                machine_computer(target).map_or_else(|_| String::new(), |computer| computer.key())
            }
            Self::Direct { scope, .. } => paired_key(scope),
        }
    }

    /// The workspace a computer lists, as this device opens it.
    fn listed(target: &ComputerTarget, row: &ListedWorkspace) -> Option<Self> {
        Self::listed_at(target, &row.id, &row.root)
    }

    fn listed_at(target: &ComputerTarget, id: &str, root: &str) -> Option<Self> {
        use cate_transport::machine::MachineTarget;
        let folder = root.to_owned();
        Some(match target {
            ComputerTarget::This => Self::Local(folder.into()),
            ComputerTarget::Ssh { command } => Self::Remote {
                target: MachineTarget::Ssh(command.parse().ok()?),
                folder,
            },
            ComputerTarget::Wsl { distribution } => Self::Remote {
                target: MachineTarget::Wsl {
                    distribution: distribution.clone(),
                },
                folder,
            },
            ComputerTarget::Paired { scope, .. } => Self::Direct {
                scope: *scope,
                workspace: Some(id_on_computer(id).to_owned()),
            },
        })
    }
}

/// How the computer list reaches the machine `target`.
pub(crate) fn machine_computer(
    target: &cate_transport::machine::MachineTarget,
) -> io::Result<ComputerTarget> {
    use cate_transport::machine::MachineTarget;
    Ok(match target {
        MachineTarget::Ssh(target) => ComputerTarget::Ssh {
            command: target.format_command()?,
        },
        MachineTarget::Wsl { distribution } => ComputerTarget::Wsl {
            distribution: distribution.clone(),
        },
    })
}

/// The key of the computer that `target` reaches, as the list names it.
pub fn machine_key(target: &cate_transport::machine::MachineTarget) -> String {
    machine_computer(target).map_or_else(|_| String::new(), |computer| computer.key())
}

/// How to reach the daemon of a computer.
#[derive(Clone)]
pub struct ComputerRoute(Route, Option<ComputerUpdate>, Option<ComputerStart>);

type Pending<T> = std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<T>> + Send>>;

/// Brings a computer's daemon to this client's release. Unless `confirmed`,
/// only one nobody uses and on which nothing runs. `restarting` is called
/// once the old daemon agreed to go.
pub(crate) type ComputerUpdate =
    Arc<dyn Fn(bool, Box<dyn FnOnce() + Send>) -> Pending<Updated> + Send + Sync>;

/// Starts a computer's daemon that does not run; the connection holds it
/// until the list has reached it.
pub(crate) type ComputerStart = Arc<dyn Fn() -> Pending<MachineControl> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Updated {
    Replaced,
    /// Older, and replacing it needs the person.
    Waiting,
    Unchanged,
}

#[derive(Clone)]
enum Route {
    Machine(Arc<MachineRoute>),
    Direct(NetworkWorkspaceEndpoint),
}

impl ComputerRoute {
    /// This computer's daemon, on its socket.
    pub fn local(socket: PathBuf) -> Self {
        Self(
            Route::Machine(Arc::new(MachineRoute::Local(socket))),
            None,
            None,
        )
    }

    /// A paired computer; the endpoint names no workspace.
    pub fn direct(endpoint: NetworkWorkspaceEndpoint) -> Self {
        Self(Route::Direct(endpoint), None, None)
    }

    /// A computer over SSH or WSL, through its bridge.
    pub(crate) fn machine(route: MachineRoute) -> Self {
        Self(Route::Machine(Arc::new(route)), None, None)
    }

    /// Keeps its daemon at this client's release while no workspace of it is
    /// open here.
    pub(crate) fn updated_by(mut self, update: ComputerUpdate) -> Self {
        self.1 = Some(update);
        self
    }

    pub(crate) fn started_by(mut self, start: ComputerStart) -> Self {
        self.2 = Some(start);
        self
    }

    /// Whether it may be dialled again with nobody asking. SSH may ask for a
    /// password or a host key, and a dial into WSL starts the distribution,
    /// so a bridge waits until the person wants its computer.
    fn redials(&self) -> bool {
        match &self.0 {
            Route::Machine(route) => matches!(**route, MachineRoute::Local(_)),
            Route::Direct(_) => true,
        }
    }

    /// What a connection this way refused to say means.
    fn refused(&self, error: &io::Error) -> ComputerState {
        let unpaired = matches!(self.0, Route::Direct(_));
        ComputerState::Refused {
            message: if unpaired {
                error.to_string()
            } else {
                format!("The computer refused the connection: {error}")
            },
            unpaired,
        }
    }

    async fn connect(&self, declaration: ClientDeclaration) -> io::Result<MachineControl> {
        match &self.0 {
            Route::Machine(route) => Box::pin(route.connect(declaration)).await,
            Route::Direct(endpoint) => {
                Box::pin(crate::workspace_connection::computer_control(
                    endpoint,
                    declaration,
                ))
                .await
            }
        }
    }
}

struct Follower {
    route: ComputerRoute,
    wake: watch::Sender<()>,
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
    /// Per computer: read by each open workspace that updates its daemon
    /// itself, written while the daemon is updated without one.
    updating: Mutex<BTreeMap<String, Arc<tokio::sync::RwLock<()>>>>,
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
            // A damaged document reads as empty and is left as it is, like
            // the other documents of the device: no write replaces it.
            Ok::<_, io::Error>(
                lease(&read)
                    .and_then(|_lease| store(&read)?.load_strict().map_err(io::Error::other))
                    .ok()
                    .flatten(),
            )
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
            updating: Default::default(),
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

    /// Changes the list and writes what has to stay. The change holds when
    /// the write fails; the next change writes it.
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
            let saved = tokio::task::spawn_blocking(move || {
                let _lease = lease(&directory)?;
                let mut store = store(&directory)?;
                store.load_strict().map_err(io::Error::other)?;
                store.save(&file).map_err(io::Error::other)
            })
            .await
            .map_err(io::Error::other)
            .and_then(|saved| saved);
            if let Err(error) = saved {
                locked(&self.0.list).not_written();
                return Err(error);
            }
        }
        Ok(result)
    }

    /// Adds a computer and returns its key.
    pub async fn add(&self, target: ComputerTarget) -> String {
        let key = target.key();
        // Unwritten, it is still here to use; the next change writes it.
        let _ = self.edit(|list| list.add(target)).await;
        key
    }

    /// Leaves the computer and drops it. Its workspaces stay on it.
    pub async fn forget(&self, key: &str) -> io::Result<bool> {
        locked(&self.0.followers).remove(key);
        self.edit(|list| list.forget(key)).await
    }

    /// Keeps the list of the computer `key` current over `route`. A computer
    /// followed already dials again at once, over the new way when it changed.
    fn updating(&self, key: &str) -> Arc<tokio::sync::RwLock<()>> {
        Arc::clone(locked(&self.0.updating).entry(key.to_owned()).or_default())
    }

    /// Held by an open workspace of the computer, which then updates its
    /// daemon itself. Waits for an update already running.
    pub(crate) async fn hold(&self, key: &str) -> tokio::sync::OwnedRwLockReadGuard<()> {
        self.updating(key).read_owned().await
    }

    pub fn follow(&self, key: &str, route: ComputerRoute) {
        let mut followers = locked(&self.0.followers);
        let (wake, asked) = watch::channel(());
        let list = Arc::downgrade(&self.0);
        let task = tokio::spawn(follow(list, key.to_owned(), route.clone(), asked));
        followers.insert(key.to_owned(), Follower { route, wake, task });
    }

    /// Drops every connection, so no daemon stays for a client that is
    /// gone. The list itself stays.
    pub fn close(&self) {
        locked(&self.0.followers).clear();
    }

    /// Dials a computer that is down, because the person wants it.
    pub fn wake(&self, key: &str) {
        if let Some(follower) = locked(&self.0.followers).get(key) {
            follower.wake.send_replace(());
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

    /// The person wants a computer that is down: starts its daemon where
    /// this device can, and dials it.
    pub fn start(&self, key: &str) {
        let start = locked(&self.0.followers)
            .get(key)
            .and_then(|follower| follower.route.2.clone());
        let down = locked(&self.0.list).computer(key).is_none_or(|one| {
            matches!(
                one.state,
                Some(ComputerState::Stopped | ComputerState::Offline { .. })
            )
        });
        let Some(start) = start.filter(|_| down) else {
            return self.wake(key);
        };
        let (list, key) = (self.clone(), key.to_owned());
        tokio::spawn(async move {
            match start().await {
                Ok(held) => {
                    list.wake(&key);
                    // A daemon nobody is connected to leaves again.
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    held.leave().await;
                }
                Err(error) => eprintln!("cate-desktop: starting Cate: {error}"),
            }
        });
    }

    fn set_update(&self, key: &str, update: Option<UpdateState>) {
        locked(&self.0.list).set_update(key, update);
        self.publish();
    }

    /// Updates the daemon of `key`, ending what runs on it: the person said
    /// so. Without an older daemon to replace, or with an update under way,
    /// nothing happens.
    pub fn update_confirmed(&self, key: &str) {
        let Some(update) = locked(&self.0.followers)
            .get(key)
            .and_then(|follower| follower.route.1.clone())
        else {
            return;
        };
        let from = {
            let mut list = locked(&self.0.list);
            let from = list.computer(key).and_then(|one| match one.update {
                Some(UpdateState::Waiting { from } | UpdateState::Failed { from, .. }) => {
                    Some(from)
                }
                Some(UpdateState::Installing | UpdateState::Restarting) => None,
                None => match one.state {
                    Some(ComputerState::Incompatible { version }) => Some(version),
                    _ => None,
                },
            });
            // Before the lock goes, so a second click finds it under way.
            if from.is_some() {
                list.set_update(key, Some(UpdateState::Installing));
            }
            from
        };
        let Some(from) = from else {
            return;
        };
        self.publish();
        let (list, key) = (self.clone(), key.to_owned());
        tokio::spawn(async move {
            let alone = list.updating(&key).write_owned().await;
            let restarting = {
                let (list, key) = (list.clone(), key.clone());
                Box::new(move || list.set_update(&key, Some(UpdateState::Restarting)))
            };
            let failure = match update(true, restarting).await {
                Ok(Updated::Replaced | Updated::Unchanged) => None,
                Ok(Updated::Waiting) => {
                    Some("Others are connected to it. Update when they have left.".to_owned())
                }
                Err(error) => Some(error.to_string()),
            };
            list.set_update(
                &key,
                failure.map(|failure| UpdateState::Failed { from, failure }),
            );
            drop(alone);
            list.wake(&key);
        });
    }

    /// A connection of its own to a computer that is connected.
    pub(crate) async fn connect(&self, key: &str) -> io::Result<MachineControl> {
        let route = self.route(key)?;
        Box::pin(route.connect(self.0.declaration.clone())).await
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

    /// The folders under `directory` on a computer, else under its home.
    pub async fn list_folders(
        &self,
        key: &str,
        directory: Option<String>,
    ) -> io::Result<FolderListing> {
        let query = rpc::FolderQuery { directory };
        match self.call::<rpc::ListFolders>(key, &query).await? {
            FolderReply::Failed { kind } => Err(folder_failure(kind)),
            reply => listed(reply),
        }
    }

    /// Makes a folder on a computer and returns its path there.
    pub async fn create_folder(&self, key: &str, directory: String) -> io::Result<String> {
        let folder = rpc::NewFolder { directory };
        match self.call::<rpc::CreateFolder>(key, &folder).await? {
            FolderReply::Failed { kind } => Err(folder_failure(kind)),
            reply => created(reply),
        }
    }

    /// The workspace `id` of the computer `key` in `root`, as this device
    /// opens it.
    pub fn workspace_of(&self, key: &str, id: &str, root: &str) -> Option<DesktopWorkspace> {
        let target = self.read(|list| {
            let computers = &list.file().computers;
            computers
                .iter()
                .find(|one| one.target.key() == key)
                .map(|one| one.target.clone())
        })?;
        DesktopWorkspace::listed_at(&target, id, root)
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

    /// Every computer with its workspaces, this computer first. `own` is this
    /// device's id, which is left out of the devices of a workspace.
    pub fn sidebar(&self, own: &str) -> Vec<SidebarComputer> {
        self.read(|list| {
            list.groups()
                .into_iter()
                .filter_map(|(mut computer, rows)| {
                    computer.devices.retain(|device| device.id != own);
                    let target = list.target(&computer.key)?;
                    let workspaces = rows
                        .into_iter()
                        .filter_map(|mut row| {
                            row.devices.retain(|device| device.id != own);
                            Some((DesktopWorkspace::listed(target, &row)?, row))
                        })
                        .collect();
                    Some(SidebarComputer {
                        computer,
                        workspaces,
                    })
                })
                .collect()
        })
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
    mut asked: watch::Receiver<()>,
) {
    let mut redial = Redial::default();
    let mut last_seen = None;
    let mut tried = None;
    // Stopped on purpose, and not reached again since.
    let mut stopped = false;
    let mut quiet = false;
    loop {
        let Some(list) = shared.upgrade().map(ComputerList) else {
            return;
        };
        if !stopped && !std::mem::take(&mut quiet) {
            list.state(&key, ComputerState::Connecting);
        }
        let declaration = list.0.declaration.clone();
        drop(list);
        let before = last_seen;
        // What is asked while this dial fails is still to be done.
        asked.mark_unchanged();
        let ended = watch_list(
            &shared,
            &key,
            &route,
            declaration,
            &mut last_seen,
            &mut tried,
            &mut asked,
        )
        .await;
        if matches!(ended, Ok(Ended::Again)) {
            quiet = true;
            continue;
        }
        let reached = last_seen != before;
        // A connection that worked answered what was asked while it lasted.
        if reached {
            asked.mark_unchanged();
            stopped = false;
        }
        stopped |= matches!(&ended, Err(error)
            if error.get_ref().is_some_and(|inner| inner.is::<StoppedThere>()));
        let wait = redial.after(reached);
        let Some(list) = shared.upgrade().map(ComputerList) else {
            return;
        };
        let state = match ended {
            Ok(Ended::Incompatible(version)) => ComputerState::Incompatible { version },
            Ok(Ended::Gone | Ended::Again) => return,
            Err(_) if stopped => ComputerState::Stopped,
            Err(error) => lost(&error, last_seen, || route.refused(&error)),
        };
        list.state(&key, state);
        drop(list);
        let woken = if route.redials() {
            tokio::time::timeout(wait, asked.changed()).await
        } else {
            Ok(asked.changed().await)
        };
        match woken {
            // Nothing can ask any more.
            Ok(Err(_)) => return,
            Ok(Ok(())) => redial = Redial::default(),
            Err(_) => {}
        }
    }
}

impl ComputerList {
    fn state(&self, key: &str, state: ComputerState) {
        locked(&self.0.list).set_state(key, Some(state));
        self.publish();
    }
}

enum Ended {
    /// It speaks another protocol.
    Incompatible(String),
    /// The list is gone.
    Gone,
    /// Dial again: the daemon may be updated now.
    Again,
}

/// Reports what the computer says until the connection ends.
async fn watch_list(
    shared: &std::sync::Weak<Shared>,
    key: &str,
    route: &ComputerRoute,
    declaration: ClientDeclaration,
    last_seen: &mut Option<Instant>,
    tried: &mut Option<VersionInfo>,
    asked: &mut watch::Receiver<()>,
) -> io::Result<Ended> {
    let mut machine = route.connect(declaration.clone()).await?;
    // Tried once for a version, and only while no workspace of it is open.
    let mut untried = false;
    if let Some(update) = &route.1
        && tried.as_ref() != Some(machine.version())
        && let Some(list) = shared.upgrade().map(ComputerList)
    {
        if let Ok(_alone) = list.updating(key).try_write_owned() {
            drop(list);
            *tried = Some(machine.version().clone());
            let from = machine.version().product.clone();
            let updated = update(false, Box::new(|| ())).await;
            let Some(list) = shared.upgrade().map(ComputerList) else {
                return Ok(Ended::Gone);
            };
            match updated {
                Ok(Updated::Replaced) => {
                    list.set_update(key, None);
                    drop(list);
                    machine = route.connect(declaration).await?;
                }
                Ok(Updated::Waiting) => {
                    list.set_update(key, Some(UpdateState::Waiting { from }));
                }
                Ok(Updated::Unchanged) => list.set_update(key, None),
                // The computer stays as it is; a workspace of it says why.
                Err(error) => eprintln!("cate-desktop: updating this computer: {error}"),
            }
        } else {
            untried = true;
        }
    }
    if !machine.compatible() {
        return Ok(Ended::Incompatible(machine.version().product.clone()));
    }
    // The list is all this connection is for: when it ends, nothing was lost
    // that a daemon should wait for.
    let _ = machine.try_call::<runtime_rpc::Leave>(&()).await?;
    let host = machine.try_call::<runtime_rpc::Machine>(&()).await?;
    let mut listed = machine.call::<rpc::List>(&()).await?;
    loop {
        *last_seen = Some(Instant::now());
        let Some(list) = shared.upgrade().map(ComputerList) else {
            return Ok(Ended::Gone);
        };
        let revision = listed.revision;
        // A list that cannot be written is still what the computer says.
        let _ = list
            .edit(|list| {
                list.set_state(key, Some(ComputerState::Connected));
                list.learned(
                    key,
                    host.as_ref().and_then(runtime_rpc::RuntimeMachine::name),
                );
                list.received(key, &listed.workspaces);
                list.reported(key, &listed.devices, listed.network);
            })
            .await;
        drop(list);
        let cursor = rpc::WorkspaceListCursor { revision };
        listed = tokio::select! {
            listed = machine.call::<rpc::Poll>(&cursor) => listed?,
            Ok(()) = asked.changed(), if untried => return Ok(Ended::Again),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine_workspace::MachineWorkspaceEndpoint;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::PermissionsExt};

    async fn until(mut done: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the follower did not get there");
    }

    #[tokio::test]
    async fn a_computer_over_ssh_is_dialled_again_only_when_asked() {
        let run = TestRun::new().unwrap();
        let dials = run.root().join("dials");
        let launcher = run.root().join("ssh");
        fs::write(
            &launcher,
            format!("#!/bin/sh\necho dial >> '{}'\nexit 255\n", dials.display()),
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let identity = crate::DeviceIdentity::open(run.root().join("device"))
            .await
            .unwrap();
        let declaration = identity.declaration("test".into(), Vec::new()).unwrap();
        let list = ComputerList::open(run.root().join("device"), declaration)
            .await
            .unwrap();
        let key = list
            .add(ComputerTarget::Ssh {
                command: "ssh fixture".into(),
            })
            .await;
        list.follow(
            &key,
            ComputerRoute::machine(MachineRoute::Bridge(Box::new(MachineWorkspaceEndpoint {
                target: cate_transport::machine::MachineTarget::Ssh("fixture".parse().unwrap()),
                launcher,
                bootstrap: "/bin/sh".into(),
                askpass: None,
                workspace: "w".into(),
                data_root: "/tmp".into(),
            }))),
        );
        let count = || fs::read_to_string(&dials).map_or(0, |text| text.lines().count());
        let offline = || {
            list.read(|list| {
                matches!(
                    list.computer(&key).unwrap().state,
                    Some(ComputerState::Offline { .. })
                )
            })
        };
        until(|| count() == 1 && offline()).await;
        // Longer than the first two waits of a computer that redials.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(count(), 1);
        list.wake(&key);
        until(|| count() == 2 && offline()).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(count(), 2);
    }

    #[tokio::test]
    async fn an_older_daemon_is_replaced_from_the_list_only_once_the_person_agreed() {
        let engine = std::env::var_os("CATE_TEST_ENGINE").map_or_else(
            || {
                let tests = std::env::current_exe().unwrap();
                tests.parent().unwrap().with_file_name("cate-engine")
            },
            PathBuf::from,
        );
        let run = TestRun::new_in("/tmp".as_ref()).unwrap();
        let data = cate_foundation::paths::DataPaths::new(&run.root().join("data")).unwrap();
        let _daemon = cate_test_support::FixtureProcess::spawn(
            std::process::Command::new(engine)
                .args(["serve", "--data-root"])
                .arg(run.root().join("data"))
                .env_clear()
                .env("HOME", run.root()),
        )
        .unwrap();
        let identity = crate::DeviceIdentity::open(run.root().join("device"))
            .await
            .unwrap();
        let declaration = identity.declaration("test".into(), Vec::new()).unwrap();
        let list = ComputerList::open(run.root().join("device"), declaration)
            .await
            .unwrap();
        let key = cate_client::THIS_COMPUTER;
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&asked);
        // It holds work: replacing it unasked waits.
        let update: ComputerUpdate = Arc::new(move |confirmed, _| {
            heard.lock().unwrap().push(confirmed);
            Box::pin(async move {
                Ok(if confirmed {
                    Updated::Replaced
                } else {
                    Updated::Waiting
                })
            })
        });
        list.follow(
            key,
            ComputerRoute::local(data.machine_socket()).updated_by(update),
        );
        let update = || list.read(|list| list.computer(key).and_then(|one| one.update.clone()));
        until(|| matches!(update(), Some(UpdateState::Waiting { .. }))).await;
        until(|| list.read(|list| list.computer(key).unwrap().live)).await;
        list.wake(key);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*asked.lock().unwrap(), [false]);
        list.update_confirmed(key);
        until(|| update().is_none()).await;
        assert_eq!(*asked.lock().unwrap(), [false, true]);
    }

    #[test]
    fn only_a_paired_computer_is_said_to_have_unpaired() {
        let error = io::Error::new(io::ErrorKind::PermissionDenied, "no");
        let local = ComputerRoute::local("/tmp/none".into());
        assert_eq!(
            local.refused(&error),
            ComputerState::Refused {
                message: "The computer refused the connection: no".into(),
                unpaired: false,
            }
        );
    }
}
