use crate::local_workspace::{LocalWorkspaceStart, attach_local_workspace};
use crate::{
    ConnectionProblem, DeviceEnginePins, DeviceSshMachines, DocumentTransportError,
    EngineFeedPoller, IdleUpdateProgress, IdleUpdateResult, LocalDocumentSession,
    LocalReconnectProgress, LocalReconnectSession, LocalWorkspaceHost, LocalWorkspaceStartup,
    MachineWorkspaceLauncher,
    machine_install::{MachineBinary, MachineReleaseSelection, release_version},
    workspace_host::{LocalPlace, RepairOutcome, installed_version},
};
use cate_client::{
    ConnectionAttempt, ConnectionFailure, ReconnectError, ReconnectState, RuntimeUpdateOrder,
    runtime_release_is_older, runtime_repair_order,
};
use cate_foundation::{InstalledEngine, VerifiedEngineRelease, paths::WorkspacePaths};
use cate_model::EpochId;
use cate_protocol::{ClientDeclaration, VersionInfo};
use cate_transport::machine::MachineTarget;
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, timeout_at},
};

/// How long a runtime may be gone before this device starts it again. Another
/// client's update replaces it within this time.
const RUNTIME_MISSED: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum SelectedWorkspaceProgress {
    Connection(LocalReconnectProgress),
    Updating(IdleUpdateProgress),
    /// A selection that does not upgrade the connected release yields None.
    UpdateFinished(io::Result<Option<IdleUpdateResult>>),
    HistoryRecorded(io::Result<bool>),
}

/// Approval ends retaining work in this workspace before restarting it.
/// A prompt belongs to one connection and the signed build shown to the user.
#[derive(Debug, Clone)]
pub struct BusyUpdatePrompt(Arc<UpdateVersions>);

#[derive(Debug)]
struct UpdateVersions {
    current: Option<VersionInfo>,
    target: VersionInfo,
    every_workspace: bool,
}

impl PartialEq for BusyUpdatePrompt {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for BusyUpdatePrompt {}

impl BusyUpdatePrompt {
    fn new(current: Option<&VersionInfo>, target: VersionInfo) -> Self {
        Self(Arc::new(UpdateVersions {
            current: current.cloned(),
            target,
            every_workspace: false,
        }))
    }

    /// The engine serves every workspace of this computer.
    fn for_every_workspace(mut self, every: bool) -> Self {
        if let Some(versions) = Arc::get_mut(&mut self.0) {
            versions.every_workspace = every;
        }
        self
    }

    pub fn every_workspace(&self) -> bool {
        self.0.every_workspace
    }

    /// The version that runs now.
    pub fn current(&self) -> Option<&VersionInfo> {
        self.0.current.as_ref()
    }

    pub fn target(&self) -> &VersionInfo {
        &self.0.target
    }
}

/// Recovery authority from a failed local activation after the old runtime
/// released its endpoint. A prompt belongs to that exact update attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRecoveryPrompt {
    failed: VersionInfo,
    previous: VersionInfo,
    epoch: EpochId,
    job: crate::RuntimeJobId,
}

impl EngineRecoveryPrompt {
    pub fn previous(&self) -> &VersionInfo {
        &self.previous
    }
}

enum LocalUpdateFollowup {
    Busy(Box<PendingBusyUpdate>),
    Recover(Box<EngineRecoveryPrompt>),
}

struct PendingBusyUpdate {
    prompt: BusyUpdatePrompt,
    attempt: ConnectionAttempt,
    epoch: EpochId,
    installed: InstalledEngine,
    repair_peer: Option<VersionInfo>,
}

impl PendingBusyUpdate {
    fn new(
        client: &LocalReconnectSession,
        attempt: ConnectionAttempt,
        epoch: EpochId,
        installed: InstalledEngine,
        repair_peer: Option<VersionInfo>,
    ) -> Self {
        Self {
            prompt: BusyUpdatePrompt::new(
                repair_peer.as_ref().or(client.session().peer_version()),
                installed_version(&installed),
            )
            .for_every_workspace(client.on_machine().is_some()),
            attempt,
            epoch,
            installed,
            repair_peer,
        }
    }
}

enum UpdateMode {
    Workspace {
        attempt: ConnectionAttempt,
        approved_epoch: Option<EpochId>,
    },
    Repair {
        attempt: ConnectionAttempt,
        peer: VersionInfo,
        approved_epoch: Option<EpochId>,
    },
}

type HistoryWrite = Pin<Box<dyn Future<Output = io::Result<bool>> + Send>>;

type SelectionFuture = Pin<Box<dyn Future<Output = io::Result<DeviceEnginePins>> + Send>>;
type Selection = Arc<dyn Fn() -> SelectionFuture + Send + Sync>;
type UpdateResult<P> = (
    LocalReconnectSession,
    io::Result<Option<IdleUpdateResult>>,
    Option<P>,
);

