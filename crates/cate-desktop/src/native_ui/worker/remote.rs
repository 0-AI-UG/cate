use super::super::connection_problem;
use super::super::machine_folder::{
    MachineFolderAction, MachineFolderScreen, MachineFolderStep, MachineInstall,
};
use super::*;
use cate_desktop::{
    ComputerList, DeviceSshMachines, MachineBootstrap, MachineInstallProgress, MachineSetup,
    PreparedMachine, PreparedWorkspace,
};
use cate_protocol::machine_folders::{FolderListing, MAX_NAME_BYTES};
use cate_protocol::workspaces_rpc::WorkspaceRefusal;
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{future::Future, path::Path, pin::Pin, time::Duration};
use tokio::time::{Instant, timeout};

pub(super) const MACHINE_TIMEOUT: Duration = Duration::from_secs(60);
/// Sending the engine over a slow line (legacy `INSTALL_MS`).
const SETUP_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub(super) struct RemoteMachine {
    pub target: MachineTarget,
    machine: PreparedMachine,
    data_root: String,
}

impl RemoteMachine {
    pub async fn prepare(
        workspaces: &DesktopWorkspaces,
        target: MachineTarget,
        launcher: PathBuf,
        catalog: Option<Arc<DesktopSshReleaseConfig>>,
        askpass: cate_desktop::SshAskpassClient,
    ) -> io::Result<Self> {
        if !matches!(target, MachineTarget::Ssh(_)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Choose an SSH computer",
            ));
        }
        let (machine, data_root) = workspaces
            .prepare_machine(
                MachineBootstrap {
                    target: target.clone(),
                    launcher,
                    askpass: Some(askpass),
                },
                catalog.as_deref(),
                Instant::now() + SETUP_TIMEOUT,
            )
            .await?;
        Ok(Self {
            target,
            machine,
            data_root,
        })
    }

    pub fn prepared(&self) -> PreparedWorkspace<'_> {
        PreparedWorkspace {
            machine: &self.machine,
            data_root: self.data_root.clone(),
        }
    }

    /// The computer answered: the list follows it from now on.
    pub async fn list_computer(&self, workspaces: &DesktopWorkspaces) -> io::Result<()> {
        workspaces.list_machine(self.prepared()).await
    }

    pub async fn browse(
        &self,
        machines: &DeviceSshMachines,
        path: Option<&str>,
    ) -> io::Result<FolderListing> {
        self.machine
            .browse(machines, path, Instant::now() + MACHINE_TIMEOUT)
            .await
    }

    pub async fn create_folder(
        &self,
        machines: &DeviceSshMachines,
        parent: &str,
        name: &str,
    ) -> io::Result<FolderListing> {
        let path = new_folder_path(parent, name)?;
        let deadline = Instant::now() + MACHINE_TIMEOUT;
        let canonical = self
            .machine
            .create_folder(&path, deadline)
            .await
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Could not create the folder. {error}"),
                )
            })?;
        self.machine
            .browse(machines, Some(&canonical), deadline)
            .await
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("The folder was created but could not be listed. {error}"),
                )
            })
    }
}

fn new_folder_path(parent: &str, name: &str) -> io::Result<String> {
    if name.trim().is_empty()
        || matches!(name, "." | "..")
        || name.contains('/')
        || name.chars().any(char::is_control)
        || name.len() > MAX_NAME_BYTES
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Enter one folder name up to {MAX_NAME_BYTES} bytes."),
        ));
    }
    Ok(format!("{}/{name}", parent.trim_end_matches('/')))
}

/// A machine folder the dialog picked: the window opens it once the shown
/// workspace, if any, has left.
pub(super) struct PickedMachine {
    pub workspace: DesktopWorkspace,
    pub machine: RemoteMachine,
    pub scope: ssh_prompt::Scope,
}

/// The work behind the machine folder dialog (legacy `MachineFolderDialog`):
/// one SSH machine at a time, polled by whichever loop shows the window, so
/// a shown workspace keeps running while the dialog waits on the machine.
#[derive(Default)]
pub(super) struct MachineFolders<'a> {
    shown: Option<ShownMachine<'a>>,
    generation: u64,
}

