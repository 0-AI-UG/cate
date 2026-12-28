use crate::{
    DeviceEnginePins, DocumentTransportError, InstalledEngineVerifier, LocalReconnectSession,
    LocalRuntimeJobs, RuntimeJob, RuntimeJobEvent, RuntimeJobId,
    computers::Updated,
    local_workspace::{
        LocalWorkspaceStart, check_workspace_stop, installed_runtime_command,
        open_installed_with_selection, overlap, reach_machine, runtime_environment,
    },
    machine_install::release_version,
    this_machine::MachineControl,
    workspace_connection::{Control, WorkspaceEndpoint, dial_document},
};
use cate_client::{
    RuntimeUpdateOrder, runtime_release_is_older, runtime_repair_order, runtime_update_order,
};
use cate_foundation::{
    InstalledEngine, InstalledEngineUse, check_local_runtime_configuration,
    paths::{DataPaths, WorkspacePaths},
};
use cate_model::EpochId;
use cate_protocol::{ClientDeclaration, VersionInfo, runtime_rpc as rpc};
use cate_transport::{
    LocalAddress, LocalLaunchSlot, NegotiatedConnection, connect_local, connect_or_launch_local,
    probe_local_runtime,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{sync::Mutex as AsyncMutex, time::Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleUpdateProgress {
    Checking,
    Verifying,
    Stopping,
    Launching,
    Synchronizing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleUpdateResult {
    Current,
    NewerRuntime,
    Shared,
    Busy,
    RepairUnsupported,
    Updated,
}

/// A folder of this computer and the runtime that serves it: the machine's
/// daemon, or a runtime of the folder's own.
#[derive(Clone)]
pub(crate) struct LocalPlace {
    pub paths: WorkspacePaths,
    pub address: LocalAddress,
    /// The folder's own runtime that an earlier version started. It is used
    /// while it runs and never started: then the daemon takes over.
    pub attached: bool,
}

impl LocalPlace {
    pub(crate) fn folder(paths: WorkspacePaths) -> Self {
        let address = paths.socket().into();
        Self {
            paths,
            address,
            attached: false,
        }
    }

    pub(crate) fn machine(paths: WorkspacePaths) -> io::Result<Self> {
        let socket = cate_foundation::prepare_machine_socket(paths.data_root())?;
        let address = LocalAddress::workspace_of_machine(socket, paths.runtime_id().to_owned());
        Ok(Self {
            paths,
            address,
            attached: false,
        })
    }

    /// Where the app finds the folder: at a runtime of its own while one
    /// answers, and else at this computer's daemon.
    pub(crate) async fn serving(paths: WorkspacePaths) -> io::Result<Self> {
        if cate_transport::connect_local(&paths.socket())
            .await
            .is_err()
        {
            return Self::machine(paths);
        }
        Ok(Self {
            attached: true,
            ..Self::folder(paths)
        })
    }

    /// Lets a client of an attached runtime go on to the daemon.
    pub(crate) fn follow(&self, client: &mut LocalReconnectSession) -> io::Result<()> {
        if self.attached {
            client.succeeded_by(Self::machine(self.paths.clone())?.address);
        }
        Ok(())
    }

    pub(crate) fn on_machine(&self) -> bool {
        self.address.workspace().is_some()
    }
}

pub(crate) enum RepairOutcome {
    Finished(IdleUpdateResult),
    Busy(EpochId),
}

/// Application-owned startup and reaping composition. Returned document drivers
/// remain caller-owned. Constructors start no work; drive `step` in the app loop.
/// Device/browser flush and actual process exit belong to the full shell root.
pub struct LocalWorkspaceHost {
    jobs: LocalRuntimeJobs,
    verifier: InstalledEngineVerifier,
    bonjour_helper: Option<PathBuf>,
    browser_passwords_keychain: std::sync::atomic::AtomicBool,
    shell: std::sync::Mutex<Option<std::sync::Arc<crate::RuntimeShell>>>,
    startups: Mutex<BTreeMap<PathBuf, Weak<AsyncMutex<()>>>>,
    /// Builds that did not start here.
    refused: Mutex<BTreeSet<String>>,
}
impl Default for LocalWorkspaceHost {
    fn default() -> Self {
        Self::new()
    }
}
impl LocalWorkspaceHost {
    pub fn new() -> Self {
        Self {
            jobs: LocalRuntimeJobs::new(),
            verifier: InstalledEngineVerifier::new(),
            bonjour_helper: None,
            browser_passwords_keychain: std::sync::atomic::AtomicBool::new(false),
            shell: std::sync::Mutex::new(None),
            startups: Mutex::default(),
            refused: Default::default(),
        }
    }
    /// The account shell new runtimes give their terminals, resolved by
    /// the composition root (`RuntimeShell::discover`).
    pub fn set_runtime_shell(&self, shell: Option<crate::RuntimeShell>) {
        *self
            .shell
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = shell.map(std::sync::Arc::new);
    }
    /// Runtimes started from now on keep saved Browser passwords in the
    /// account's default keychain (packaged desktop only).
    pub(crate) fn use_default_keychain_for_browser_passwords(&self) {
        self.browser_passwords_keychain
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn with_bonjour_helper(bonjour_helper: Option<PathBuf>) -> Self {
        let mut host = Self::new();
        host.bonjour_helper = bonjour_helper;
        host
    }
    pub fn reserve(&self, paths: &WorkspacePaths) -> io::Result<LocalWorkspaceStartup> {
        self.reserve_at(&LocalPlace::folder(paths.clone()))
    }
    pub(crate) fn reserve_at(&self, place: &LocalPlace) -> io::Result<LocalWorkspaceStartup> {
        // One start at a time per socket: all workspaces of the machine
        // share its one daemon.
        let endpoint = place.address.socket().to_owned();
        let startup = self.startup_of(&endpoint)?;
        Ok(LocalWorkspaceStartup {
            place: place.clone(),
            startup,
            job: self.jobs.reserve_endpoint(endpoint)?,
            verifier: self.verifier.clone(),
            bonjour_helper: self.bonjour_helper.clone(),
            browser_passwords_keychain: self
                .browser_passwords_keychain
                .load(std::sync::atomic::Ordering::Relaxed),
            shell: self
                .shell
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone(),
        })
    }
    /// One start at a time per socket.
    fn startup_of(&self, endpoint: &Path) -> io::Result<Arc<AsyncMutex<()>>> {
        let mut startups = self
            .startups
            .lock()
            .map_err(|_| io::Error::other("runtime startup lock unavailable"))?;
        startups.retain(|_, startup| startup.strong_count() != 0);
        Ok(startups
            .get(endpoint)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let startup = Arc::new(AsyncMutex::new(()));
                startups.insert(endpoint.to_owned(), Arc::downgrade(&startup));
                startup
            }))
    }

    /// The list does not choose this build again on its own.
    pub(crate) fn refuse_build(&self, build: &str) {
        let mut refused = self.refused.lock().unwrap_or_else(|one| one.into_inner());
        refused.insert(build.to_owned());
    }

    fn refuses(&self, build: &str) -> bool {
        let refused = self.refused.lock().unwrap_or_else(|one| one.into_inner());
        refused.contains(build)
    }

    /// Replaces the daemon of this computer with `installed` while nothing
    /// runs there and no other device is on it. For a computer none of whose
    /// workspaces is open here: an open one asks and updates by itself.
    pub(crate) async fn update_computer(
        &self,
        data: &DataPaths,
        installed: &InstalledEngine,
        declaration: ClientDeclaration,
        confirmed: bool,
        restarting: impl FnOnce(),
    ) -> io::Result<Updated> {
        let socket = data.machine_socket();
        let startup = self.startup_of(&socket)?;
        let _starting = startup.lock().await;
        let mut job = self.jobs.reserve_endpoint(socket.clone())?;
        let mut machine = MachineControl::connect(&socket, declaration.clone()).await?;
        let (peer, target) = (machine.version().clone(), installed_version(installed));
        let compatible = machine.compatible();
        let replaces = if compatible {
            runtime_release_is_older(&peer, &target)
        } else {
            target.compatibility == cate_protocol::COMPATIBILITY_VERSION
                && runtime_repair_order(&peer, &target) == RuntimeUpdateOrder::Replace
        };
        let build = installed.release().manifest().build.clone();
        if !replaces || (!confirmed && self.refuses(&build)) {
            machine.leave().await;
            return Ok(Updated::Unchanged);
        }
        let readiness = if compatible {
            Some(machine.call::<rpc::UpdateReadiness>(&()).await?)
        } else {
            machine.try_call::<rpc::RepairReadiness>(&()).await?
        };
        let Some(readiness) = readiness else {
            machine.leave().await;
            if confirmed {
                return Err(io::Error::other(
                    "This computer cannot be updated from here.",
                ));
            }
            return Ok(Updated::Unchanged);
        };
        let waits = kept_back(&readiness.readiness, compatible, confirmed);
        if let Some(waits) = waits {
            machine.leave().await;
            return Ok(waits);
        }
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = lease.detached_machine_command(&data.root)?;
        runtime_environment(
            &mut command,
            self.bonjour_helper.as_deref(),
            self.browser_passwords_keychain
                .load(std::sync::atomic::Ordering::Relaxed),
            (self.shell.lock())
                .unwrap_or_else(|poison| poison.into_inner())
                .as_deref(),
        );
        let old_socket = socket_identity(&socket)?
            .ok_or_else(|| io::Error::other("runtime socket unavailable for update"))?;
        job.check_endpoint(&socket)?;
        let commit = rpc::UpdateCommit {
            expected_epoch: readiness.epoch,
        };
        let outcome = match (compatible, confirmed) {
            (true, false) => Some(machine.call::<rpc::CommitIdleUpdate>(&commit).await?),
            (true, true) => Some(machine.call::<rpc::CommitConfirmedUpdate>(&commit).await?),
            (false, false) => machine.try_call::<rpc::CommitIdleRepair>(&commit).await?,
            (false, true) => {
                machine
                    .try_call::<rpc::CommitConfirmedRepair>(&commit)
                    .await?
            }
        };
        if outcome != Some(rpc::UpdateOutcome::Committed) {
            return Ok(Updated::Waiting);
        }
        restarting();
        drop(machine);
        released(&socket, old_socket).await?;
        let stream = connect_or_launch_local(&socket, &mut command, &mut job)
            .await
            .inspect_err(|_| self.refuse_build(&build))?;
        job.check_endpoint(&socket)?;
        MachineControl::over(stream, declaration)
            .await?
            .leave()
            .await;
        Ok(Updated::Replaced)
    }

    /// Starts this computer's daemon, or reaches the one that runs.
    pub(crate) async fn start_computer(
        &self,
        data: &DataPaths,
        installed: &InstalledEngine,
        declaration: ClientDeclaration,
    ) -> io::Result<MachineControl> {
        let socket = data.machine_socket();
        let startup = self.startup_of(&socket)?;
        let _starting = startup.lock().await;
        let mut job = self.jobs.reserve_endpoint(socket.clone())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = lease.detached_machine_command(&data.root)?;
        runtime_environment(
            &mut command,
            self.bonjour_helper.as_deref(),
            self.browser_passwords_keychain
                .load(std::sync::atomic::Ordering::Relaxed),
            (self.shell.lock())
                .unwrap_or_else(|poison| poison.into_inner())
                .as_deref(),
        );
        let stream = connect_or_launch_local(&socket, &mut command, &mut job).await?;
        job.check_endpoint(&socket)?;
        MachineControl::over(stream, declaration).await
    }

    pub fn tracked_jobs(&self) -> io::Result<usize> {
        self.jobs.tracked_jobs()
    }
    pub fn candidate_pid(&self, id: RuntimeJobId) -> io::Result<Option<u32>> {
        self.jobs.candidate_pid(id)
    }
    pub(crate) fn engine_verifier(&self) -> &InstalledEngineVerifier {
        &self.verifier
    }
    pub fn reap(&self) -> io::Result<Vec<RuntimeJobEvent>> {
        self.jobs.reap()
    }
    pub async fn step(&self) -> io::Result<Vec<RuntimeJobEvent>> {
        self.jobs.step().await
    }
    /// Commit quit admission closure. Cancel/drop startup leases, disconnect and
    /// persist document drivers, and flush other shell owners independently.
    pub fn begin_exit(&self) -> io::Result<()> {
        let jobs = self.jobs.close();
        let verifier = self.verifier.close();
        jobs.and(verifier)
    }
    /// Transfer actual remaining children only after verifier cleanup and startup
    /// lease closure. This sends no workspace stop. Handles may contain unseen
    /// exits; the consumer owns reaping/reparenting at true process exit.
    pub fn try_finish_exit(&mut self) -> io::Result<Vec<Child>> {
        self.begin_exit()?;
        self.verifier.try_drain()?;
        self.jobs.handoff()
    }
    pub async fn finish_exit(&self) -> io::Result<Vec<Child>> {
        self.begin_exit()?;
        self.verifier.drain().await?;
        self.jobs.handoff()
    }
}
impl Drop for LocalWorkspaceHost {
    fn drop(&mut self) {
        // Freeze surviving startup leases, never kill independently-lived daemons.
        // Explicit handoff/reaping is still required before releasing this owner.
        let _ = self.begin_exit();
    }
}
/// Unique lease for one configured workspace. Dropping a cancelled startup
/// leaves its actual candidate with the host's reaper.
pub struct LocalWorkspaceStartup {
    place: LocalPlace,
    job: RuntimeJob,
    verifier: InstalledEngineVerifier,
    bonjour_helper: Option<PathBuf>,
    browser_passwords_keychain: bool,
    shell: Option<std::sync::Arc<crate::RuntimeShell>>,
    startup: Arc<AsyncMutex<()>>,
}
/// Waits until the daemon that held `endpoint` let go of it.
async fn released(endpoint: &Path, old: SocketIdentity) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while socket_identity(endpoint)? == Some(old) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok::<_, io::Error>(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "old runtime release deadline"))?
}