struct AutomaticUpdate<P> {
    work: Pin<Box<dyn Future<Output = UpdateResult<P>> + Send>>,
    progress: mpsc::UnboundedReceiver<IdleUpdateProgress>,
    completed: Option<UpdateResult<P>>,
}

impl<P> AutomaticUpdate<P> {
    async fn next_stage(&mut self) -> Option<IdleUpdateProgress> {
        if self.completed.is_none() {
            tokio::select! {
                biased;
                Some(stage) = self.progress.recv() => return Some(stage),
                done = &mut self.work => self.completed = Some(done),
            }
        }
        self.progress.try_recv().ok()
    }
}

/// Desktop workspace loop for the installed release selected by the device.
/// The connection is available between updates. Drive `step` to receive each
/// restart stage and recover the same connection after completion or refusal.
pub struct LocalSelectedWorkspace {
    place: LocalPlace,
    client: Option<LocalReconnectSession>,
    selection: Selection,
    public_key: [u8; 44],
    idle_grace: Duration,
    checked: Option<ConnectionAttempt>,
    feed_updates: Option<watch::Receiver<Option<VersionInfo>>>,
    history: Option<HistoryWrite>,
    seen_feed: Option<VersionInfo>,
    update: Option<AutomaticUpdate<LocalUpdateFollowup>>,
    busy: Option<PendingBusyUpdate>,
    recover: Option<Box<EngineRecoveryPrompt>>,
    skipped_release: Option<VersionInfo>,
    /// While it is open this workspace updates its computer's daemon.
    _held: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
}

