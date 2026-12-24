use crate::{
    DocumentTransportError, IdleUpdateProgress, IdleUpdateResult, LocalDocumentSession,
    LocalReconnectSession, SshAskpassClient,
    machine_folders::{bounded_machine_output, machine_error_message},
    machine_install::{MachineBinary, install, release_version},
    ssh_askpass::machine_command,
    workspace_connection::{Control, WorkspaceEndpoint},
    workspace_host::{RepairOutcome, repair_call},
};
use cate_client::{RuntimeUpdateOrder, runtime_repair_order, runtime_update_order};
use cate_foundation::{VerifiedEngineRelease, WorkspaceStopped};
use cate_model::EpochId;
use cate_protocol::{
    ClientDeclaration, MACHINE_ENGINE_MISSING_EXIT, MACHINE_RUNTIME_MISSING_EXIT, VersionInfo,
    machine_folders::{
        MACHINE_WORKSPACE_OVERLAP_EXIT, MACHINE_WORKSPACE_STOPPED_EXIT, MAX_OVERLAP_REPLY_BYTES,
        MAX_STOP_REPLY_BYTES, MachineOverlapReply, MachineStopReply, canonical_machine_path,
    },
    runtime_rpc as rpc,
};
use cate_transport::{NegotiatedConnection, machine::MachineTarget};
use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, Join, join},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{Instant, sleep_until, timeout_at},
};

/// The injected machine command and its Unix paths. The bootstrap engine is
/// already available on the machine and is trusted by the caller.
pub struct MachineWorkspaceLauncher {
    pub target: MachineTarget,
    pub launcher: PathBuf,
    pub bootstrap: String,
    pub askpass: Option<SshAskpassClient>,
    pub workspace: String,
    pub data_root: String,
    pub install_root: String,
    pub idle_timeout_seconds: std::num::NonZeroU16,
}

pub(crate) type MachineStream = Join<ChildStdout, ChildStdin>;
pub type MachineConnection = NegotiatedConnection<MachineStream>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MachineWorkspaceEndpoint {
    pub(crate) target: MachineTarget,
    pub(crate) launcher: PathBuf,
    pub(crate) bootstrap: String,
    pub(crate) askpass: Option<SshAskpassClient>,
    pub(crate) workspace: String,
    pub(crate) data_root: String,
}

impl MachineWorkspaceEndpoint {
    fn existing_command(&self) -> io::Result<Command> {
        bridge_command(
            &self.target,
            &self.launcher,
            &self.bootstrap,
            &[
                "bridge",
                "--existing-only",
                "--data-root",
                &self.data_root,
                "--",
                &self.workspace,
            ],
            self.askpass.as_ref(),
        )
    }

    pub(crate) async fn dial(
        &self,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<MachineBridge> {
        self.probe(declaration, deadline)
            .await?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "machine runtime absent"))
    }

    async fn probe(
        &self,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Option<MachineBridge>> {
        let result = connect_bridge(
            self.existing_command()?,
            declaration,
            deadline,
            MACHINE_RUNTIME_MISSING_EXIT,
            Some(&self.target),
        )
        .await;
        self.report_stop(result, deadline).await
    }

    async fn report_stop(
        &self,
        result: io::Result<Option<MachineBridge>>,
        deadline: Instant,
    ) -> io::Result<Option<MachineBridge>> {
        let Err(error) = result else {
            return result;
        };
        if !error
            .get_ref()
            .is_some_and(|inner| inner.is::<MachineStoppedExit>())
        {
            return Err(error);
        }
        let command = machine_command(
            &self.target,
            &self.launcher,
            &self.bootstrap,
            &[
                "inspect",
                "--workspace-stop",
                "--data-root",
                &self.data_root,
                "--",
                &self.workspace,
            ],
            self.askpass.as_ref(),
        )?;
        let bytes = bounded_machine_output(
            &self.target,
            command,
            MAX_STOP_REPLY_BYTES,
            deadline,
            "machine stop",
        )
        .await?;
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid machine workspace stop reply",
            )
        };
        let reply: MachineStopReply = cate_protocol::decode_json(&bytes).map_err(|_| invalid())?;
        if reply.workspace != self.workspace || !canonical_machine_path(&reply.workspace) {
            return Err(invalid());
        }
        let epoch = reply.stopped.ok_or(error)?;
        Err(io::Error::other(WorkspaceStopped { epoch }))
    }

    pub(crate) async fn spawn(&self, deadline: Instant) -> io::Result<(Child, MachineStream)> {
        spawn_bridge(self.existing_command()?, deadline).await
    }
}