struct ShownMachine<'a> {
    screen: MachineFolderScreen,
    /// None for a computer that needs no setup from here.
    setup: Option<InstallFollower>,
    machine: Option<Arc<RemoteMachine>>,
    scope: Option<ssh_prompt::Scope>,
    pending: Option<Pin<Box<dyn Future<Output = MachineWork> + 'a>>>,
}

/// Follows the runtime install on one machine, whichever window runs it.
pub(super) struct InstallFollower {
    /// Keeps this machine's setup the one a following install reports to.
    _setup: Arc<MachineSetup>,
    progress: watch::Receiver<Option<MachineInstallProgress>>,
}

impl InstallFollower {
    pub(super) fn new(workspaces: &DesktopWorkspaces, target: &MachineTarget) -> Self {
        let setup = workspaces.machine_setup(target);
        let mut progress = setup.progress();
        if progress.borrow().is_some() {
            progress.mark_changed();
        }
        Self {
            _setup: setup,
            progress,
        }
    }

    async fn next(&mut self) -> Option<MachineInstallProgress> {
        match self.progress.changed().await {
            Ok(()) => *self.progress.borrow_and_update(),
            Err(_) => std::future::pending().await,
        }
    }

    /// Shows the install on the opening screen while `setup` waits for it.
    pub(super) async fn show<T>(
        mut self,
        machine: String,
        updates: watch::Sender<Snapshot>,
        setup: impl Future<Output = T>,
    ) -> T {
        let publish = |progress: Option<MachineInstallProgress>| {
            let install = progress.map(|progress| MachineInstall {
                machine: machine.clone(),
                progress,
            });
            updates.send_if_modified(|snapshot| {
                if snapshot.machine_install == install {
                    return false;
                }
                snapshot.machine_install = install;
                true
            });
        };
        tokio::pin!(setup);
        loop {
            tokio::select! {
                biased;
                done = &mut setup => {
                    publish(None);
                    return done;
                }
                progress = self.next() => publish(progress),
            }
        }
    }
}

pub(super) enum MachineWork {
    Installing(Option<MachineInstallProgress>),
    Prepared(io::Result<(Arc<RemoteMachine>, FolderListing)>),
    Reached(io::Result<FolderListing>),
    Listed(io::Result<FolderListing>),
    Created(io::Result<FolderListing>),
    /// The folder, and its workspace's id here or why the computer does not
    /// take it.
    Picked(io::Result<(String, Result<String, WorkspaceRefusal>)>),
}

impl MachineFolders<'_> {
    /// The next finished machine operation; pending while none runs.
    pub(super) async fn finished(&mut self) -> MachineWork {
        let Some(ShownMachine {
            pending: Some(pending),
            setup,
            ..
        }) = &mut self.shown
        else {
            return std::future::pending().await;
        };
        tokio::select! {
            biased;
            work = pending => work,
            progress = async {
                match setup {
                    Some(setup) => setup.next().await,
                    None => std::future::pending().await,
                }
            } => MachineWork::Installing(progress),
        }
    }

    /// The machine is being reached, so an SSH prompt belongs to it.
    pub(super) fn preparing(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| shown.screen.step == MachineFolderStep::Checking)
    }
}