impl LocalWorkspaceHost {
    /// Connect first. Read the device selection for a cold launch or an older
    /// live connection; a selection error on the latter is a workspace update
    /// result and leaves the compatible connection with the caller.
    pub async fn open_selected<
        F: Future<Output = io::Result<DeviceEnginePins>> + Send + 'static,
    >(
        &self,
        paths: &WorkspacePaths,
        pins: impl Fn() -> F + Send + Sync + 'static,
        public_key: [u8; 44],
        recovery: PathBuf,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<LocalSelectedWorkspace, DocumentTransportError> {
        Box::pin(self.open_selected_for(
            &LocalPlace::folder(paths.clone()),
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
        ))
        .await
    }

    pub(crate) async fn open_selected_for<
        F: Future<Output = io::Result<DeviceEnginePins>> + Send + 'static,
    >(
        &self,
        place: &LocalPlace,
        pins: impl Fn() -> F + Send + Sync + 'static,
        public_key: [u8; 44],
        start: LocalWorkspaceStart,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<LocalSelectedWorkspace, DocumentTransportError> {
        let selection: Selection = Arc::new(move || Box::pin(pins()));
        let mut startup = self.reserve_at(place)?;
        let client = startup
            .open_selected_for(
                async { selection().await },
                public_key,
                start,
                declaration,
                idle_grace,
            )
            .await?;
        Ok(LocalSelectedWorkspace::with_client(
            place, client, selection, public_key, idle_grace,
        ))
    }

    /// Open using the poller's device selection and receive subsequent
    /// changes while driving the existing workspace loop.
    pub async fn open_feed_selected(
        &self,
        paths: &WorkspacePaths,
        feed: &EngineFeedPoller,
        recovery: PathBuf,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<LocalSelectedWorkspace, DocumentTransportError> {
        let updates = feed.subscribe();
        let pins = feed.pins.clone();
        let mut workspace = self
            .open_selected(
                paths,
                move || std::future::ready(Ok(pins.clone())),
                feed.public_key(),
                recovery,
                declaration,
                idle_grace,
            )
            .await?;
        workspace.track_feed(Some(updates));
        Ok(workspace)
    }
}

impl LocalSelectedWorkspace {
    fn with_client(
        place: &LocalPlace,
        client: LocalReconnectSession,
        selection: Selection,
        public_key: [u8; 44],
        idle_grace: Duration,
    ) -> Self {
        Self {
            place: place.clone(),
            client: Some(client),
            selection,
            public_key,
            idle_grace,
            checked: None,
            feed_updates: None,
            history: None,
            seen_feed: None,
            update: None,
            busy: None,
            recover: None,
            skipped_release: None,
            _held: None,
        }
    }

    pub(crate) fn hold_computer(&mut self, held: Option<tokio::sync::OwnedRwLockReadGuard<()>>) {
        self._held = held;
    }

    /// Connects to the runtime already serving `paths` and starts none.
    pub(crate) async fn attach_selected<
        F: Future<Output = io::Result<DeviceEnginePins>> + Send + 'static,
    >(
        place: &LocalPlace,
        pins: impl Fn() -> F + Send + Sync + 'static,
        public_key: [u8; 44],
        recovery: PathBuf,
        declaration: ClientDeclaration,
        idle_grace: Duration,
    ) -> Result<Self, DocumentTransportError> {
        let client = attach_local_workspace(place, recovery, declaration).await?;
        Ok(Self::with_client(
            place,
            client,
            Arc::new(move || Box::pin(pins())),
            public_key,
            idle_grace,
        ))
    }

    pub(crate) fn runtime_id(&self) -> &str {
        self.place.paths.runtime_id()
    }

    pub(crate) fn workspace_path(&self) -> &Path {
        self.place.paths.workspace()
    }

    pub(crate) fn track_feed(&mut self, updates: Option<watch::Receiver<Option<VersionInfo>>>) {
        self.feed_updates = updates;
    }

    pub(crate) fn track_history(
        &mut self,
        write: impl Future<Output = io::Result<bool>> + Send + 'static,
    ) {
        self.history = Some(Box::pin(write));
    }

    pub fn client(&self) -> Option<&LocalReconnectSession> {
        self.client.as_ref()
    }

    pub fn client_mut(&mut self) -> Option<&mut LocalReconnectSession> {
        self.client.as_mut()
    }

    /// An explicit retry redials the same document driver at once. If the
    /// local runtime is unreachable, that dial may start the installed engine.
    pub fn retry_connection(
        &mut self,
        host: &LocalWorkspaceHost,
    ) -> Result<(), DocumentTransportError> {
        let problem = self.connection_problem();
        let retrying = self
            .client
            .as_ref()
            .is_some_and(|client| client.outage().is_some());
        if problem.is_none() && !retrying {
            return Ok(());
        }
        let starts = retrying || matches!(problem, Some(ConnectionProblem::Unreachable { .. }));
        self.client
            .as_mut()
            .expect("connection with a problem")
            .retry()
            .map_err(io::Error::other)?;
        if starts {
            self.start_with_next_dial(host)?;
        }
        Ok(())
    }

    /// The next attempt connects to the runtime, or starts the installed
    /// engine when none answers.
    fn start_with_next_dial(
        &mut self,
        host: &LocalWorkspaceHost,
    ) -> Result<(), DocumentTransportError> {
        self.follow_client()?;
        // An attached runtime that ended leaves the workspace to the daemon.
        if self.place.attached && ended(self.place.address.socket()) {
            self.place = LocalPlace::machine(self.place.paths.clone())?;
            let address = self.place.address.clone();
            self.client
                .as_mut()
                .expect("workspace connection")
                .moved_to(address);
        }
        let mut startup = host.reserve_at(&self.place)?;
        let selection = Arc::clone(&self.selection);
        let public_key = self.public_key;
        let idle_grace = self.idle_grace;
        let client = self.client.as_mut().expect("workspace connection");
        let declaration = client.declaration().clone();
        client.dial_next_with(Box::pin(async move {
            let installed =
                async move { Ok(selection().await?.selected_installation(public_key).await?) };
            startup
                .retry_local_runtime(installed, declaration, idle_grace)
                .await
                .map_err(|error| match error {
                    // Another try may find an engine; until then nothing runs.
                    DocumentTransportError::Installation(_)
                    | DocumentTransportError::EngineMetadata(_) => DocumentTransportError::Io(
                        io::Error::new(io::ErrorKind::NotFound, error.to_string()),
                    ),
                    error => error,
                })
        }));
        Ok(())
    }

    pub fn engine_recovery_prompt(&self) -> Option<&EngineRecoveryPrompt> {
        self.recover.as_deref()
    }

    pub async fn recover_engine(
        &mut self,
        host: &LocalWorkspaceHost,
        displayed: &EngineRecoveryPrompt,
    ) -> io::Result<()> {
        if self.recover.as_deref() != Some(displayed) || self.update.is_some() {
            return Err(io::Error::other("The engine recovery request expired."));
        }
        if host.candidate_pid(displayed.job)?.is_some() {
            return Err(io::Error::other("The replacement engine has not exited."));
        }
        let build_id =
            |version: &VersionInfo| version.build.as_ref().and_then(|build| build.id.clone());
        let previous = build_id(&displayed.previous)
            .ok_or_else(|| io::Error::other("The previous engine has no signed build identity."))?;
        let failed = build_id(&displayed.failed)
            .ok_or_else(|| io::Error::other("The failed engine has no signed build identity."))?;
        let mut startup = host.reserve_at(&self.place)?;
        startup.require_vacant_recovery_endpoint()?;
        let pins = (self.selection)().await?;
        let previous = pins.installed_build(self.public_key, previous).await?;
        if installed_version(&previous) != displayed.previous {
            return Err(io::Error::other(
                "The previous engine differs from the reviewed build.",
            ));
        }
        let client = self.client.as_mut().expect("workspace connection");
        if matches!(client.state(), ReconnectState::Live { .. }) {
            return Err(io::Error::other(
                "The workspace already has a live runtime.",
            ));
        }
        pins.restore_selection(host.engine_verifier(), &failed, &previous)
            .await?;
        host.refuse_build(&failed);
        self.skipped_release = Some(displayed.failed.clone());
        self.recover = None;
        let reopened = startup
            .reopen_recovered(client, &previous, &displayed.epoch, self.idle_grace)
            .await;
        self.follow_client()?;
        reopened
    }

    /// Where the client went when the daemon took over an attached runtime.
    fn follow_client(&mut self) -> io::Result<()> {
        if self.place.attached
            && (self.client.as_ref()).is_some_and(|client| !client.has_successor())
        {
            self.place = LocalPlace::machine(self.place.paths.clone())?;
        }
        Ok(())
    }

    /// A terminal connection failure that no automatic update or pending
    /// decision is handling. An incompatible connection first gets its repair
    /// check unless the device feed has no selection to check against.
    pub fn connection_problem(&self) -> Option<ConnectionProblem> {
        if self.update.is_some() || self.busy.is_some() {
            return None;
        }
        let client = self.client.as_ref()?;
        let checking = self.feed_updates.is_none() || self.seen_feed.is_some();
        if checking && unchecked_incompatibility(client, self.checked) {
            return None;
        }
        client.connection_problem()
    }

    pub fn busy_update_prompt(&self) -> Option<&BusyUpdatePrompt> {
        if let Some(updates) = &self.feed_updates
            && *updates.borrow() != self.seen_feed
        {
            return None;
        }
        let pending = self.busy.as_ref()?;
        let client = self.client.as_ref()?;
        let current = if pending.repair_peer.is_some() {
            client.incompatible_attempt() == Some(pending.attempt)
        } else {
            client.state()
                == (ReconnectState::Live {
                    attempt: pending.attempt,
                })
                && live_epoch(client) == Some(&pending.epoch)
        };
        current.then_some(&pending.prompt)
    }

    /// Apply the user's answer to the displayed prompt. An approval schedules
    /// the confirmed update on the same driver that reported the busy result.
    pub fn decide_busy_update(
        &mut self,
        host: &LocalWorkspaceHost,
        prompt: &BusyUpdatePrompt,
        approved: bool,
    ) -> io::Result<()> {
        if self.busy_update_prompt() != Some(prompt) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "busy update prompt expired",
            ));
        }
        if approved {
            let job = host.reserve_at(&self.place)?;
            let pending = self.busy.take().expect("matched busy update prompt");
            let mode = match pending.repair_peer {
                Some(peer) => UpdateMode::Repair {
                    attempt: pending.attempt,
                    peer,
                    approved_epoch: Some(pending.epoch),
                },
                None => UpdateMode::Workspace {
                    attempt: pending.attempt,
                    approved_epoch: Some(pending.epoch),
                },
            };
            self.start_update(job, mode, std::future::ready(Ok(Some(pending.installed))));
        } else {
            self.busy = None;
        }
        Ok(())
    }