/// The established bridge owns its command. Dropping it kills only that
/// command. The detached workspace runtime retains its own lifetime policy.
pub struct MachineBridge {
    child: Child,
    connection: MachineConnection,
}

impl MachineBridge {
    pub fn peer_version(&self) -> &VersionInfo {
        self.connection.peer_version()
    }

    /// Keep the child alongside the framed connection for its full lifetime.
    pub fn into_parts(self) -> (Child, MachineConnection) {
        (self.child, self.connection)
    }
}

impl MachineWorkspaceLauncher {
    /// Open a machine workspace with the same document, bulk and reconnect
    /// driver as a local workspace. The caller supplies the session's journal.
    pub async fn open_session(
        &self,
        mut session: LocalDocumentSession,
        release: &VerifiedEngineRelease,
        release_key: &[u8; 44],
        binary: &Path,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> Result<LocalReconnectSession, DocumentTransportError> {
        session.disconnect();
        let bridge = self
            .open(release, release_key, binary, declaration.clone(), deadline)
            .await?;
        self.adopt_bridge(session, declaration, bridge)
    }

    pub(crate) async fn probe(
        &self,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Option<MachineBridge>> {
        self.machine_endpoint().probe(declaration, deadline).await
    }

    pub(crate) fn adopt_bridge(
        &self,
        session: LocalDocumentSession,
        declaration: ClientDeclaration,
        bridge: MachineBridge,
    ) -> Result<LocalReconnectSession, DocumentTransportError> {
        let (child, connection) = bridge.into_parts();
        LocalReconnectSession::adopt(
            session,
            self.endpoint(),
            declaration,
            Control::new(connection, Some(child)),
            None,
        )
    }

    /// Replace an older idle machine runtime using the session's admitted
    /// control connection. The caller supplies the signed release and deadline.
    pub async fn update_idle(
        &self,
        client: &mut LocalReconnectSession,
        release: &VerifiedEngineRelease,
        release_key: &[u8; 44],
        binary: &Path,
        deadline: Instant,
        progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<IdleUpdateResult> {
        self.update(
            client,
            (release, &MachineBinary::Local(binary.to_owned())),
            release_key,
            deadline,
            None,
            progress,
        )
        .await
    }

    pub(crate) async fn update(
        &self,
        client: &mut LocalReconnectSession,
        (release, binary): (&VerifiedEngineRelease, &MachineBinary),
        release_key: &[u8; 44],
        deadline: Instant,
        approved_epoch: Option<&EpochId>,
        mut progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<IdleUpdateResult> {
        use IdleUpdateProgress as Progress;
        use IdleUpdateResult as Result;

        let session = client.update_session(&self.endpoint())?;
        progress(Progress::Checking);
        let current = session
            .peer_version()
            .ok_or_else(|| io::Error::other("workspace version unavailable"))?
            .clone();
        let target = release_version(release);
        match runtime_update_order(&current, &target) {
            RuntimeUpdateOrder::Current => return Ok(Result::Current),
            RuntimeUpdateOrder::NewerRuntime => return Ok(Result::NewerRuntime),
            RuntimeUpdateOrder::Unknown => {
                return Err(io::Error::other("cannot order runtime releases"));
            }
            RuntimeUpdateOrder::Replace => {}
        }
        if current.compatibility_with(&target) != Some(cate_protocol::Compatibility::Compatible) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "requested engine is incompatible with this workspace",
            ));
        }
        let epoch = session
            .core()
            .projection()
            .ok_or_else(|| io::Error::other("workspace epoch unavailable"))?
            .confirmed()
            .epoch
            .clone();
        if approved_epoch.is_some_and(|approved| approved != &epoch) {
            return Err(io::Error::other(
                "runtime epoch changed since update approval",
            ));
        }
        let readiness = timeout_at(
            deadline,
            session.runtime_request::<rpc::UpdateReadiness>(&()),
        )
        .await
        .map_err(|_| update_timeout())?
        .map_err(io::Error::other)?;
        if readiness.epoch != epoch {
            return Err(io::Error::other("runtime epoch changed during update"));
        }
        match readiness.readiness {
            rpc::Readiness::Shared => return Ok(Result::Shared),
            rpc::Readiness::Busy if approved_epoch.is_none() => return Ok(Result::Busy),
            rpc::Readiness::Busy | rpc::Readiness::Idle => {}
        }
        progress(Progress::Verifying);
        let bridge = self
            .stage_replacement((release, binary), release_key, deadline)
            .await?;
        timeout_at(deadline, session.persist())
            .await
            .map_err(|_| update_timeout())?
            .map_err(io::Error::other)?;
        progress(Progress::Stopping);
        if Instant::now() >= deadline {
            return Err(update_timeout());
        }
        let commit = rpc::UpdateCommit {
            expected_epoch: epoch.clone(),
        };
        let outcome = timeout_at(deadline, async {
            if approved_epoch.is_some() {
                session
                    .runtime_request::<rpc::CommitConfirmedUpdate>(&commit)
                    .await
            } else {
                session
                    .runtime_request::<rpc::CommitIdleUpdate>(&commit)
                    .await
            }
        })
        .await
        .map_err(|_| update_timeout())?
        .map_err(io::Error::other)?;
        match outcome {
            rpc::UpdateOutcome::Shared => return Ok(Result::Shared),
            rpc::UpdateOutcome::Busy => return Ok(Result::Busy),
            rpc::UpdateOutcome::StaleEpoch => {
                return Err(io::Error::other("runtime epoch changed during update"));
            }
            rpc::UpdateOutcome::Committed => {}
        }

        Self::finish_replacement(
            client,
            (&current, &epoch),
            &target,
            bridge,
            deadline,
            progress,
        )
        .await
    }

    pub(crate) async fn repair(
        &self,
        client: &mut LocalReconnectSession,
        (peer, approved_epoch): (&VersionInfo, Option<&EpochId>),
        (release, binary): (&VerifiedEngineRelease, &MachineBinary),
        release_key: &[u8; 44],
        deadline: Instant,
        mut progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<RepairOutcome> {
        use IdleUpdateProgress as Progress;
        use IdleUpdateResult as Result;
        let target = release_version(release);
        if target.compatibility_with(&VersionInfo::default())
            != Some(cate_protocol::Compatibility::Compatible)
            || runtime_repair_order(peer, &target) != RuntimeUpdateOrder::Replace
        {
            return Ok(RepairOutcome::Finished(Result::RepairUnsupported));
        }
        client.check_repair(&self.endpoint(), peer)?;
        progress(Progress::Checking);
        let bridge = self
            .machine_endpoint()
            .dial(client.declaration().clone(), deadline)
            .await?;
        let (child, connection) = bridge.into_parts();
        if connection.peer_version() != peer
            || connection.compatibility() != cate_protocol::Compatibility::RecoveryOnly
        {
            return Err(io::Error::other(
                "runtime changed before repair; reconnect to inspect its version",
            ));
        }
        let (mut read, mut write) = connection.into_parts();
        let Some(status) = timeout_at(
            deadline,
            repair_call::<rpc::RepairReadiness>(&mut read, &mut write, 1, &()),
        )
        .await
        .map_err(|_| update_timeout())??
        else {
            return Ok(RepairOutcome::Finished(Result::RepairUnsupported));
        };
        if approved_epoch.is_some_and(|approved| approved != &status.epoch) {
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
        let replacement = self
            .stage_replacement((release, binary), release_key, deadline)
            .await?;
        timeout_at(deadline, client.persist())
            .await
            .map_err(|_| update_timeout())?
            .map_err(io::Error::other)?;
        progress(Progress::Stopping);
        if Instant::now() >= deadline {
            return Err(update_timeout());
        }
        let commit = rpc::UpdateCommit {
            expected_epoch: status.epoch.clone(),
        };
        let outcome = timeout_at(deadline, async {
            if approved_epoch.is_some() {
                repair_call::<rpc::CommitConfirmedRepair>(&mut read, &mut write, 2, &commit).await
            } else {
                repair_call::<rpc::CommitIdleRepair>(&mut read, &mut write, 2, &commit).await
            }
        })
        .await
        .map_err(|_| update_timeout())??;
        match outcome {
            Some(rpc::UpdateOutcome::Shared) => return Ok(RepairOutcome::Finished(Result::Shared)),
            Some(rpc::UpdateOutcome::Busy) => return Ok(RepairOutcome::Busy(status.epoch)),
            Some(rpc::UpdateOutcome::StaleEpoch) => {
                return Err(io::Error::other("runtime epoch changed during repair"));
            }
            Some(rpc::UpdateOutcome::Committed) => {}
            None => return Ok(RepairOutcome::Finished(Result::RepairUnsupported)),
        }
        drop((read, write, child));
        Self::finish_replacement(
            client,
            (peer, &status.epoch),
            &target,
            replacement,
            deadline,
            progress,
        )
        .await
        .map(RepairOutcome::Finished)
    }

    async fn stage_replacement<'a>(
        &'a self,
        (release, binary): (&'a VerifiedEngineRelease, &MachineBinary),
        release_key: &[u8; 44],
        deadline: Instant,
    ) -> io::Result<impl Fn() -> io::Result<Command> + use<'a>> {
        let key = encoded_key(release_key);
        let build = &release.manifest().build;
        // Validate the replacement command before staging or stopping the runtime.
        self.command("bridge", build, &key)?;
        install(
            &mut self.command("install-engine", build, &key)?,
            release,
            binary,
            deadline,
        )
        .await?;
        Ok(move || self.command("bridge", build, &key))
    }

    async fn finish_replacement(
        client: &mut LocalReconnectSession,
        (current, epoch): (&VersionInfo, &EpochId),
        target: &VersionInfo,
        bridge: impl Fn() -> io::Result<Command> + Send,
        deadline: Instant,
        mut progress: impl FnMut(IdleUpdateProgress),
    ) -> io::Result<IdleUpdateResult> {
        use IdleUpdateProgress as Progress;
        let declaration = client.declaration().clone();
        client.retry().map_err(io::Error::other)?;
        progress(Progress::Launching);
        let replacement = loop {
            match connect_bridge(
                bridge()?,
                declaration.clone(),
                deadline,
                MACHINE_ENGINE_MISSING_EXIT,
                None,
            )
            .await
            {
                Ok(Some(bridge)) if bridge.peer_version() == target => break bridge,
                Ok(Some(bridge)) if bridge.peer_version() == current => {}
                Ok(Some(_)) => {
                    return Err(io::Error::other(
                        "unexpected engine answered during replacement",
                    ));
                }
                Ok(None) => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "staged machine engine missing",
                    ));
                }
                // The old runtime can release the endpoint during the bridge's handshake.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                    ) => {}
                Err(error) => return Err(error),
            }
            sleep_until(deadline.min(Instant::now() + Duration::from_millis(100))).await;
        };
        let (child, connection) = replacement.into_parts();
        let control = Control::new(connection, Some(child));
        client.reconnect_with(Box::pin(async move { Ok(control) }))?;
        progress(Progress::Synchronizing);
        client.wait_for_replacement(epoch, target, deadline).await?;
        Ok(IdleUpdateResult::Updated)
    }

    /// Connect first. Upload only when the machine host explicitly reports
    /// that the selected build is absent. The client declaration and protocol
    /// remain identical across SSH, WSL and the native workspace session.
    pub async fn open(
        &self,
        release: &VerifiedEngineRelease,
        release_key: &[u8; 44],
        binary: &Path,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<MachineBridge> {
        self.open_artifact(
            release,
            release_key,
            &MachineBinary::Local(binary.to_owned()),
            declaration,
            deadline,
            None,
        )
        .await
    }

    pub(crate) async fn open_artifact(
        &self,
        release: &VerifiedEngineRelease,
        release_key: &[u8; 44],
        binary: &MachineBinary,
        declaration: ClientDeclaration,
        deadline: Instant,
        resume: Option<&EpochId>,
    ) -> io::Result<MachineBridge> {
        let build = &release.manifest().build;
        let key = encoded_key(release_key);
        let bridge = || self.selected_command("bridge", build, &key, resume);
        if let Some(open) = self
            .connect_for_start(bridge()?, declaration.clone(), deadline)
            .await?
        {
            return Ok(open);
        }
        install(
            &mut self.command("install-engine", build, &key)?,
            release,
            binary,
            deadline,
        )
        .await?;
        self.connect_for_start(bridge()?, declaration, deadline)
            .await?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "machine engine missing after successful installation",
                )
            })
    }

    async fn connect_for_start(
        &self,
        command: Command,
        declaration: ClientDeclaration,
        deadline: Instant,
    ) -> io::Result<Option<MachineBridge>> {
        match connect_bridge(
            command,
            declaration,
            deadline,
            MACHINE_ENGINE_MISSING_EXIT,
            Some(&self.target),
        )
        .await
        {
            Err(error)
                if error
                    .get_ref()
                    .is_some_and(|inner| inner.is::<MachineOverlapExit>()) =>
            {
                let command = machine_command(
                    &self.target,
                    &self.launcher,
                    &self.bootstrap,
                    &[
                        "inspect",
                        "--workspace-overlap",
                        "--data-root",
                        &self.data_root,
                        "--",
                        &self.workspace,
                    ],
                    self.askpass.as_ref(),
                )?;
                let bytes = bounded_machine_output(
                    &self.target,
                    command,
                    MAX_OVERLAP_REPLY_BYTES,
                    deadline,
                    "machine overlap",
                )
                .await?;
                let invalid = || {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid machine workspace overlap reply",
                    )
                };
                let reply: MachineOverlapReply =
                    cate_protocol::decode_json(&bytes).map_err(|_| invalid())?;
                let Some(overlap) = reply.overlap else {
                    return Err(error);
                };
                if !overlap.valid_for(&self.workspace) {
                    return Err(invalid());
                }
                Err(io::Error::new(io::ErrorKind::AlreadyExists, overlap))
            }
            result => self.machine_endpoint().report_stop(result, deadline).await,
        }
    }

    fn endpoint(&self) -> WorkspaceEndpoint {
        WorkspaceEndpoint::Machine(self.machine_endpoint())
    }

    fn machine_endpoint(&self) -> MachineWorkspaceEndpoint {
        MachineWorkspaceEndpoint {
            target: self.target.clone(),
            launcher: self.launcher.clone(),
            bootstrap: self.bootstrap.clone(),
            askpass: self.askpass.clone(),
            workspace: self.workspace.clone(),
            data_root: self.data_root.clone(),
        }
    }

    fn command(&self, verb: &str, build: &str, key: &str) -> io::Result<Command> {
        self.selected_command(verb, build, key, None)
    }

    fn selected_command(
        &self,
        verb: &str,
        build: &str,
        key: &str,
        resume: Option<&EpochId>,
    ) -> io::Result<Command> {
        if [&self.workspace, &self.data_root, &self.install_root]
            .into_iter()
            .any(|path| !path.starts_with('/'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "machine paths must be absolute",
            ));
        }
        if self.idle_timeout_seconds.get() > 3600 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid machine idle timeout",
            ));
        }
        let idle = self.idle_timeout_seconds.to_string();
        let mut args = vec![
            verb,
            "--data-root",
            self.data_root.as_str(),
            "--install-root",
            self.install_root.as_str(),
            "--build",
            build,
            "--release-key",
            key,
        ];
        if verb == "bridge" {
            args.extend(["--idle-timeout-seconds", &idle]);
            if let Some(epoch) = resume {
                args.extend(["--resume-stopped", epoch.as_str()]);
            }
        }
        args.extend(["--", &self.workspace]);
        let command = if verb == "bridge" {
            bridge_command
        } else {
            machine_command
        };
        command(
            &self.target,
            &self.launcher,
            &self.bootstrap,
            &args,
            self.askpass.as_ref(),
        )
    }
}

