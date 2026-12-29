//! The machine's workspaces: the list people added to, and those open now.
use super::ComposeWorkspace;
use crate::{
    EngineConfig,
    bulk_resources::{Arrival, Door},
    machine_runtime::{Activity, Listing, MachineLink},
    server::Handover,
    workspace_thread::run_on_own_thread,
};
use cate_foundation::{
    JsonStore, WorkspaceOverlap, inspect_workspace_overlap,
    paths::{DataPaths, WorkspacePaths},
};
use cate_protocol::runtime_rpc::DirectNetworkMode;
use cate_protocol::{
    runtime_rpc::RuntimeStopped,
    workspaces_rpc::{
        AddOutcome, MAX_WORKSPACE_NAME, MAX_WORKSPACES, WorkspaceEntry, WorkspaceList,
        WorkspaceRefusal, valid_workspace_id,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};

/// How long whoever closes a workspace waits for it. It stays open, and its
/// folder taken, until it did close.
const CLOSE: Duration = Duration::from_secs(25);
/// Connections handed to a workspace and not yet taken.
const HANDED: usize = 64;
/// How long an open workspace has to say what holds now.
const ANSWER: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Listed {
    id: String,
    root: String,
    name: String,
    last_opened_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    workspaces: Vec<Listed>,
}
impl Stored {
    fn valid(&self) -> bool {
        self.format == 1
            && self.workspaces.len() <= MAX_WORKSPACES
            && self
                .workspaces
                .iter()
                .all(|workspace| valid_workspace_id(&workspace.id))
    }
}

type Opened = Result<Door, WorkspaceRefusal>;
/// Where to hand a connection, which the workspace waits for.
type Joined = (mpsc::Sender<Handover>, Arrival);

/// One that is opening, open or closing.
#[derive(Clone)]
struct Slot {
    /// Which opening of the workspace this is.
    opening: u64,
    handed: mpsc::Sender<Handover>,
    /// Unset until the composition succeeded or failed.
    opened: watch::Receiver<Option<Opened>>,
    close: Arc<watch::Sender<Option<Closing>>>,
    /// Ends, with its sender dropped, once everything of it ended.
    ended: watch::Receiver<()>,
    activity: watch::Receiver<Activity>,
    /// Asks it for what holds now.
    asks: mpsc::Sender<oneshot::Sender<Activity>>,
}
impl Slot {
    fn closing(&self) -> bool {
        self.close.borrow().is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closing {
    /// Its clients are told it was closed.
    Closed,
    /// The daemon stops; its clients' connections just drop.
    Machine,
}

struct State {
    listed: Stored,
    open: BTreeMap<String, Slot>,
    /// Being taken off the list: not opened again.
    removing: BTreeSet<String>,
    openings: u64,
    stopped: bool,
}

struct Inner {
    data: DataPaths,
    compose: ComposeWorkspace,
    link: MachineLink,
    /// Some open workspace is kept going, so the machine stays awake.
    kept: watch::Sender<bool>,
    state: Mutex<State>,
    store: Arc<Mutex<JsonStore<Stored>>>,
    revision: watch::Sender<u64>,
}

pub(super) enum Failure {
    NotListed,
    Invalid(String),
    Conflict(String),
    Storage(String),
}

#[derive(Clone)]
pub(super) struct Workspaces(Arc<Inner>);

fn storage(error: impl std::fmt::Display) -> Failure {
    Failure::Storage(error.to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

impl Workspaces {
    pub(super) async fn open(
        data: DataPaths,
        compose: ComposeWorkspace,
        link: MachineLink,
        kept: watch::Sender<bool>,
    ) -> io::Result<Self> {
        let file = data.machine.join("workspaces.json");
        let (store, listed) = tokio::task::spawn_blocking(move || {
            let mut store =
                JsonStore::new(&file, 4 * 1024 * 1024, Stored::valid).map_err(io::Error::other)?;
            let listed = store.load_strict().map_err(io::Error::other)?;
            Ok::<_, io::Error>((store, listed))
        })
        .await
        .map_err(io::Error::other)??;
        Ok(Self(Arc::new(Inner {
            data,
            compose,
            link,
            kept,
            state: Mutex::new(State {
                listed: listed.unwrap_or(Stored {
                    format: 1,
                    workspaces: Vec::new(),
                }),
                open: BTreeMap::new(),
                removing: BTreeSet::new(),
                openings: 0,
                stopped: false,
            }),
            store: Arc::new(Mutex::new(store)),
            revision: watch::channel(1).0,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Workspaces that are open, opening or closing.
    pub(super) fn open_count(&self) -> usize {
        self.state().open.len()
    }

    /// What holds now in the open workspace `id`, or in each one. One too
    /// busy to answer is taken at its last word.
    pub(super) async fn activities(&self, id: Option<&str>) -> Result<Vec<Activity>, Failure> {
        let open: Vec<Slot> = {
            let state = self.state();
            if let Some(id) = id
                && !state.listed.workspaces.iter().any(|entry| entry.id == id)
            {
                return Err(Failure::NotListed);
            }
            state
                .open
                .iter()
                .filter(|(open, _)| id.is_none_or(|id| id == open.as_str()))
                .map(|(_, slot)| slot.clone())
                .collect()
        };
        let mut asked = JoinSet::new();
        for slot in open {
            asked.spawn(async move {
                let (ask, answer) = oneshot::channel();
                let fresh = async {
                    slot.asks.send(ask).await.ok()?;
                    answer.await.ok()
                };
                match tokio::time::timeout(ANSWER, fresh).await {
                    Ok(Some(activity)) => activity,
                    _ => slot.activity.borrow().clone(),
                }
            });
        }
        Ok(asked.join_all().await)
    }

    /// Refuse to open anything from now on: the daemon stops.
    pub(super) fn freeze(&self) {
        self.state().stopped = true;
    }

    pub(super) fn changes(&self) -> watch::Receiver<u64> {
        self.0.revision.subscribe()
    }

    fn changed(&self) {
        self.0.revision.send_modify(|revision| *revision += 1);
    }

    pub(super) fn list(&self) -> WorkspaceList {
        // Read first: a change after it is seen by the next poll.
        let revision = *self.0.revision.borrow();
        let state = self.state();
        let workspaces = state
            .listed
            .workspaces
            .iter()
            .map(|listed| {
                let slot = state.open.get(&listed.id);
                let activity = slot.map(|slot| slot.activity.borrow());
                WorkspaceEntry {
                    id: listed.id.clone(),
                    root: listed.root.clone(),
                    name: listed.name.clone(),
                    open: slot.is_some(),
                    last_opened_at: listed.last_opened_at,
                    work: activity
                        .as_ref()
                        .map(|activity| activity.work.clone())
                        .unwrap_or_default(),
                    devices: activity
                        .as_ref()
                        .map(|activity| activity.devices.clone())
                        .unwrap_or_default(),
                }
            })
            .collect();
        WorkspaceList {
            revision,
            workspaces,
            // The daemon knows its clients and network, not the list.
            devices: Vec::new(),
            network: DirectNetworkMode::Off,
        }
    }

    /// Apply a change of the list and store it. The list stays as it was when
    /// it cannot be stored.
    async fn update(
        &self,
        change: impl FnOnce(&mut Vec<Listed>) -> Result<(), Failure> + Send + 'static,
    ) -> Result<(), Failure> {
        let workspaces = self.clone();
        tokio::task::spawn_blocking(move || {
            // The store's lock orders the changes.
            let mut store = workspaces
                .0
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut next = workspaces.state().listed.clone();
            change(&mut next.workspaces)?;
            store.save(&next).map_err(storage)?;
            workspaces.state().listed = next;
            Ok(())
        })
        .await
        .map_err(storage)??;
        self.changed();
        Ok(())
    }

    pub(super) async fn add(&self, root: &str) -> Result<AddOutcome, Failure> {
        let data = self.0.data.clone();
        let asked = root.to_owned();
        // The folder, and the open workspace it overlaps.
        let found = tokio::task::spawn_blocking(move || {
            let path = Path::new(&asked);
            if !path.is_absolute() || !path.is_dir() {
                return Ok(Err(WorkspaceRefusal::MissingFolder { root: asked }));
            }
            let paths = WorkspacePaths::new(path, &data)?;
            match inspect_workspace_overlap(&paths)? {
                Some(overlap) => Ok(Err(nested(&overlap, &data)?)),
                None => Ok::<_, io::Error>(Ok(paths)),
            }
        })
        .await
        .map_err(storage)?
        .map_err(|error| Failure::Invalid(error.to_string()))?;
        let paths = match found {
            Ok(paths) => paths,
            Err(refusal) => return Ok(AddOutcome::Refused { refusal }),
        };
        let root = paths
            .workspace()
            .to_str()
            .ok_or_else(|| Failure::Invalid("unsupported workspace path".into()))?
            .to_owned();
        let id = paths.runtime_id().to_owned();
        let entry = Listed {
            id: id.clone(),
            name: paths
                .workspace()
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&root)
                .to_owned(),
            root,
            last_opened_at: 0,
        };
        self.update(move |listed| {
            if listed.iter().any(|workspace| workspace.id == entry.id) {
                return Ok(());
            }
            if listed.len() >= MAX_WORKSPACES {
                return Err(Failure::Conflict("too many workspaces".into()));
            }
            listed.push(entry);
            Ok(())
        })
        .await?;
        Ok(AddOutcome::Added { id })
    }

    pub(super) async fn rename(&self, id: &str, name: &str) -> Result<(), Failure> {
        let name = name.trim().to_owned();
        if name.is_empty() || name.len() > MAX_WORKSPACE_NAME || name.chars().any(char::is_control)
        {
            return Err(Failure::Invalid("A workspace needs a name".into()));
        }
        let id = id.to_owned();
        self.update(move |listed| {
            let entry = listed
                .iter_mut()
                .find(|workspace| workspace.id == id)
                .ok_or(Failure::NotListed)?;
            entry.name = name;
            Ok(())
        })
        .await
    }

    pub(super) async fn remove(&self, id: &str, stop: bool) -> Result<(), Failure> {
        {
            let mut state = self.state();
            let listed = state
                .listed
                .workspaces
                .iter()
                .find(|workspace| workspace.id == id)
                .ok_or(Failure::NotListed)?;
            if state.open.contains_key(id) && !stop {
                return Err(Failure::Conflict(format!("{} is open", listed.name)));
            }
            state.removing.insert(id.to_owned());
        }
        let removed = match self.close(id).await {
            Ok(()) => {
                let id = id.to_owned();
                self.update(move |listed| {
                    listed.retain(|workspace| workspace.id != id);
                    Ok(())
                })
                .await
            }
            Err(failure) => Err(failure),
        };
        self.state().removing.remove(id);
        removed
    }

    /// Close it for everyone and wait until everything it ran has ended.
    pub(super) async fn close(&self, id: &str) -> Result<(), Failure> {
        let (mut ended, name) = {
            let state = self.state();
            let Some(listed) = state.listed.workspaces.iter().find(|entry| entry.id == id) else {
                return Err(Failure::NotListed);
            };
            let Some(slot) = state.open.get(id) else {
                return Ok(());
            };
            slot.close
                .send_if_modified(|closing| closing.replace(Closing::Closed).is_none());
            (slot.ended.clone(), listed.name.clone())
        };
        // The sender is dropped, never used.
        tokio::time::timeout(CLOSE, ended.changed())
            .await
            .map(drop)
            .map_err(|_| Failure::Conflict(still_closing(&name)))
    }

    pub(super) async fn close_all(&self, told: bool) {
        let closing = if told {
            Closing::Closed
        } else {
            Closing::Machine
        };
        let ended: Vec<_> = {
            let mut state = self.state();
            state.stopped = true;
            state
                .open
                .values()
                .map(|slot| {
                    slot.close
                        .send_if_modified(|current| current.replace(closing).is_none());
                    slot.ended.clone()
                })
                .collect()
        };
        // One that is stuck does not keep the daemon from ending.
        for mut workspace in ended {
            let _ = tokio::time::timeout(CLOSE, workspace.changed()).await;
        }
    }

    /// Join the workspace, opening it if it is closed. Concurrent joins share
    /// one opening.
    pub(super) async fn join(&self, id: &str) -> Result<Joined, WorkspaceRefusal> {
        loop {
            let slot = {
                let mut state = self.state();
                match state.open.get(id) {
                    Some(slot) => slot.clone(),
                    None => self.spawn(&mut state, id)?,
                }
            };
            let mut ended = slot.ended.clone();
            if !slot.closing()
                && let Some(joined) = self.opened(id, slot).await?
            {
                return Ok(joined);
            }
            // One that is closing, or stopping as nobody was left, is opened
            // again once it ended.
            if tokio::time::timeout(CLOSE, ended.changed()).await.is_err() {
                return Err(WorkspaceRefusal::Failed {
                    message: still_closing(&self.name(id)),
                });
            }
        }
    }

    /// Join it only while it is open, as a caller does.
    pub(super) async fn join_open(&self, id: &str) -> Result<Joined, WorkspaceRefusal> {
        let slot = self.state().open.get(id).cloned();
        let joined = match slot {
            Some(slot) if !slot.closing() => self.opened(id, slot).await?,
            _ => None,
        };
        joined.ok_or(WorkspaceRefusal::UnknownCaller)
    }

    /// None once it takes no more connections.
    async fn opened(&self, id: &str, mut slot: Slot) -> Result<Option<Joined>, WorkspaceRefusal> {
        let outcome = slot
            .opened
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|outcome| outcome.clone());
        match outcome {
            Some(Ok(door)) if !slot.closing() => {
                Ok(door.arrival().map(|arrival| (slot.handed, arrival)))
            }
            Some(Err(refusal)) => Err(refusal),
            _ => Err(WorkspaceRefusal::Failed {
                message: format!("{} was closed.", self.name(id)),
            }),
        }
    }

    fn name(&self, id: &str) -> String {
        self.state()
            .listed
            .workspaces
            .iter()
            .find(|entry| entry.id == id)
            .map_or_else(|| id.to_owned(), |entry| entry.name.clone())
    }

    /// Start opening a listed workspace on a thread of its own.
    fn spawn(&self, state: &mut State, id: &str) -> Result<Slot, WorkspaceRefusal> {
        let failed = |message: String| WorkspaceRefusal::Failed { message };
        if state.stopped {
            return Err(failed("This machine is stopping Cate.".into()));
        }
        let Some(listed) = state.listed.workspaces.iter().find(|entry| entry.id == id) else {
            return Err(WorkspaceRefusal::NotListed);
        };
        if state.removing.contains(id) {
            return Err(WorkspaceRefusal::NotListed);
        }
        let root = std::path::PathBuf::from(&listed.root);
        if !root.is_dir() {
            return Err(WorkspaceRefusal::MissingFolder {
                root: listed.root.clone(),
            });
        }
        let (handed, connections) = mpsc::channel(HANDED);
        let (report_opened, opened) = watch::channel(None);
        let (close, mut closing) = watch::channel(None);
        let (end, ended) = watch::channel(());
        let (report, activity) = watch::channel(Activity::default());
        let close = Arc::new(close);
        let outcome = report_opened.clone();
        let (asks, asked) = mpsc::channel(8);
        let listing = Listing {
            activity: report,
            asks: asked,
        };
        let data = self.0.data.clone();
        let compose = self.0.compose.clone();
        let link = self.0.link.clone();
        let workspaces = self.clone();
        let workspace = id.to_owned();
        let thread = run_on_own_thread(move || async move {
            let composed = async {
                let mut config = EngineConfig::new(&root, &data.root)?;
                // The folder was replaced by another one, or by a link.
                if config.runtime.runtime_id() != workspace {
                    return Err(io::Error::other("the workspace folder moved"));
                }
                config.machine = Some(link.clone());
                compose(config).await
            };
            let runtime = match composed.await {
                Ok(runtime) => runtime,
                Err(error) => {
                    outcome.send_replace(Some(Err(refusal(&error, &data))));
                    return;
                }
            };
            let epoch = runtime.endpoint().epoch().clone();
            outcome.send_replace(Some(Ok(runtime.door())));
            workspaces.opened_now(&workspace).await;
            let shutdown = async move {
                let closed = closing.wait_for(Option::is_some).await;
                match closed.as_deref() {
                    Ok(Some(Closing::Closed)) => Some(RuntimeStopped { epoch }),
                    _ => None,
                }
            };
            let served = runtime.serve_machine(connections, listing, link, shutdown);
            if let Err(error) = served.await {
                eprintln!("cate-engine: the workspace {workspace} failed: {error}");
            }
        })
        .map_err(|error| failed(error.to_string()))?;
        state.openings += 1;
        let slot = Slot {
            opening: state.openings,
            handed,
            opened,
            close,
            ended,
            activity: activity.clone(),
            asks,
        };
        state.open.insert(id.to_owned(), slot.clone());
        self.changed();
        self.follow(
            id.to_owned(),
            slot.opening,
            activity,
            report_opened,
            end,
            thread,
        );
        Ok(slot)
    }

    /// Publish what the workspace reports, and take it out of the open ones
    /// once its thread ended.
    fn follow(
        &self,
        id: String,
        opening: u64,
        mut activity: watch::Receiver<Activity>,
        opened: watch::Sender<Option<Opened>>,
        end: watch::Sender<()>,
        mut thread: tokio::sync::oneshot::Receiver<io::Result<()>>,
    ) {
        let workspaces = self.clone();
        tokio::spawn(async move {
            let outcome = loop {
                tokio::select! {
                    biased;
                    outcome = &mut thread => break outcome,
                    Ok(()) = activity.changed() => {
                        workspaces.follow_kept();
                        workspaces.changed();
                    }
                }
            };
            if let Ok(Err(error)) = &outcome {
                eprintln!("cate-engine: the workspace {id} failed: {error}");
            }
            opened.send_if_modified(|opened| {
                let unsaid = opened.is_none();
                if unsaid {
                    *opened = Some(Err(WorkspaceRefusal::Failed {
                        message: "The workspace could not be opened.".into(),
                    }));
                }
                unsaid
            });
            {
                let mut state = workspaces.state();
                if state
                    .open
                    .get(&id)
                    .is_some_and(|slot| slot.opening == opening)
                {
                    state.open.remove(&id);
                }
            }
            workspaces.follow_kept();
            workspaces.changed();
            drop(end);
        });
    }

    fn follow_kept(&self) {
        let kept = self
            .state()
            .open
            .values()
            .any(|slot| slot.activity.borrow().kept);
        self.0
            .kept
            .send_if_modified(|last| std::mem::replace(last, kept) != kept);
    }

    async fn opened_now(&self, id: &str) {
        let id = id.to_owned();
        let stored = self
            .update(move |listed| {
                if let Some(entry) = listed.iter_mut().find(|entry| entry.id == id) {
                    entry.last_opened_at = now_ms();
                }
                Ok(())
            })
            .await;
        if let Err(Failure::Storage(error)) = stored {
            eprintln!("cate-engine: the workspace list was not stored: {error}");
        }
    }
}

fn still_closing(name: &str) -> String {
    format!("{name} is still closing. Try again in a moment.")
}

fn nested(overlap: &WorkspaceOverlap, data: &DataPaths) -> io::Result<WorkspaceRefusal> {
    Ok(WorkspaceRefusal::Nested {
        id: WorkspacePaths::new(&overlap.active, data)?
            .runtime_id()
            .to_owned(),
        root: overlap.active.to_string_lossy().into_owned(),
        inside: overlap.requested.starts_with(&overlap.active),
    })
}

/// Why a composition failed, for whoever asked for the workspace.
fn refusal(error: &io::Error, data: &DataPaths) -> WorkspaceRefusal {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<WorkspaceOverlap>())
        .and_then(|overlap| nested(overlap, data).ok())
        .unwrap_or_else(|| WorkspaceRefusal::Failed {
            message: error.to_string(),
        })
}