    /// Check the selected build once per connection and whenever the device
    /// feed publishes a different selection. Canceling a step retains its job.
    pub async fn step(
        &mut self,
        host: &LocalWorkspaceHost,
    ) -> Result<SelectedWorkspaceProgress, ReconnectError> {
        while self.update.is_none() {
            if let Err(error) = self.follow_client() {
                eprintln!("cate-desktop: following the workspace to the daemon: {error}");
            }
            if let Some(updates) = &mut self.feed_updates {
                let latest = updates.borrow_and_update();
                if *latest != self.seen_feed {
                    self.seen_feed = latest.clone();
                    self.checked = None;
                    self.busy = None;
                }
            }
            // The shown workspace's runtime died: it starts again by itself. A
            // failed update first asks which engine to start.
            if self.recover.is_none()
                && self
                    .client
                    .as_ref()
                    .is_some_and(|client| client.misses_runtime(RUNTIME_MISSED))
                && let Err(error) = self.start_with_next_dial(host)
            {
                eprintln!("cate-desktop: starting the workspace runtime again: {error}");
            }
            let client = self.client.as_mut().expect("workspace connection");
            if let Some(event) = record_workspace_history(client, &mut self.history).await {
                return Ok(event);
            }
            let previously_checked = self.checked;
            let next = match &self.seen_feed {
                Some(target) => check_update(client, &mut self.checked, target),
                None if self.feed_updates.is_some() => Ok(None),
                None => check_update(client, &mut self.checked, &VersionInfo::default()),
            };
            if self.checked != previously_checked {
                self.busy = None;
            }
            let (mode, older) = match next {
                Ok(Some(candidate)) => candidate,
                Ok(None) => {
                    let progress = if let Some(updates) = &mut self.feed_updates {
                        tokio::select! {
                            biased;
                            Ok(()) = updates.changed() => continue,
                            progress = client.step() => progress,
                        }
                    } else {
                        client.step().await
                    };
                    return progress.map(SelectedWorkspaceProgress::Connection);
                }
                Err(outcome) => {
                    return Ok(SelectedWorkspaceProgress::UpdateFinished(Ok(Some(outcome))));
                }
            };
            let job = match host.reserve_at(&self.place) {
                Ok(job) => job,
                Err(error) => return Ok(SelectedWorkspaceProgress::UpdateFinished(Err(error))),
            };
            let selection = Arc::clone(&self.selection);
            let public_key = self.public_key;
            let skipped_release = self.skipped_release.clone();
            self.start_update(job, mode, async move {
                let installed = selection().await?.selected_installation(public_key).await?;
                let target = installed_version(&installed);
                Ok((skipped_release.as_ref() != Some(&target)
                    && older
                        .as_ref()
                        .is_none_or(|current| runtime_release_is_older(current, &target)))
                .then_some(installed))
            });
        }
        let update = self.update.as_mut().expect("workspace update");
        if let Some(stage) = update.next_stage().await {
            return Ok(SelectedWorkspaceProgress::Updating(stage));
        }
        let (client, result, followup) =
            update.completed.take().expect("completed workspace update");
        self.client = Some(client);
        self.update = None;
        if let Err(error) = self.follow_client() {
            eprintln!("cate-desktop: following the workspace to the daemon: {error}");
        }
        match followup {
            Some(LocalUpdateFollowup::Busy(busy)) => self.busy = Some(*busy),
            Some(LocalUpdateFollowup::Recover(recover)) => {
                self.busy = None;
                self.recover = Some(recover);
            }
            None => self.busy = None,
        }
        Ok(SelectedWorkspaceProgress::UpdateFinished(result))
    }