fn encoded_key(key: &[u8; 44]) -> String {
    key.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn update_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "machine update deadline")
}

async fn connect_bridge(
    mut command: Command,
    declaration: ClientDeclaration,
    deadline: Instant,
    missing_exit: u8,
    machine: Option<&MachineTarget>,
) -> io::Result<Option<MachineBridge>> {
    if deadline <= Instant::now() {
        return Err(bridge_timeout());
    }
    if !declaration.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid machine client declaration",
        ));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    // Keep the first diagnostics for a failure message and drain the rest so
    // the remote side never blocks on a full pipe.
    let diagnostics = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut kept = Vec::new();
            let mut chunk = [0; 4096];
            while let Ok(read) = stderr.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                let room = MAX_BRIDGE_DIAGNOSTICS.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..read.min(room)]);
            }
            kept
        })
    });
    let connected = async {
        let stream = bridge_stream(&mut child, deadline).await?;
        NegotiatedConnection::connect_machine(stream, VersionInfo::default(), declaration, deadline)
            .await
    };
    match connected.await {
        Ok(connection) => Ok(Some(MachineBridge { child, connection })),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
            ) =>
        {
            let status = timeout_at(deadline, child.wait())
                .await
                .map_err(|_| bridge_timeout())??;
            if status.code() == Some(i32::from(missing_exit)) {
                return Ok(None);
            }
            if status.code() == Some(i32::from(MACHINE_WORKSPACE_OVERLAP_EXIT)) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    MachineOverlapExit,
                ));
            }
            if status.code() == Some(i32::from(MACHINE_WORKSPACE_STOPPED_EXIT)) {
                return Err(io::Error::other(MachineStoppedExit));
            }
            let stderr = match diagnostics {
                Some(task) => timeout_at(deadline, task)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            let message = machine
                .and_then(|machine| {
                    machine_error_message(machine, &String::from_utf8_lossy(&stderr))
                })
                .unwrap_or_else(|| format!("machine bridge exited with {status}: {error}"));
            Err(io::Error::new(error.kind(), message))
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug)]
struct MachineOverlapExit;