impl Owner {
    pub(super) fn remote_startup<'a>(
        &mut self,
        workspaces: &'a DesktopWorkspaces,
        target: MachineTarget,
    ) -> io::Result<impl Future<Output = io::Result<RemoteMachine>> + use<'a>> {
        let MachineTarget::Ssh(ssh) = &target else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Choose an SSH computer",
            ));
        };
        debug_assert!(self.ssh_scope.is_none());
        let scope = self.bind_ssh_scope(ssh.clone())?;
        let client = scope.client();
        self.ssh_scope = Some(scope);
        Ok(RemoteMachine::prepare(
            workspaces,
            target,
            self.ssh_launcher.clone(),
            self.ssh_releases.clone(),
            client,
        ))
    }

    fn bind_ssh_scope(&self, target: SshTarget) -> io::Result<ssh_prompt::Scope> {
        ssh_prompt::Scope::bind(
            &self.ssh_prompt_root,
            self.ssh_helper.clone(),
            self.ssh_launcher.clone(),
            target,
            self.updates.clone(),
        )
    }

    pub(super) async fn close_ssh_scope(&mut self) {
        if let Some(scope) = self.ssh_scope.take()
            && let Err(error) = scope.close().await
        {
            eprintln!("Closing the SSH prompt scope: {error}");
        }
    }

    pub(super) async fn release_refused(&mut self, refused: Option<Refused>) {
        if let Some(Refused {
            machine: Some((_, Some(scope))),
            ..
        }) = refused
            && let Err(error) = scope.close().await
        {
            eprintln!("Closing the SSH prompt scope: {error}");
        }
    }

    pub(super) fn withdraws_open(
        updates: &watch::Sender<Snapshot>,
        request: Option<&Request>,
    ) -> bool {
        match request {
            None | Some(Request::Back) => true,
            Some(Request::CancelSshPrompt(prompt)) => updates
                .borrow()
                .ssh_prompt
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, prompt)),
            _ => false,
        }
    }

    pub(super) async fn await_remote<T>(
        &mut self,
        workspaces: &DesktopWorkspaces,
        open: &mut KeptWorkspaces,
        next_open: &mut Option<NextOpen>,
        opening: &DesktopWorkspace,
        operation: impl Future<Output = io::Result<T>>,
    ) -> io::Result<Option<T>> {
        tokio::pin!(operation);
        loop {
            let incoming = tokio::select! {
                biased;
                _ = self.closing.wait_for(|closing| *closing) => return Ok(None),
                incoming = self.incoming.recv() => incoming,
                result = workspaces.host().step() => {
                    result?;
                    continue;
                }
                result = &mut operation => return result.map(Some),
            };
            if self
                .serve_while_opening(workspaces, open, next_open, None, opening, incoming)
                .await
            {
                return Ok(None);
            }
        }
    }

    /// Shows the dialog for `target` and starts reaching it, replacing any
    /// computer the dialog showed. It lists the folder opened last on it,
    /// else its home folder; a computer that answers is listed.
    pub(super) fn open_machine_folder<'a>(
        &self,
        workspaces: &'a DesktopWorkspaces,
        folders: &mut MachineFolders<'a>,
        target: SshTarget,
    ) {
        folders.shown = None;
        let machine = MachineTarget::Ssh(target.clone());
        let key = cate_desktop::machine_key(&machine);
        let (name, last) = shown_computer(workspaces, &key);
        let name = name.unwrap_or_else(|| target.destination.clone());
        let setup = InstallFollower::new(workspaces, &machine);
        let (step, scope, pending) = match self.bind_ssh_scope(target.clone()) {
            Ok(scope) => {
                let prepare = RemoteMachine::prepare(
                    workspaces,
                    machine,
                    self.ssh_launcher.clone(),
                    self.ssh_releases.clone(),
                    scope.client(),
                );
                let start = last.clone();
                let pending: Pin<Box<dyn Future<Output = MachineWork> + 'a>> =
                    Box::pin(async move {
                        MachineWork::Prepared(
                            async {
                                let machine = Arc::new(prepare.await?);
                                let machines = workspaces.ssh_machines().await?;
                                // A folder that is gone since falls back to
                                // the home folder.
                                let mut listing = None;
                                if let Some(start) = &start {
                                    listing = machine.browse(&machines, Some(start)).await.ok();
                                }
                                let listing = match listing {
                                    Some(listing) => listing,
                                    None => machine.browse(&machines, None).await?,
                                };
                                machine.list_computer(workspaces).await?;
                                Ok((machine, listing))
                            }
                            .await,
                        )
                    });
                (MachineFolderStep::Checking, Some(scope), Some(pending))
            }
            Err(error) => (MachineFolderStep::Failed(error.to_string()), None, None),
        };
        folders.shown = Some(ShownMachine {
            screen: MachineFolderScreen::new(key, name, Some(target), step, last),
            setup: Some(setup),
            machine: None,
            scope,
            pending,
        });
        self.publish_machine_folder(folders);
    }

    /// The same for a computer of the list that is reached without setting it
    /// up from here: one this device paired with, or WSL.
    pub(super) fn open_computer_folder<'a>(
        &self,
        workspaces: &'a DesktopWorkspaces,
        folders: &mut MachineFolders<'a>,
        key: String,
    ) {
        let (name, last) = shown_computer(workspaces, &key);
        let name = name.unwrap_or_else(|| "the computer".into());
        let computers = workspaces.computers().clone();
        computers.wake(&key);
        let (computer, start) = (key.clone(), last.clone());
        let pending: Pin<Box<dyn Future<Output = MachineWork> + 'a>> = Box::pin(async move {
            let listing = async {
                if let Some(start) = start
                    && let Ok(listing) = computers.list_folders(&computer, Some(start)).await
                {
                    return Ok(listing);
                }
                computers.list_folders(&computer, None).await
            };
            MachineWork::Reached(
                timeout(MACHINE_TIMEOUT, listing)
                    .await
                    .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())),
            )
        });
        folders.shown = Some(ShownMachine {
            screen: MachineFolderScreen::new(key, name, None, MachineFolderStep::Checking, last),
            setup: None,
            machine: None,
            scope: None,
            pending: Some(pending),
        });
        self.publish_machine_folder(folders);
    }

    /// Lists, creates or opens a folder of the reached computer. An action
    /// made in an earlier dialog state, or while one runs, does nothing.
    pub(super) fn machine_folder_action<'a>(
        &self,
        workspaces: &'a DesktopWorkspaces,
        folders: &mut MachineFolders<'a>,
        generation: u64,
        action: MachineFolderAction,
    ) {
        let Some(shown) = folders.shown.as_mut() else {
            return;
        };
        let Some(listing) = &shown.screen.listing else {
            return;
        };
        if shown.screen.busy || shown.screen.generation != generation {
            return;
        }
        let parent = listing.path.clone();
        let machine = shown.machine.clone();
        let key = shown.screen.computer.clone();
        let opening = matches!(action, MachineFolderAction::Open(_));
        let pending: Pin<Box<dyn Future<Output = MachineWork> + 'a>> = match action {
            MachineFolderAction::Browse(path) => Box::pin(async move {
                MachineWork::Listed(browse(workspaces, machine.as_deref(), &key, path).await)
            }),
            MachineFolderAction::CreateFolder(name) => Box::pin(async move {
                MachineWork::Created(match &machine {
                    Some(machine) => {
                        async {
                            let machines = workspaces.ssh_machines().await?;
                            machine.create_folder(&machines, &parent, &name).await
                        }
                        .await
                    }
                    None => create_listed(workspaces, &key, &parent, &name).await,
                })
            }),
            MachineFolderAction::Open(path) => Box::pin(async move {
                MachineWork::Picked(
                    async {
                        let listing = browse(workspaces, machine.as_deref(), &key, path).await?;
                        let computers = workspaces.computers();
                        connected(computers, &key).await;
                        let added = match computers.add_folder(&key, &listing.path).await {
                            Ok(added) => added,
                            // One reached from here opens what is in hand,
                            // and the opening says what is in the way.
                            Err(_) if machine.is_some() => Ok(String::new()),
                            Err(error) => return Err(error),
                        };
                        if let (None, Ok(id)) = (&machine, &added) {
                            listed(computers, &key, id, &listing.path).await;
                        }
                        Ok((listing.path, added))
                    }
                    .await,
                )
            }),
        };
        shown.pending = Some(pending);
        shown.screen.busy = true;
        shown.screen.opening = opening;
        shown.screen.error = None;
        self.publish_machine_folder(folders);
    }

    pub(super) fn close_machine_folder(&self, folders: &mut MachineFolders<'_>) {
        if folders.shown.take().is_some() {
            self.publish_machine_folder(folders);
        }
    }

    /// Shows what a machine operation found; an opened folder closes the
    /// dialog and returns the workspace to open.
    pub(super) async fn finish_machine_work(
        &self,
        workspaces: &DesktopWorkspaces,
        folders: &mut MachineFolders<'_>,
        work: MachineWork,
    ) -> Option<PickedMachine> {
        let shown = folders.shown.as_mut()?;
        if let MachineWork::Installing(progress) = work {
            shown.screen.install = progress
                .filter(|_| shown.screen.step == MachineFolderStep::Checking)
                .map(|progress| MachineInstall {
                    machine: shown.screen.name.clone(),
                    progress,
                });
            self.publish_machine_folder(folders);
            return None;
        }
        shown.pending = None;
        shown.screen.busy = false;
        shown.screen.opening = false;
        shown.screen.install = None;
        match work {
            MachineWork::Installing(_) => {}
            MachineWork::Prepared(Ok((machine, listing))) => {
                shown.machine = Some(machine);
                shown.screen.step = MachineFolderStep::Browse;
                shown.screen.listing = Some(Arc::new(listing));
                // The machine answered, so the picker lists it from now on.
                shown.screen.error = self
                    .refresh_history(workspaces)
                    .await
                    .err()
                    .map(|error| format!("Reading workspace history: {error}"));
            }
            MachineWork::Reached(Ok(listing)) => {
                shown.screen.step = MachineFolderStep::Browse;
                shown.screen.listing = Some(Arc::new(listing));
            }
            MachineWork::Reached(Err(error)) => {
                shown.screen.step = MachineFolderStep::Failed(error.to_string());
            }
            MachineWork::Prepared(Err(error)) => {
                shown.scope = None;
                shown.screen.step = MachineFolderStep::Failed(error.to_string());
            }
            MachineWork::Listed(Ok(listing)) | MachineWork::Created(Ok(listing)) => {
                shown.screen.listing = Some(Arc::new(listing));
            }
            MachineWork::Listed(Err(error))
            | MachineWork::Created(Err(error))
            | MachineWork::Picked(Err(error)) => shown.screen.error = Some(error.to_string()),
            MachineWork::Picked(Ok((path, Ok(id)))) => {
                let shown = folders.shown.take()?;
                self.publish_machine_folder(folders);
                if let Some(machine) = shown.machine {
                    let machine = Arc::into_inner(machine)?;
                    return Some(PickedMachine {
                        workspace: DesktopWorkspace::Remote {
                            target: machine.target.clone(),
                            folder: path,
                        },
                        machine,
                        scope: shown.scope?,
                    });
                }
                let key = &shown.screen.computer;
                if let Some(workspace) = workspaces.computers().workspace_of(key, &id, &path) {
                    self.added(Added::Workspace(workspace));
                }
                return None;
            }
            MachineWork::Picked(Ok((path, Err(refusal)))) => {
                match overlap(
                    workspaces.computers(),
                    &shown.screen.computer,
                    path,
                    &refusal,
                ) {
                    Some(overlap) => self.added(Added::Overlap(overlap)),
                    None => shown.screen.error = Some(refusal.to_string()),
                }
            }
        }
        self.publish_machine_folder(folders);
        None
    }

    fn publish_machine_folder(&self, folders: &mut MachineFolders<'_>) {
        let screen = folders.shown.as_mut().map(|shown| {
            folders.generation = folders.generation.wrapping_add(1);
            shown.screen.generation = folders.generation;
            Arc::new(shown.screen.clone())
        });
        self.updates
            .send_modify(|snapshot| snapshot.machine_folder = screen);
    }
}