    fn start_update(
        &mut self,
        mut job: LocalWorkspaceStartup,
        mode: UpdateMode,
        selection: impl Future<Output = io::Result<Option<InstalledEngine>>> + Send + 'static,
    ) {
        let mut client = self.client.take().expect("workspace connection");
        self.recover = None;
        let idle_grace = self.idle_grace;
        let (report, progress) = mpsc::unbounded_channel();
        let work = Box::pin(async move {
            let mut followup = None;
            let result = async {
                let Some(installed) = selection.await? else {
                    return Ok(None);
                };
                let emit = |stage| {
                    // The fixed update stages are bounded by the transaction.
                    let _ = report.send(stage);
                };
                match mode {
                    UpdateMode::Workspace {
                        attempt,
                        approved_epoch,
                    } => {
                        let previous = client.session().peer_version().cloned();
                        let epoch = live_epoch(&client).cloned();
                        let mut launching = false;
                        let update = job
                            .update(
                                &mut client,
                                &installed,
                                idle_grace,
                                approved_epoch.as_ref(),
                                |stage| {
                                    launching |= stage == IdleUpdateProgress::Launching;
                                    emit(stage);
                                },
                            )
                            .await;
                        if update.is_err()
                            && launching
                            && let (Some(previous), Some(epoch)) = (previous, epoch)
                            && previous
                                .build
                                .as_ref()
                                .is_some_and(|build| build.id.is_some())
                        {
                            followup = Some(LocalUpdateFollowup::Recover(Box::new(
                                EngineRecoveryPrompt {
                                    failed: installed_version(&installed),
                                    previous,
                                    epoch,
                                    job: job.id(),
                                },
                            )));
                        }
                        let result = update?;
                        if result == IdleUpdateResult::Busy
                            && let Some(epoch) = live_epoch(&client).cloned()
                        {
                            followup = Some(LocalUpdateFollowup::Busy(Box::new(
                                PendingBusyUpdate::new(&client, attempt, epoch, installed, None),
                            )));
                        }
                        Ok(Some(result))
                    }
                    UpdateMode::Repair {
                        attempt,
                        peer,
                        approved_epoch,
                    } => {
                        let result = job
                            .repair(
                                &mut client,
                                &peer,
                                &installed,
                                idle_grace,
                                approved_epoch.as_ref(),
                                emit,
                            )
                            .await?;
                        match result {
                            RepairOutcome::Finished(result) => Ok(Some(result)),
                            RepairOutcome::Busy(epoch) => {
                                followup = Some(LocalUpdateFollowup::Busy(Box::new(
                                    PendingBusyUpdate::new(
                                        &client,
                                        attempt,
                                        epoch,
                                        installed,
                                        Some(peer),
                                    ),
                                )));
                                Ok(Some(IdleUpdateResult::Busy))
                            }
                        }
                    }
                }
            }
            .await;
            (client, result, followup)
        });
        self.update = Some(AutomaticUpdate {
            work,
            progress,
            completed: None,
        });
    }
}