impl std::fmt::Display for MachineOverlapExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("machine workspace startup overlaps an active root")
    }
}

impl std::error::Error for MachineOverlapExit {}

#[derive(Debug)]
struct MachineStoppedExit;

impl std::fmt::Display for MachineStoppedExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("machine workspace stop was reported by the bridge")
    }
}

impl std::error::Error for MachineStoppedExit {}

/// Printed by the remote shell right before it starts the engine bridge.
/// Anything before it on stdout (an SSH login banner, MOTD or profile
/// output) is not part of the framed protocol.
const BRIDGE_MARK: &[u8] = b"cate-machine-bridge-1\n";
const MAX_LOGIN_OUTPUT: usize = 64 * 1024;
const MAX_BRIDGE_DIAGNOSTICS: usize = 16 * 1024;

/// A bridge command that announces [`BRIDGE_MARK`] and then becomes the
/// engine, with the same arguments `machine_command` would pass.
fn bridge_command(
    target: &MachineTarget,
    launcher: &Path,
    bootstrap: &str,
    args: &[&str],
    askpass: Option<&SshAskpassClient>,
) -> io::Result<Command> {
    let mut marked = vec![
        "-c",
        "printf '%s\\n' cate-machine-bridge-1; exec \"$0\" \"$@\"",
        bootstrap,
    ];
    marked.extend_from_slice(args);
    machine_command(target, launcher, "/bin/sh", &marked, askpass)
}