/// The computer's name in the list, and the folder opened last on it.
fn shown_computer(workspaces: &DesktopWorkspaces, key: &str) -> (Option<String>, Option<String>) {
    let sidebar = workspaces.computers().sidebar("");
    let Some(one) = sidebar.iter().find(|one| one.computer.key == key) else {
        return (None, None);
    };
    let last = (one.workspaces.iter())
        .max_by_key(|(_, row)| row.last_opened_at)
        .filter(|(_, row)| row.last_opened_at > 0)
        .map(|(_, row)| row.root.clone());
    (Some(one.computer.name.clone()), last)
}

async fn browse(
    workspaces: &DesktopWorkspaces,
    machine: Option<&RemoteMachine>,
    key: &str,
    path: String,
) -> io::Result<FolderListing> {
    match machine {
        Some(machine) => {
            machine
                .browse(&workspaces.ssh_machines().await?, Some(&path))
                .await
        }
        None => timeout(
            MACHINE_TIMEOUT,
            workspaces.computers().list_folders(key, Some(path)),
        )
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?,
    }
}

async fn create_listed(
    workspaces: &DesktopWorkspaces,
    key: &str,
    parent: &str,
    name: &str,
) -> io::Result<FolderListing> {
    let path = new_folder_path(parent, name)?;
    let computers = workspaces.computers();
    let made = timeout(MACHINE_TIMEOUT, async {
        let made = computers.create_folder(key, path).await?;
        computers.list_folders(key, Some(made)).await
    });
    made.await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// Waits a moment for the list to reach a computer it has just been given.
async fn connected(computers: &ComputerList, key: &str) {
    let mut changes = computers.subscribe();
    let _ = timeout(Duration::from_secs(10), async {
        while !computers.read(|list| list.computer(key).is_some_and(|one| one.live)) {
            if changes.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
}

/// Waits a moment for the computer's list to say the workspace it added.
async fn listed(computers: &ComputerList, key: &str, id: &str, root: &str) {
    let Some(workspace) = computers.workspace_of(key, id, root) else {
        return;
    };
    let mut changes = computers.subscribe();
    let _ = timeout(Duration::from_secs(10), async {
        while !(computers.sidebar("").iter())
            .any(|one| one.workspaces.iter().any(|(one, _)| *one == workspace))
        {
            if changes.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
}

/// The question a refused folder asks, when it overlaps an open workspace.
fn overlap(
    computers: &ComputerList,
    key: &str,
    root: String,
    refusal: &WorkspaceRefusal,
) -> Option<Overlap> {
    let WorkspaceRefusal::Nested {
        id,
        root: other,
        inside,
    } = refusal
    else {
        return None;
    };
    let id = cate_client::workspace_id_on(key, id);
    Some(Overlap {
        computer: key.to_owned(),
        root,
        other: computers.workspace_of(key, &id, other)?,
        id,
        name: connection_problem::folder_name(Path::new(other)),
        inside: *inside,
    })
}

/// What came of adding a folder to a computer, for the view to go on with.
pub(crate) enum Added {
    /// A folder of this computer, which opening by its path starts.
    Folder(PathBuf),
    /// The workspace of another computer, ready to open.
    Workspace(DesktopWorkspace),
    Overlap(Overlap),
    Failed(String),
}

/// A folder that cannot open while an open workspace overlaps it.
#[derive(Clone)]
pub(crate) struct Overlap {
    pub computer: String,
    /// The refused folder.
    pub root: String,
    /// The open workspace, as the list names it.
    pub id: String,
    pub other: DesktopWorkspace,
    pub name: String,
    /// The folder lies inside that one, so opening that one instead helps.
    pub inside: bool,
}

/// The last answer to "add this folder", and how many there were.
#[derive(Clone, Default)]
pub(crate) struct FolderAdded {
    pub done: u64,
    pub added: Option<Arc<Added>>,
}

impl PartialEq for FolderAdded {
    fn eq(&self, other: &Self) -> bool {
        self.done == other.done
    }
}

impl Eq for FolderAdded {}

fn publish_added(updates: &watch::Sender<Snapshot>, added: Added) {
    updates.send_modify(|snapshot| {
        snapshot.added.done += 1;
        snapshot.added.added = Some(Arc::new(added));
    });
}

impl Owner {
    fn added(&self, added: Added) {
        publish_added(&self.updates, added);
    }

    /// Makes a folder of a computer a workspace there, while the window goes
    /// on; `close` is the open workspace that gives way to it first.
    pub(super) fn add_folder(
        &self,
        workspaces: &DesktopWorkspaces,
        key: String,
        root: String,
        close: Option<String>,
    ) {
        let computers = workspaces.computers().clone();
        let updates = self.updates.clone();
        tokio::spawn(async move {
            let here = key == cate_client::THIS_COMPUTER;
            let added = async {
                if let Some(other) = close {
                    computers.stop(&other).await?;
                }
                computers.add_folder(&key, &root).await
            };
            let added = timeout(MACHINE_TIMEOUT, added)
                .await
                .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
            let added = match added {
                Ok(Ok(_)) if here => Added::Folder(root.into()),
                Ok(Ok(id)) => {
                    listed(&computers, &key, &id, &root).await;
                    match computers.workspace_of(&key, &id, &root) {
                        Some(workspace) => Added::Workspace(workspace),
                        None => return,
                    }
                }
                Ok(Err(refusal)) => overlap(&computers, &key, root, &refusal).map_or_else(
                    || Added::Failed(format!("Could not open the folder. {refusal}")),
                    Added::Overlap,
                ),
                // Its daemon starts with the workspace.
                Err(_) if here => Added::Folder(root.into()),
                Err(error) => Added::Failed(format!("Could not open the folder. {error}")),
            };
            publish_added(&updates, added);
        });
    }
}