async fn record_workspace_history(
    client: &LocalReconnectSession,
    pending: &mut Option<HistoryWrite>,
) -> Option<SelectedWorkspaceProgress> {
    if !matches!(client.state(), ReconnectState::Live { .. }) {
        return None;
    }
    let result = pending.as_mut()?.await;
    *pending = None;
    Some(SelectedWorkspaceProgress::HistoryRecorded(result))
}

fn check_update(
    client: &LocalReconnectSession,
    checked: &mut Option<ConnectionAttempt>,
    target: &VersionInfo,
) -> Result<Option<(UpdateMode, Option<VersionInfo>)>, IdleUpdateResult> {
    match client.state() {
        ReconnectState::Live { attempt } if *checked != Some(attempt) => {
            *checked = Some(attempt);
            Ok(client
                .session()
                .peer_version()
                .filter(|peer| runtime_release_is_older(peer, target))
                .map(|current| {
                    (
                        UpdateMode::Workspace {
                            attempt,
                            approved_epoch: None,
                        },
                        Some(current.clone()),
                    )
                }))
        }
        ReconnectState::Blocked {
            reason: ConnectionFailure::Incompatible,
        } => {
            let Some(attempt) = client
                .incompatible_attempt()
                .filter(|attempt| *checked != Some(*attempt))
            else {
                return Ok(None);
            };
            *checked = Some(attempt);
            let Some(DocumentTransportError::Incompatible(peer)) = client.failure() else {
                return Err(IdleUpdateResult::RepairUnsupported);
            };
            match runtime_repair_order(peer, target) {
                RuntimeUpdateOrder::Replace => Ok(Some((
                    UpdateMode::Repair {
                        attempt,
                        peer: peer.clone(),
                        approved_epoch: None,
                    },
                    None,
                ))),
                RuntimeUpdateOrder::NewerRuntime => Err(IdleUpdateResult::NewerRuntime),
                _ => Err(IdleUpdateResult::RepairUnsupported),
            }
        }
        _ => Ok(None),
    }
}

/// Whether the update check has yet to inspect this incompatible attempt.
fn unchecked_incompatibility(
    client: &LocalReconnectSession,
    checked: Option<ConnectionAttempt>,
) -> bool {
    client
        .incompatible_attempt()
        .is_some_and(|attempt| checked != Some(attempt))
}

fn live_epoch(client: &LocalReconnectSession) -> Option<&EpochId> {
    Some(&client.session().core().projection()?.confirmed().epoch)
}

/// The signed release and local artifact selected for the machine's target.
pub struct MachineEngineSelection {
    pub release: VerifiedEngineRelease,
    pub binary: PathBuf,
}

type MachineSelectionFuture =
    Pin<Box<dyn Future<Output = io::Result<MachineReleaseSelection>> + Send>>;
type MachineSelection = Arc<dyn Fn() -> MachineSelectionFuture + Send + Sync>;

struct PendingMachineUpdate {
    prompt: BusyUpdatePrompt,
    attempt: ConnectionAttempt,
    epoch: EpochId,
    selected: MachineReleaseSelection,
    repair_peer: Option<VersionInfo>,
}

impl PendingMachineUpdate {
    fn new(
        client: &LocalReconnectSession,
        attempt: ConnectionAttempt,
        epoch: EpochId,
        selected: MachineReleaseSelection,
        repair_peer: Option<VersionInfo>,
    ) -> Self {
        Self {
            prompt: BusyUpdatePrompt::new(
                repair_peer.as_ref().or(client.session().peer_version()),
                release_version(&selected.release),
            ),
            attempt,
            epoch,
            selected,
            repair_peer,
        }
    }
}

/// Machine workspace owner. Drive `step` to advance the connection and engine
/// updates. Canceling a step retains the work and the same recovery session.
pub struct MachineSelectedWorkspace {
    launcher: Arc<MachineWorkspaceLauncher>,
    client: Option<LocalReconnectSession>,
    selection: MachineSelection,
    public_key: [u8; 44],
    history: Option<HistoryWrite>,
    checked: Option<ConnectionAttempt>,
    update: Option<AutomaticUpdate<PendingMachineUpdate>>,
    busy: Option<PendingMachineUpdate>,
}

impl MachineWorkspaceLauncher {
    /// Attach first and load the engine selection only for a cold workspace
    /// or an older compatible connection. The selector supplies the artifact
    /// for the machine's native target, which can differ from the desktop's.
    pub async fn open_selected<
        F: Future<Output = io::Result<MachineEngineSelection>> + Send + 'static,
    >(
        self,
        session: LocalDocumentSession,
        select: impl Fn() -> F + Send + Sync + 'static,
        public_key: [u8; 44],
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        self.open_with_selection(
            session,
            move || {
                let selection = select();
                async {
                    let selected = selection.await?;
                    Ok(MachineReleaseSelection {
                        release: selected.release,
                        binary: MachineBinary::Local(selected.binary),
                    })
                }
            },
            public_key,
            declaration,
            deadline,
        )
        .await
    }