impl LocalWorkspaceStartup {
    pub fn id(&self) -> RuntimeJobId {
        self.job.id()
    }
    pub fn pid(&self) -> io::Result<Option<u32>> {
        self.job.pid()
    }

    /// Retry the existing session without opening another document recovery
    /// slot. An unavailable endpoint is the only reason to launch an engine.
    pub(crate) async fn retry_local_runtime(
        &mut self,
        installed: impl Future<Output = Result<InstalledEngine, DocumentTransportError>>,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<Box<Control>, DocumentTransportError> {
        let _startup = self.startup.lock().await;
        let endpoint = self.place.address.socket().to_owned();
        self.job.check_endpoint(&endpoint)?;
        if self.place.on_machine() {
            let paths = &self.place.paths;
            let mut machine = match reach_machine(&self.place, &declaration).await? {
                Some(machine) => machine,
                None => {
                    let installed = installed.await?;
                    paths.external_data_directory(installed.installation_root())?;
                    let lease = self.verifier.verify_for_start(&installed).await?;
                    let mut command = self.command(&lease, idle_grace)?;
                    let stream =
                        connect_or_launch_local(&endpoint, &mut command, &mut self.job).await?;
                    MachineControl::over(stream, declaration.clone()).await?
                }
            };
            machine.add(paths).await?;
            machine.leave().await;
            let connection = dial_document(
                &self.place.address,
                declaration,
                Some(self.place.paths.workspace()),
            )
            .await?;
            return Ok(Control::new(connection, None));
        }
        check_workspace_stop(&self.place.paths, None).await?;
        let stream =
            match probe_local_runtime(&endpoint, Instant::now() + Duration::from_secs(5)).await {
                Ok(()) => connect_local(&endpoint).await?,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    if self.place.attached {
                        return Err(error.into());
                    }
                    check_local_runtime_configuration(&self.place.paths, idle_grace)?;
                    if let Some(overlap) = overlap(&self.place.paths).await? {
                        return Err(DocumentTransportError::WorkspaceOverlap(overlap));
                    }
                    let installed = installed.await?;
                    self.place
                        .paths
                        .external_data_directory(installed.installation_root())?;
                    let lease = self.verifier.verify_for_start(&installed).await?;
                    let mut command = self.command(&lease, idle_grace)?;
                    // Stop may have completed while we were verifying the build.
                    check_workspace_stop(&self.place.paths, None).await?;
                    match connect_or_launch_local(&endpoint, &mut command, &mut self.job).await {
                        Ok(stream) => stream,
                        Err(error) => {
                            check_workspace_stop(&self.place.paths, None).await?;
                            return Err(error.into());
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            };
        let connection = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            declaration,
            Instant::now() + Duration::from_secs(5),
        )
        .await?;
        Ok(Control::new(connection, None))
    }

    pub(crate) fn require_vacant_recovery_endpoint(&self) -> io::Result<()> {
        let endpoint = self.place.address.socket().to_owned();
        self.job.check_endpoint(&endpoint)?;
        if socket_identity(&endpoint)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "The workspace endpoint is occupied.",
            ));
        }
        Ok(())
    }

    pub(crate) async fn reopen_recovered(
        &mut self,
        client: &mut LocalReconnectSession,
        installed: &InstalledEngine,
        old_epoch: &EpochId,
        idle_grace: Duration,
    ) -> io::Result<()> {
        self.place
            .paths
            .external_data_directory(installed.installation_root())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = self.command(&lease, idle_grace)?;
        self.require_vacant_recovery_endpoint()?;
        self.take_over(client)?;
        client.retry().map_err(io::Error::other)?;
        self.launch(client, &mut command).await?;
        client
            .wait_for_replacement(
                old_epoch,
                &installed_version(installed),
                tokio::time::Instant::now() + Duration::from_secs(10),
            )
            .await
    }

    /// Replace an idle local runtime with an explicitly selected signed build.
    /// Reserve a fresh startup job for the replacement process.
    pub async fn update_idle(
        &mut self,
        client: &mut LocalReconnectSession,
        installed: &InstalledEngine,
        idle_grace: Duration,
        progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<IdleUpdateResult> {
        self.update(client, installed, idle_grace, None, progress)
            .await
    }

    pub(crate) async fn update(
        &mut self,
        client: &mut LocalReconnectSession,
        installed: &InstalledEngine,
        idle_grace: Duration,
        confirmed_epoch: Option<&EpochId>,
        mut progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<IdleUpdateResult> {
        use IdleUpdateProgress as Progress;
        use IdleUpdateResult as Result;
        let endpoint = self.place.address.socket().to_owned();
        self.job.check_endpoint(&endpoint)?;
        if self.job.has_candidate()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "runtime update needs a fresh startup job",
            ));
        }
        progress(Progress::Checking);
        let workspace = WorkspaceEndpoint::Local(self.place.address.clone());
        let declaration = client.declaration().clone();
        let session = client.update_session(&workspace)?;
        let current = session
            .peer_version()
            .ok_or_else(|| io::Error::other("workspace version unavailable"))?;
        let epoch = session
            .core()
            .projection()
            .ok_or_else(|| io::Error::other("workspace epoch unavailable"))?
            .confirmed()
            .epoch
            .clone();
        if confirmed_epoch.is_some_and(|confirmed| confirmed != &epoch) {
            return Err(io::Error::other(
                "runtime epoch changed since update approval",
            ));
        }
        let target = installed_version(installed);
        match runtime_update_order(current, &target) {
            RuntimeUpdateOrder::Current => return Ok(Result::Current),
            RuntimeUpdateOrder::NewerRuntime => return Ok(Result::NewerRuntime),
            RuntimeUpdateOrder::Unknown => {
                return Err(io::Error::other("cannot order runtime releases"));
            }
            RuntimeUpdateOrder::Replace => {}
        }
        if target.compatibility != cate_protocol::COMPATIBILITY_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "requested engine is incompatible with this client",
            ));
        }
        // The daemon of the computer judges all its workspaces; a runtime of
        // the folder's own judges itself.
        let mut machine = None;
        let readiness = if self.place.on_machine() {
            let mut connection = MachineControl::connect(&endpoint, declaration.clone()).await?;
            let readiness = connection.call::<rpc::UpdateReadiness>(&()).await?;
            machine = Some(connection);
            readiness
        } else {
            let readiness = session
                .runtime_request::<rpc::UpdateReadiness>(&())
                .await
                .map_err(io::Error::other)?;
            if readiness.epoch != epoch {
                return Err(io::Error::other("runtime epoch changed during update"));
            }
            readiness
        };
        match readiness.readiness {
            rpc::Readiness::Shared => return Ok(Result::Shared),
            rpc::Readiness::Busy if confirmed_epoch.is_none() => return Ok(Result::Busy),
            rpc::Readiness::Idle | rpc::Readiness::Busy => {}
        }
        progress(Progress::Verifying);
        self.place
            .paths
            .external_data_directory(installed.installation_root())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = self.command(&lease, idle_grace)?;
        let old_socket = socket_identity(&endpoint)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "live runtime socket unavailable")
        })?;
        session.persist().await.map_err(io::Error::other)?;
        self.job.check_endpoint(&endpoint)?;
        progress(Progress::Stopping);
        let commit = rpc::UpdateCommit {
            expected_epoch: readiness.epoch.clone(),
        };
        let confirmed = confirmed_epoch.is_some();
        let outcome = match &mut machine {
            Some(machine) if confirmed => machine.call::<rpc::CommitConfirmedUpdate>(&commit).await,
            Some(machine) => machine.call::<rpc::CommitIdleUpdate>(&commit).await,
            None if confirmed => session
                .runtime_request::<rpc::CommitConfirmedUpdate>(&commit)
                .await
                .map_err(io::Error::other),
            None => session
                .runtime_request::<rpc::CommitIdleUpdate>(&commit)
                .await
                .map_err(io::Error::other),
        };
        match outcome? {
            rpc::UpdateOutcome::Shared => return Ok(Result::Shared),
            rpc::UpdateOutcome::Busy => return Ok(Result::Busy),
            rpc::UpdateOutcome::StaleEpoch => {
                return Err(io::Error::other("runtime epoch changed during update"));
            }
            rpc::UpdateOutcome::Committed => {}
        }
        self.finish_replacement(client, &mut command, old_socket, &epoch, &target, progress)
            .await
    }

    pub(crate) async fn repair(
        &mut self,
        client: &mut LocalReconnectSession,
        peer: &VersionInfo,
        installed: &InstalledEngine,
        idle_grace: Duration,
        approved_epoch: Option<&EpochId>,
        mut progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<RepairOutcome> {
        use IdleUpdateProgress as Progress;
        use IdleUpdateResult as Result;
        let endpoint = self.place.address.socket().to_owned();
        self.job.check_endpoint(&endpoint)?;
        let target = installed_version(installed);
        if target.compatibility != cate_protocol::COMPATIBILITY_VERSION
            || runtime_repair_order(peer, &target) != RuntimeUpdateOrder::Replace
        {
            return Ok(RepairOutcome::Finished(Result::RepairUnsupported));
        }
        progress(Progress::Checking);
        let old_socket = socket_identity(&endpoint)?
            .ok_or_else(|| io::Error::other("runtime socket unavailable for repair"))?;
        let connection = client.dial_repair(&self.place.address, peer).await?;
        let (mut read, mut write) = connection.into_parts();
        let Some(status) =
            repair_call::<rpc::RepairReadiness>(&mut read, &mut write, 1, &()).await?
        else {
            return Ok(RepairOutcome::Finished(Result::RepairUnsupported));
        };
        if approved_epoch.is_some_and(|epoch| epoch != &status.epoch) {
            return Err(io::Error::other(
                "runtime epoch changed since repair approval",
            ));
        }
        match status.readiness {
            rpc::Readiness::Shared => return Ok(RepairOutcome::Finished(Result::Shared)),
            rpc::Readiness::Busy if approved_epoch.is_none() => {
                return Ok(RepairOutcome::Busy(status.epoch));
            }
            rpc::Readiness::Idle | rpc::Readiness::Busy => {}
        }
        progress(Progress::Verifying);
        self.place
            .paths
            .external_data_directory(installed.installation_root())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = self.command(&lease, idle_grace)?;
        client.persist().await.map_err(io::Error::other)?;
        self.job.check_endpoint(&endpoint)?;
        if socket_identity(&endpoint)? != Some(old_socket) {
            return Err(io::Error::other("runtime socket changed during repair"));
        }
        progress(Progress::Stopping);
        let commit = rpc::UpdateCommit {
            expected_epoch: status.epoch.clone(),
        };
        let outcome = if approved_epoch.is_some() {
            repair_call::<rpc::CommitConfirmedRepair>(&mut read, &mut write, 2, &commit).await?
        } else {
            repair_call::<rpc::CommitIdleRepair>(&mut read, &mut write, 2, &commit).await?
        };
        match outcome {
            Some(rpc::UpdateOutcome::Shared) => return Ok(RepairOutcome::Finished(Result::Shared)),
            Some(rpc::UpdateOutcome::Busy) => return Ok(RepairOutcome::Busy(status.epoch)),
            Some(rpc::UpdateOutcome::StaleEpoch) => {
                return Err(io::Error::other("runtime epoch changed during repair"));
            }
            Some(rpc::UpdateOutcome::Committed) => {}
            None => return Ok(RepairOutcome::Finished(Result::RepairUnsupported)),
        }
        drop((read, write));
        self.finish_replacement(
            client,
            &mut command,
            old_socket,
            &status.epoch,
            &target,
            progress,
        )
        .await
        .map(RepairOutcome::Finished)
    }

    async fn finish_replacement(
        &mut self,
        client: &mut LocalReconnectSession,
        command: &mut Command,
        old_socket: SocketIdentity,
        epoch: &EpochId,
        target: &VersionInfo,
        mut progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<IdleUpdateResult> {
        use IdleUpdateProgress as Progress;
        let endpoint = self.place.address.socket().to_owned();
        client.retry().map_err(io::Error::other)?;
        released(&endpoint, old_socket).await?;
        self.take_over(client)?;
        progress(Progress::Launching);
        self.launch(client, command).await?;
        progress(Progress::Synchronizing);
        client
            .wait_for_replacement(
                epoch,
                target,
                tokio::time::Instant::now() + Duration::from_secs(10),
            )
            .await?;
        Ok(IdleUpdateResult::Updated)
    }
    /// An attached runtime is replaced by the daemon, not by another one.
    fn take_over(&mut self, client: &mut LocalReconnectSession) -> io::Result<()> {
        if self.place.attached {
            self.place = LocalPlace::machine(self.place.paths.clone())?;
            self.job.retarget(self.place.address.socket().to_owned())?;
            client.moved_to(self.place.address.clone());
        }
        Ok(())
    }

    /// Starts what serves the workspace from now on.
    fn command(&self, lease: &InstalledEngineUse, idle_grace: Duration) -> io::Result<Command> {
        let place = match self.place.attached {
            true => LocalPlace::machine(self.place.paths.clone())?,
            false => self.place.clone(),
        };
        installed_runtime_command(
            lease,
            &place,
            idle_grace,
            self.bonjour_helper.as_deref(),
            self.browser_passwords_keychain,
            self.shell.as_deref(),
        )
    }

    /// Start the replacement runtime and hand the client its connection.
    async fn launch(
        &mut self,
        client: &mut LocalReconnectSession,
        command: &mut Command,
    ) -> io::Result<()> {
        let endpoint = self.place.address.socket().to_owned();
        let stream =
            cate_transport::connect_or_launch_local(&endpoint, command, &mut self.job).await?;
        self.job.check_endpoint(&endpoint)?;
        if !self.place.on_machine() {
            return client.reconnect_on(stream);
        }
        let declaration = client.declaration().clone();
        let mut machine = MachineControl::over(stream, declaration.clone()).await?;
        machine
            .add(&self.place.paths)
            .await
            .map_err(io::Error::other)?;
        machine.leave().await;
        let connection = dial_document(
            &self.place.address,
            declaration,
            Some(self.place.paths.workspace()),
        )
        .await
        .map_err(io::Error::other)?;
        client.reconnect_with(Box::pin(async move { Ok(Control::new(connection, None)) }))
    }

    pub async fn open(
        &mut self,
        installed: &InstalledEngine,
        recovery: PathBuf,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<LocalReconnectSession, DocumentTransportError> {
        open_installed_with_selection(
            &self.verifier,
            &self.place,
            async { Ok(installed.clone()) },
            LocalWorkspaceStart {
                recovery,
                resume: None,
                bonjour_helper: self.bonjour_helper.clone(),
                browser_passwords_keychain: self.browser_passwords_keychain,
                shell: self.shell.clone(),
            },
            declaration,
            &mut self.job,
            idle_grace,
        )
        .await
    }

    /// Consult the durable device selection only when this workspace needs a
    /// new runtime. The caller supplies the trusted release key.
    pub fn open_selected(
        &mut self,
        pins: impl Future<Output = io::Result<DeviceEnginePins>>,
        public_key: [u8; 44],
        recovery: PathBuf,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> impl Future<Output = Result<LocalReconnectSession, DocumentTransportError>> {
        self.open_selected_for(
            pins,
            public_key,
            LocalWorkspaceStart {
                recovery,
                resume: None,
                bonjour_helper: None,
                browser_passwords_keychain: false,
                shell: None,
            },
            declaration,
            idle_grace,
        )
    }

    pub(crate) async fn open_selected_for(
        &mut self,
        pins: impl Future<Output = io::Result<DeviceEnginePins>>,
        public_key: [u8; 44],
        mut start: LocalWorkspaceStart,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<LocalReconnectSession, DocumentTransportError> {
        let _startup = self.startup.lock().await;
        start.bonjour_helper = self.bonjour_helper.clone();
        start.browser_passwords_keychain = self.browser_passwords_keychain;
        start.shell = self.shell.clone();
        open_installed_with_selection(
            &self.verifier,
            &self.place,
            async move { Ok(pins.await?.selected_installation(public_key).await?) },
            start,
            declaration,
            &mut self.job,
            idle_grace,
        )
        .await
    }
}

pub(crate) fn installed_version(installed: &InstalledEngine) -> VersionInfo {
    release_version(installed.release())
}

type SocketIdentity = (u64, u64, i64, i64);

fn socket_identity(endpoint: &Path) -> io::Result<Option<SocketIdentity>> {
    match std::fs::symlink_metadata(endpoint) {
        Ok(entry) => Ok(Some((
            entry.dev(),
            entry.ino(),
            entry.ctime(),
            entry.ctime_nsec(),
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) use cate_transport::call_method as repair_call;

#[cfg(test)]
mod tests {
    use super::*;
    use cate_foundation::{paths::DataPaths, prepare_private_directory, record_workspace_stop};

    #[tokio::test]
    async fn retry_respects_a_durable_stop_before_selecting_an_engine() {
        let run = cate_test_support::TestRun::new().unwrap();
        let folder = run.root().join("workspace");
        std::fs::create_dir(&folder).unwrap();
        let paths =
            WorkspacePaths::new(&folder, &DataPaths::new(&run.root().join("data")).unwrap())
                .unwrap();
        prepare_private_directory(paths.directory()).unwrap();
        let epoch = EpochId::new("deliberately-stopped").unwrap();
        record_workspace_stop(&paths, &epoch).unwrap();
        let host = LocalWorkspaceHost::new();
        let mut startup = host.reserve(&paths).unwrap();
        let result = startup
            .retry_local_runtime(
                async {
                    panic!("Retry may not select a build for a deliberately stopped workspace")
                },
                ClientDeclaration {
                    kind: Default::default(),
                    public_key: vec![1],
                    name: "Retry fixture".into(),
                    features: vec![],
                },
                Duration::from_secs(5),
            )
            .await;
        assert!(
            matches!(result, Err(DocumentTransportError::WorkspaceStopped(stopped))
            if stopped.epoch == epoch)
        );
        assert!(startup.pid().unwrap().is_none());
    }
}

/// Why a daemon is left as it is; None lets the update replace it.
fn kept_back(readiness: &rpc::Readiness, compatible: bool, confirmed: bool) -> Option<Updated> {
    match readiness {
        rpc::Readiness::Idle => None,
        rpc::Readiness::Busy => (!confirmed).then_some(Updated::Waiting),
        // Others keep using a daemon this version still speaks with.
        rpc::Readiness::Shared if compatible && !confirmed => Some(Updated::Unchanged),
        rpc::Readiness::Shared => Some(Updated::Waiting),
    }
}

#[cfg(test)]
mod kept_back_tests {
    use super::*;

    #[test]
    fn a_daemon_with_work_or_others_is_not_replaced_unasked() {
        for compatible in [false, true] {
            for readiness in [rpc::Readiness::Busy, rpc::Readiness::Shared] {
                assert!(kept_back(&readiness, compatible, false).is_some());
            }
            assert_eq!(kept_back(&rpc::Readiness::Idle, compatible, false), None);
            assert_eq!(kept_back(&rpc::Readiness::Busy, compatible, true), None);
            // Others use it: the person's yes does not end their work.
            assert!(kept_back(&rpc::Readiness::Shared, compatible, true).is_some());
        }
    }
}
