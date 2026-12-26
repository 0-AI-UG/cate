use crate::{
    DeviceEnginePins, DocumentTransportError, InstalledEngineVerifier, LocalReconnectSession,
    LocalRuntimeJobs, RuntimeJob, RuntimeJobEvent, RuntimeJobId,
    local_workspace::{
        LocalWorkspaceStart, check_workspace_stop, installed_runtime_command,
        open_installed_with_selection, overlap,
    },
    machine_install::release_version,
    workspace_connection::{Control, WorkspaceEndpoint},
};
use cate_client::{RuntimeUpdateOrder, runtime_repair_order, runtime_update_order};
use cate_foundation::{InstalledEngine, check_local_runtime_configuration, paths::WorkspacePaths};
use cate_model::EpochId;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo, runtime_rpc as rpc,
};
use cate_transport::{
    Frame, FrameReader, FrameWriter, LocalLaunchSlot, NegotiatedConnection, connect_local,
    connect_or_launch_local, probe_local_runtime,
};
use std::{
    collections::BTreeMap,
    future::Future,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::Mutex as AsyncMutex,
    time::Instant,
};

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
        let endpoint = paths.socket();
        let mut startups = self
            .startups
            .lock()
            .map_err(|_| io::Error::other("runtime startup lock unavailable"))?;
        startups.retain(|_, startup| startup.strong_count() != 0);
        let startup = startups
            .get(&endpoint)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let startup = Arc::new(AsyncMutex::new(()));
                startups.insert(endpoint, Arc::downgrade(&startup));
                startup
            });
        Ok(LocalWorkspaceStartup {
            paths: paths.clone(),
            startup,
            job: self.jobs.reserve(paths)?,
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
    pub async fn finish_exit(&mut self) -> io::Result<Vec<Child>> {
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
    paths: WorkspacePaths,
    job: RuntimeJob,
    verifier: InstalledEngineVerifier,
    bonjour_helper: Option<PathBuf>,
    browser_passwords_keychain: bool,
    shell: Option<std::sync::Arc<crate::RuntimeShell>>,
    startup: Arc<AsyncMutex<()>>,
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
        let endpoint = self.paths.socket();
        self.job.check_endpoint(&endpoint)?;
        check_workspace_stop(&self.paths, None).await?;
        let stream =
            match probe_local_runtime(&endpoint, Instant::now() + Duration::from_secs(5)).await {
                Ok(()) => connect_local(&endpoint).await?,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    check_local_runtime_configuration(&self.paths, idle_grace)?;
                    if let Some(overlap) = overlap(&self.paths).await? {
                        return Err(DocumentTransportError::WorkspaceOverlap(overlap));
                    }
                    let installed = installed.await?;
                    self.paths
                        .external_data_directory(installed.installation_root())?;
                    let lease = self.verifier.verify_for_start(&installed).await?;
                    let mut command = installed_runtime_command(
                        &lease,
                        &self.paths,
                        idle_grace,
                        self.bonjour_helper.as_deref(),
                        self.browser_passwords_keychain,
                        self.shell.as_deref(),
                    )?;
                    // Stop may have completed while we were verifying the build.
                    check_workspace_stop(&self.paths, None).await?;
                    match connect_or_launch_local(&endpoint, &mut command, &mut self.job).await {
                        Ok(stream) => stream,
                        Err(error) => {
                            check_workspace_stop(&self.paths, None).await?;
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
        let endpoint = self.paths.socket();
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
        self.paths
            .external_data_directory(installed.installation_root())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = installed_runtime_command(
            &lease,
            &self.paths,
            idle_grace,
            self.bonjour_helper.as_deref(),
            self.browser_passwords_keychain,
            self.shell.as_deref(),
        )?;
        self.require_vacant_recovery_endpoint()?;
        client.retry().map_err(io::Error::other)?;
        let stream = cate_transport::connect_or_launch_local(
            &self.paths.socket(),
            &mut command,
            &mut self.job,
        )
        .await?;
        client.reconnect_on(stream)?;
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
        let endpoint = self.paths.socket();
        self.job.check_endpoint(&endpoint)?;
        if self.job.has_candidate()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "runtime update needs a fresh startup job",
            ));
        }
        progress(Progress::Checking);
        let session = client.update_session(&WorkspaceEndpoint::Local(endpoint.clone().into()))?;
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
        let readiness = session
            .runtime_request::<rpc::UpdateReadiness>(&())
            .await
            .map_err(io::Error::other)?;
        if readiness.epoch != epoch {
            return Err(io::Error::other("runtime epoch changed during update"));
        }
        match readiness.readiness {
            rpc::Readiness::Shared => return Ok(Result::Shared),
            rpc::Readiness::Busy if confirmed_epoch.is_none() => return Ok(Result::Busy),
            rpc::Readiness::Idle | rpc::Readiness::Busy => {}
        }
        progress(Progress::Verifying);
        self.paths
            .external_data_directory(installed.installation_root())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = installed_runtime_command(
            &lease,
            &self.paths,
            idle_grace,
            self.bonjour_helper.as_deref(),
            self.browser_passwords_keychain,
            self.shell.as_deref(),
        )?;
        let old_socket = socket_identity(&endpoint)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "live runtime socket unavailable")
        })?;
        session.persist().await.map_err(io::Error::other)?;
        self.job.check_endpoint(&endpoint)?;
        progress(Progress::Stopping);
        let commit = rpc::UpdateCommit {
            expected_epoch: epoch.clone(),
        };
        let outcome = if confirmed_epoch.is_some() {
            session
                .runtime_request::<rpc::CommitConfirmedUpdate>(&commit)
                .await
        } else {
            session
                .runtime_request::<rpc::CommitIdleUpdate>(&commit)
                .await
        };
        match outcome.map_err(io::Error::other)? {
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
        let endpoint = self.paths.socket();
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
        let connection = client.dial_repair(&endpoint.clone().into(), peer).await?;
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
        self.paths
            .external_data_directory(installed.installation_root())?;
        let lease = self
            .verifier
            .verify_for_start(installed)
            .await
            .map_err(io::Error::other)?;
        let mut command = installed_runtime_command(
            &lease,
            &self.paths,
            idle_grace,
            self.bonjour_helper.as_deref(),
            self.browser_passwords_keychain,
            self.shell.as_deref(),
        )?;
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
        let endpoint = self.paths.socket();
        client.retry().map_err(io::Error::other)?;
        tokio::time::timeout(Duration::from_secs(10), async {
            while socket_identity(&endpoint)? == Some(old_socket) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "old runtime release deadline"))??;
        progress(Progress::Launching);
        let stream =
            cate_transport::connect_or_launch_local(&endpoint, command, &mut self.job).await?;
        self.job.check_endpoint(&endpoint)?;
        client.reconnect_on(stream)?;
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
    pub async fn open(
        &mut self,
        installed: &InstalledEngine,
        recovery: PathBuf,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<LocalReconnectSession, DocumentTransportError> {
        open_installed_with_selection(
            &self.verifier,
            &self.paths,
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
            &self.paths,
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

pub(crate) async fn repair_call<M: RpcMethod>(
    read: &mut FrameReader<impl AsyncRead + Unpin>,
    write: &mut FrameWriter<impl AsyncWrite + Unpin>,
    id: u64,
    params: &M::Params,
) -> io::Result<Option<M::Output>> {
    let request = Frame::Control(M::request(id, params).map_err(io::Error::other)?);
    tokio::time::timeout(
        Duration::from_millis(u64::from(M::SPEC.timeout_ms)),
        async {
            write.enqueue(&request)?;
            write.flush().await?;
            let Some(Frame::Control(Message::Response {
                id: response,
                reply,
            })) = read.next_frame().await?
            else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "runtime repair reply missing",
                ));
            };
            if response != id {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected runtime repair reply ID",
                ));
            }
            match reply {
                Reply::Ok(value) => M::decode_output(value).map(Some).map_err(io::Error::other),
                Reply::Error(error) if error.code == RpcErrorCode::MethodNotFound => Ok(None),
                Reply::Error(error) => Err(io::Error::other(format!(
                    "runtime repair refused: {:?}",
                    error.code
                ))),
            }
        },
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "runtime repair reply deadline"))?
}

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