    pub(crate) async fn open_with_selection<
        F: Future<Output = io::Result<MachineReleaseSelection>> + Send + 'static,
    >(
        self,
        mut session: LocalDocumentSession,
        select: impl Fn() -> F + Send + Sync + 'static,
        public_key: [u8; 44],
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> Result<MachineSelectedWorkspace, DocumentTransportError> {
        session.disconnect();
        let selection: MachineSelection = Arc::new(move || Box::pin(select()));
        let existing = self.probe(declaration.clone(), deadline).await?;
        let bridge = match existing {
            Some(bridge) => bridge,
            None => {
                let selected = timeout_at(deadline, selection()).await.map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "machine engine selection deadline")
                })??;
                self.open_artifact(
                    &selected.release,
                    &public_key,
                    &selected.binary,
                    declaration.clone(),
                    deadline,
                )
                .await?
            }
        };
        let client = self.adopt_bridge(session, declaration, bridge)?;
        Ok(MachineSelectedWorkspace {
            launcher: Arc::new(self),
            client: Some(client),
            selection,
            public_key,
            history: None,
            checked: None,
            update: None,
            busy: None,
        })
    }
}

impl MachineSelectedWorkspace {
    pub(crate) fn machine_data_root(&self) -> &str {
        &self.launcher.data_root
    }
    pub(crate) fn workspace_location(&self) -> (&MachineTarget, &str) {
        (&self.launcher.target, &self.launcher.workspace)
    }

    pub(crate) fn track_history(
        &mut self,
        write: impl Future<Output = io::Result<bool>> + Send + 'static,
    ) {
        self.history = Some(Box::pin(write));
    }

    pub fn client(&self) -> Option<&LocalReconnectSession> {
        self.client.as_ref()
    }

    pub fn client_mut(&mut self) -> Option<&mut LocalReconnectSession> {
        self.client.as_mut()
    }