/// Skips the login output before [`BRIDGE_MARK`] and returns the framed
/// stream. A command that exits first reports `UnexpectedEof`, so its exit
/// status still explains it.
async fn bridge_stream(child: &mut Child, deadline: Instant) -> io::Result<MachineStream> {
    let mut output = child.stdout.take().expect("piped bridge output");
    timeout_at(deadline, skip_login_output(&mut output))
        .await
        .map_err(|_| bridge_timeout())??;
    Ok(join(
        output,
        child.stdin.take().expect("piped bridge input"),
    ))
}

async fn skip_login_output(output: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    let mut seen = Vec::new();
    let mut byte = [0];
    // Byte reads leave every frame byte after the mark in the pipe.
    while !seen.ends_with(BRIDGE_MARK) {
        if seen.len() > MAX_LOGIN_OUTPUT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "machine login output is too large",
            ));
        }
        if output.read(&mut byte).await? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "machine bridge closed before starting",
            ));
        }
        seen.push(byte[0]);
    }
    Ok(())
}

async fn spawn_bridge(
    mut command: Command,
    deadline: Instant,
) -> io::Result<(Child, MachineStream)> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stream = bridge_stream(&mut child, deadline).await?;
    Ok((child, stream))
}

fn bridge_timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "machine bridge startup deadline")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn login_output_before_the_bridge_mark_is_skipped() {
        let mut output: &[u8] =
            b"Welcome to fixture\nLast login: today\ncate-machine-bridge-1\n\x01frame";
        skip_login_output(&mut output).await.unwrap();
        assert_eq!(output, b"\x01frame");
        let mut clean: &[u8] = b"cate-machine-bridge-1\n\x01";
        skip_login_output(&mut clean).await.unwrap();
        assert_eq!(clean, b"\x01");
        let mut closed: &[u8] = b"banner only\n";
        let error = skip_login_output(&mut closed).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn the_bridge_command_announces_the_mark_before_the_engine() {
        let command = bridge_command(
            &MachineTarget::Ssh(cate_transport::machine::SshTarget {
                destination: "fixture".into(),
                port: None,
                identity_file: None,
                jump: None,
            }),
            Path::new("/usr/bin/ssh"),
            "/opt/cate/engine",
            &["bridge", "--", "/work"],
            None,
        )
        .unwrap();
        let remote = command
            .as_std()
            .get_args()
            .last()
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            remote,
            "exec '/bin/sh' '-c' 'printf '\\''%s\\n'\\'' cate-machine-bridge-1; exec \"$0\" \"$@\"' '/opt/cate/engine' 'bridge' '--' '/work'"
        );
        assert!(BRIDGE_MARK.starts_with(b"cate-machine-bridge-1"));
    }
}
