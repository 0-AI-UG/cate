use super::super::machine_folder::{
    MachineFolderAction, MachineFolderScreen, MachineFolderStep, MachineInstall,
};
use super::*;
use cate_desktop::{
    DeviceSshMachines, MachineBootstrap, MachineInstallProgress, MachineSetup, PreparedMachine,
    PreparedWorkspace,
};
use cate_protocol::machine_folders::{FolderListing, MAX_NAME_BYTES};
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{future::Future, pin::Pin, time::Duration};
use tokio::time::Instant;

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
        let path = format!("{}/{name}", parent.trim_end_matches('/'));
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
    setup: InstallFollower,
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
    Listed(io::Result<FolderListing>),
    Created(io::Result<FolderListing>),
    Picked(io::Result<FolderListing>),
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
            progress = setup.next() => MachineWork::Installing(progress),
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
    /// machine the dialog showed. A saved machine lists its last opened
    /// folder first, else its home folder; a machine that answers is saved.
    pub(super) fn open_machine_folder<'a>(
        &self,
        workspaces: &'a DesktopWorkspaces,
        folders: &mut MachineFolders<'a>,
        target: SshTarget,
    ) {
        folders.shown = None;
        let setup = InstallFollower::new(workspaces, &MachineTarget::Ssh(target.clone()));
        let (step, scope, pending) = match self.bind_ssh_scope(target.clone()) {
            Ok(scope) => {
                let prepare = RemoteMachine::prepare(
                    workspaces,
                    MachineTarget::Ssh(target.clone()),
                    self.ssh_launcher.clone(),
                    self.ssh_releases.clone(),
                    scope.client(),
                );
                let pending: Pin<Box<dyn Future<Output = MachineWork> + 'a>> =
                    Box::pin(async move {
                        MachineWork::Prepared(
                            async {
                                let machine = Arc::new(prepare.await?);
                                let machines = workspaces.ssh_machines().await?;
                                let listing = machine.browse(&machines, None).await?;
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
            screen: MachineFolderScreen {
                generation: 0,
                target,
                step,
                install: None,
                listing: None,
                busy: false,
                error: None,
            },
            setup,
            machine: None,
            scope,
            pending,
        });
        self.publish_machine_folder(folders);
    }

    /// Lists, creates or opens a folder of the reached machine. An action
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
        let (Some(machine), Some(listing)) = (shown.machine.clone(), &shown.screen.listing) else {
            return;
        };
        if shown.screen.busy || shown.screen.generation != generation {
            return;
        }
        let parent = listing.path.clone();
        let pending: Pin<Box<dyn Future<Output = MachineWork> + 'a>> =
            match action {
                MachineFolderAction::Browse(path) => Box::pin(async move {
                    MachineWork::Listed(browse(workspaces, &machine, &path).await)
                }),
                MachineFolderAction::CreateFolder(name) => Box::pin(async move {
                    MachineWork::Created(
                        async {
                            let machines = workspaces.ssh_machines().await?;
                            machine.create_folder(&machines, &parent, &name).await
                        }
                        .await,
                    )
                }),
                MachineFolderAction::Open(path) => Box::pin(async move {
                    MachineWork::Picked(browse(workspaces, &machine, &path).await)
                }),
            };
        shown.pending = Some(pending);
        shown.screen.busy = true;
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
                    machine: shown.screen.target.destination.clone(),
                    progress,
                });
            self.publish_machine_folder(folders);
            return None;
        }
        shown.pending = None;
        shown.screen.busy = false;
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
            MachineWork::Picked(Ok(listing)) => {
                let shown = folders.shown.take()?;
                self.publish_machine_folder(folders);
                let machine = Arc::into_inner(shown.machine?)?;
                return Some(PickedMachine {
                    workspace: DesktopWorkspace::Remote {
                        target: machine.target.clone(),
                        folder: listing.path,
                    },
                    machine,
                    scope: shown.scope?,
                });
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

async fn browse(
    workspaces: &DesktopWorkspaces,
    machine: &RemoteMachine,
    path: &str,
) -> io::Result<FolderListing> {
    machine
        .browse(&workspaces.ssh_machines().await?, Some(path))
        .await
}