    /// Record the last folder once the workspace has synchronized.
    pub async fn remember_opened_folder(&self, machines: &DeviceSshMachines) -> io::Result<bool> {
        let MachineTarget::Ssh(target) = &self.launcher.target else {
            return Ok(false);
        };
        if !self
            .client()
            .is_some_and(|client| matches!(client.state(), ReconnectState::Live { .. }))
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "machine workspace has not synchronized",
            ));
        }
        machines
            .remember(target, Some(&self.launcher.workspace))
            .await
    }

    /// A terminal connection failure that no automatic repair or pending
    /// decision is handling.
    pub fn connection_problem(&self) -> Option<ConnectionProblem> {
        if self.update.is_some() || self.busy.is_some() {
            return None;
        }
        let client = self.client.as_ref()?;
        if unchecked_incompatibility(client, self.checked) {
            return None;
        }
        client.connection_problem()
    }

    pub fn busy_update_prompt(&self) -> Option<&BusyUpdatePrompt> {
        let pending = self.busy.as_ref()?;
        let client = self.client.as_ref()?;
        let current = if pending.repair_peer.is_some() {
            client.incompatible_attempt() == Some(pending.attempt)
        } else {
            client.state()
                == (ReconnectState::Live {
                    attempt: pending.attempt,
                })
                && live_epoch(client) == Some(&pending.epoch)
        };
        current.then_some(&pending.prompt)
    }

    pub fn decide_busy_update(
        &mut self,
        prompt: &BusyUpdatePrompt,
        approved: bool,
    ) -> io::Result<()> {
        if self.busy_update_prompt() != Some(prompt) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "busy update prompt expired",
            ));
        }
        let pending = self.busy.take().expect("matched busy update prompt");
        if approved {
            let mode = match pending.repair_peer {
                Some(peer) => UpdateMode::Repair {
                    attempt: pending.attempt,
                    peer,
                    approved_epoch: Some(pending.epoch),
                },
                None => UpdateMode::Workspace {
                    attempt: pending.attempt,
                    approved_epoch: Some(pending.epoch),
                },
            };
            self.start_update(mode, async { Ok(Some(pending.selected)) });
        }
        Ok(())
    }

    pub async fn step(&mut self) -> Result<SelectedWorkspaceProgress, ReconnectError> {
        if self.update.is_none() {
            let client = self.client.as_mut().expect("workspace connection");
            if let Some(event) = record_workspace_history(client, &mut self.history).await {
                return Ok(event);
            }
            let previously_checked = self.checked;
            let next = check_update(client, &mut self.checked, &VersionInfo::default());
            if self.checked != previously_checked {
                self.busy = None;
            }
            let (mode, older) = match next {
                Ok(Some(candidate)) => candidate,
                Ok(None) => {
                    return client
                        .step()
                        .await
                        .map(SelectedWorkspaceProgress::Connection);
                }
                Err(outcome) => {
                    return Ok(SelectedWorkspaceProgress::UpdateFinished(Ok(Some(outcome))));
                }
            };
            let selection = Arc::clone(&self.selection);
            self.start_update(mode, async move {
                let selected = selection().await?;
                Ok(older
                    .as_ref()
                    .is_none_or(|current| {
                        runtime_release_is_older(current, &release_version(&selected.release))
                    })
                    .then_some(selected))
            });
        }
        let update = self.update.as_mut().expect("workspace update");
        if let Some(stage) = update.next_stage().await {
            return Ok(SelectedWorkspaceProgress::Updating(stage));
        }
        let (client, result, busy) = update.completed.take().expect("completed workspace update");
        self.client = Some(client);
        self.busy = busy;
        self.update = None;
        Ok(SelectedWorkspaceProgress::UpdateFinished(result))
    }

    fn start_update(
        &mut self,
        mode: UpdateMode,
        selection: impl Future<Output = io::Result<Option<MachineReleaseSelection>>> + Send + 'static,
    ) {
        let mut client = self.client.take().expect("workspace connection");
        let launcher = Arc::clone(&self.launcher);
        let public_key = self.public_key;
        let (report, progress) = mpsc::unbounded_channel();
        let work = Box::pin(async move {
            let mut busy = None;
            let result = async {
                let deadline = Instant::now() + Duration::from_secs(120);
                let Some(selected) = timeout_at(deadline, selection).await.map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "machine engine selection deadline")
                })??
                else {
                    return Ok(None);
                };
                let emit = |stage| {
                    let _ = report.send(stage);
                };
                let release_and_binary = (&selected.release, &selected.binary);
                match mode {
                    UpdateMode::Workspace {
                        attempt,
                        approved_epoch,
                    } => {
                        let result = launcher
                            .update(
                                &mut client,
                                release_and_binary,
                                &public_key,
                                deadline,
                                approved_epoch.as_ref(),
                                emit,
                            )
                            .await?;
                        if result == IdleUpdateResult::Busy
                            && let Some(epoch) = live_epoch(&client).cloned()
                        {
                            busy = Some(PendingMachineUpdate::new(
                                &client, attempt, epoch, selected, None,
                            ));
                        }
                        Ok(Some(result))
                    }
                    UpdateMode::Repair {
                        attempt,
                        peer,
                        approved_epoch,
                    } => {
                        match launcher
                            .repair(
                                &mut client,
                                (&peer, approved_epoch.as_ref()),
                                release_and_binary,
                                &public_key,
                                deadline,
                                emit,
                            )
                            .await?
                        {
                            RepairOutcome::Finished(result) => Ok(Some(result)),
                            RepairOutcome::Busy(epoch) => {
                                busy = Some(PendingMachineUpdate::new(
                                    &client,
                                    attempt,
                                    epoch,
                                    selected,
                                    Some(peer),
                                ));
                                Ok(Some(IdleUpdateResult::Busy))
                            }
                        }
                    }
                }
            }
            .await;
            (client, result, busy)
        });
        self.update = Some(AutomaticUpdate {
            work,
            progress,
            completed: None,
        });
    }
}

/// Nothing serves `socket` any more.
fn ended(socket: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_err_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::ClientId;
    use cate_test_support::TestRun;
    use cate_transport::{LocalListener, NegotiatedConnection};
    use tokio::time::timeout;

    #[tokio::test]
    async fn incompatible_runtime_is_checked_once_until_a_new_connection_attempt() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("repair.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let target = VersionInfo::default();
        let older = VersionInfo {
            compatibility: target.compatibility - 1,
            product: "0.0.0".into(),
            ..VersionInfo::default()
        };
        let wait = Duration::from_secs(5);
        let server = tokio::spawn({
            let older = older.clone();
            async move {
                for _ in 0..2 {
                    NegotiatedConnection::accept(
                        listener.accept().await.unwrap(),
                        older.clone(),
                        Instant::now() + wait,
                    )
                    .await
                    .unwrap();
                }
            }
        });
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("repair-policy").unwrap()),
            path,
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "repair policy fixture".into(),
                features: vec![],
            },
        );
        let mut checked = None;
        timeout(wait, async {
            for attempt in 0..2 {
                while client.step().await.unwrap() != LocalReconnectProgress::ConnectionFailed {}
                assert!(matches!(
                    check_update(&client, &mut checked, &target).unwrap(),
                    Some((UpdateMode::Repair { peer, approved_epoch: None, .. }, None)) if peer == older
                ));
                assert!(check_update(&client, &mut checked, &target).unwrap().is_none());
                if attempt == 0 {
                    client.retry().unwrap();
                }
            }
            client.stop();
            server.await.unwrap();
        })
        .await
        .expect("the two incompatible handshakes must complete");
    }
}
