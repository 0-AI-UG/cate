use crate::{
    DocumentTransportError, InstalledEngineVerifier, LocalDocumentSession, LocalReconnectSession,
    this_machine::{MachineControl, MachineRoute},
    workspace_connection::{Control, WorkspaceEndpoint, dial_document},
    workspace_host::LocalPlace,
};
use cate_foundation::{
    InstalledEngine, InstalledEngineUse, WorkspaceOverlap, WorkspaceStopped,
    check_local_runtime_configuration, device_id, inspect_workspace_overlap, local_runtime_command,
    paths::WorkspacePaths,
};
use cate_model::{ClientId, EpochId};
use cate_protocol::{ClientDeclaration, VersionInfo, workspaces_rpc};
use cate_transport::{
    LocalClientStream, LocalLaunchSlot, NegotiatedConnection, connect_local,
    connect_or_launch_local, local_runtime_gone, probe_local_runtime,
};
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

pub(crate) struct LocalWorkspaceStart {
    pub recovery: PathBuf,
    pub resume: Option<EpochId>,
    pub bonjour_helper: Option<PathBuf>,
    /// Keep saved Browser passwords in the account's default keychain
    /// (packaged desktop only).
    pub browser_passwords_keychain: bool,
    /// The account shell the composition root resolved for new runtimes.
    pub shell: Option<std::sync::Arc<crate::RuntimeShell>>,
}

/// Test entry: serves the folder with a runtime of its own, which the app
/// never starts. Connect first. Only missing/refusing runtimes need the selected signed engine
/// verified by a bounded worker before recovery creation or runtime start.
/// An admitted worker retains probe ownership after cancellation.
pub fn open_installed_local_workspace<S: LocalLaunchSlot + ?Sized>(
    verifier: &InstalledEngineVerifier,
    paths: &WorkspacePaths,
    installed: &InstalledEngine,
    recovery_directory: PathBuf,
    declaration: ClientDeclaration,
    launched: &mut S,
    idle_grace: Duration,
) -> impl Future<Output = Result<LocalReconnectSession, DocumentTransportError>> {
    let place = LocalPlace::folder(paths.clone());
    let verifier = verifier.clone();
    let installed = installed.clone();
    async move {
        open_installed_with_selection(
            &verifier,
            &place,
            async move { Ok(installed) },
            LocalWorkspaceStart {
                recovery: recovery_directory,
                resume: None,
                bonjour_helper: None,
                browser_passwords_keychain: false,
                shell: None,
            },
            declaration,
            launched,
            idle_grace,
        )
        .await
    }
}

pub(crate) async fn open_installed_with_selection<S: LocalLaunchSlot + ?Sized>(
    verifier: &InstalledEngineVerifier,
    place: &LocalPlace,
    select: impl Future<Output = Result<InstalledEngine, DocumentTransportError>>,
    start: LocalWorkspaceStart,
    declaration: ClientDeclaration,
    launched: &mut S,
    idle_grace: Duration,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    if place.on_machine() {
        return Box::pin(open_on_machine(
            verifier,
            place,
            select,
            start,
            declaration,
            launched,
        ))
        .await;
    }
    let paths = &place.paths;
    launched.check_endpoint(&paths.socket())?;
    check_local_runtime_configuration(paths, idle_grace)?;
    validate_client(paths, &start.recovery, &declaration)?;
    check_workspace_stop(paths, start.resume.as_ref()).await?;
    match probe_local_runtime(&paths.socket(), Instant::now() + Duration::from_secs(5)).await {
        Ok(()) => {
            if start.resume.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "stopped runtime is still releasing its endpoint",
                )
                .into());
            }
            launched.check_endpoint(&paths.socket())?;
            check_local_runtime_configuration(paths, idle_grace)?;
            // The connection keeps the runtime while the document opens.
            let connected =
                async { negotiate(connect_local(&paths.socket()).await?, &declaration).await };
            match connected.await {
                Ok(connection) => {
                    let session = open_document(paths, start.recovery, &declaration).await?;
                    return adopt(session, place, declaration, launched, connection);
                }
                // It stopped since the probe; a new one starts below.
                Err(error) if local_runtime_gone(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) if local_runtime_gone(&error) => {}
        Err(error) => return Err(error.into()),
    }
    if place.attached {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The workspace's runtime just ended. Open it again.",
        )
        .into());
    }
    let installed = select.await?;
    paths.external_data_directory(installed.installation_root())?;
    let lease = verifier.verify_for_start(&installed).await?;
    let mut command = installed_runtime_command(
        &lease,
        place,
        idle_grace,
        start.bonjour_helper.as_deref(),
        start.browser_passwords_keychain,
        start.shell.as_deref(),
    )?;
    if let Some(epoch) = &start.resume {
        command.args(["--resume-stopped", epoch.as_str()]);
    }
    open_with_command(place, &mut command, start.recovery, declaration, launched).await
}

/// A connection to the daemon of this computer, or None when none runs.
pub(crate) async fn reach_machine(
    place: &LocalPlace,
    declaration: &ClientDeclaration,
) -> io::Result<Option<MachineControl>> {
    let socket = place.address.socket();
    let reached = async {
        probe_local_runtime(socket, Instant::now() + Duration::from_secs(5)).await?;
        MachineControl::connect(socket, declaration.clone()).await
    };
    match reached.await {
        Ok(machine) => Ok(Some(machine)),
        // It stopped since the probe, or none runs.
        Err(error) if local_runtime_gone(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Put the folder on the list of the daemon of this computer; false when none
/// runs. One that stops before it answers is as good as none: a daemon goes
/// two seconds after its last workspace closed, which a new open can meet.
pub(crate) async fn add_to_running(
    place: &LocalPlace,
    declaration: &ClientDeclaration,
) -> Result<bool, DocumentTransportError> {
    let Some(mut machine) = Box::pin(reach_machine(place, declaration)).await? else {
        return Ok(false);
    };
    match machine.add(&place.paths).await {
        Ok(()) => {}
        Err(DocumentTransportError::Io(error)) if local_runtime_gone(&error) => return Ok(false),
        Err(error) => return Err(error),
    }
    machine.leave().await;
    Ok(true)
}

/// Open a folder as a workspace of the machine's daemon, starting the
/// selected engine when none runs.
async fn open_on_machine<S: LocalLaunchSlot + ?Sized>(
    verifier: &InstalledEngineVerifier,
    place: &LocalPlace,
    select: impl Future<Output = Result<InstalledEngine, DocumentTransportError>>,
    start: LocalWorkspaceStart,
    declaration: ClientDeclaration,
    launched: &mut S,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    let socket = place.address.socket().to_owned();
    launched.check_endpoint(&socket)?;
    validate_client(&place.paths, &start.recovery, &declaration)?;
    // Each half is a function of its own: together their temporaries do not
    // fit a thread's stack in a debug build.
    let session = Box::pin(add_to_machine(
        verifier,
        place,
        select,
        &start,
        &declaration,
        launched,
    ))
    .await?;
    Box::pin(join_on_machine(
        place,
        session,
        start.recovery,
        declaration,
        launched,
    ))
    .await
}

/// Reach the daemon, starting one when none runs, and put the folder on its
/// list. The recovery state is checked before a process starts for it, and
/// none is made for a folder the machine refuses.
async fn add_to_machine<S: LocalLaunchSlot + ?Sized>(
    verifier: &InstalledEngineVerifier,
    place: &LocalPlace,
    select: impl Future<Output = Result<InstalledEngine, DocumentTransportError>>,
    start: &LocalWorkspaceStart,
    declaration: &ClientDeclaration,
    launched: &mut S,
) -> Result<Option<Box<LocalDocumentSession>>, DocumentTransportError> {
    let paths = &place.paths;
    if Box::pin(add_to_running(place, declaration)).await? {
        return Ok(None);
    }
    let installed = select.await?;
    paths.external_data_directory(installed.installation_root())?;
    let lease = verifier.verify_for_start(&installed).await?;
    let mut command = installed_runtime_command(
        &lease,
        place,
        Duration::ZERO,
        start.bonjour_helper.as_deref(),
        start.browser_passwords_keychain,
        start.shell.as_deref(),
    )?;
    let session =
        Box::new(Box::pin(open_document(paths, start.recovery.clone(), declaration)).await?);
    let stream = connect_or_launch_local(place.address.socket(), &mut command, launched).await?;
    let mut machine = MachineControl::over(stream, declaration.clone()).await?;
    machine.add(paths).await?;
    machine.leave().await;
    Ok(Some(session))
}

async fn join_on_machine<S: LocalLaunchSlot + ?Sized>(
    place: &LocalPlace,
    session: Option<Box<LocalDocumentSession>>,
    recovery: PathBuf,
    declaration: ClientDeclaration,
    launched: &mut S,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    let paths = &place.paths;
    let session = match session {
        Some(session) => session,
        None => Box::new(Box::pin(open_document(paths, recovery, &declaration)).await?),
    };
    let connection = Box::pin(dial_document(
        &place.address,
        declaration.clone(),
        Some(paths.workspace()),
    ))
    .await?;
    launched.check_endpoint(place.address.socket())?;
    adopt(*session, place, declaration, launched, connection)
}

pub(crate) fn installed_runtime_command(
    lease: &InstalledEngineUse,
    place: &LocalPlace,
    idle_grace: Duration,
    bonjour_helper: Option<&Path>,
    browser_passwords_keychain: bool,
    shell: Option<&crate::RuntimeShell>,
) -> io::Result<std::process::Command> {
    let mut command = if place.on_machine() {
        lease.detached_machine_command(place.paths.data_root())?
    } else {
        lease.detached_runtime_command(&place.paths, idle_grace)?
    };
    runtime_environment(
        &mut command,
        bonjour_helper,
        browser_passwords_keychain,
        shell,
    );
    Ok(command)
}

/// What this desktop gives a runtime it starts.
pub(crate) fn runtime_environment(
    command: &mut std::process::Command,
    bonjour_helper: Option<&Path>,
    browser_passwords_keychain: bool,
    shell: Option<&crate::RuntimeShell>,
) {
    if let Some(helper) = bonjour_helper {
        command.env(cate_foundation::INSTALLED_BONJOUR_HELPER_ENV, helper);
    }
    if browser_passwords_keychain {
        command.arg("--browser-passwords-default-keychain");
    }
    if let Some(shell) = shell {
        shell.apply(command);
    }
}

/// Test entry, as `serve <folder>` is: the app never starts such a runtime.
///
/// Open caller-selected native storage and connect/start a local runtime using
/// a caller-supplied trusted engine executable. This does not discover accounts,
/// verify/install artifacts, infer client features, or grant workspace trust.
///
/// `launched` is the caller's persistent startup-job slot. It retains the exact
/// candidate across cancellation/errors and must be reaped independently of the
/// returned connection. Dropping a client does not own workspace process stop.
/// A successful return is synchronizing or blocked on version compatibility.
/// The caller drives the returned session before using workspace operations.
pub async fn open_local_workspace<S: LocalLaunchSlot + ?Sized>(
    paths: &WorkspacePaths,
    executable: &Path,
    recovery_directory: PathBuf,
    declaration: ClientDeclaration,
    launched: &mut S,
    idle_grace: Duration,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    launched.check_endpoint(&paths.socket())?;
    check_workspace_stop(paths, None).await?;
    let mut command = local_runtime_command(paths, executable, idle_grace)?;
    open_with_command(
        &LocalPlace::folder(paths.clone()),
        &mut command,
        recovery_directory,
        declaration,
        launched,
    )
    .await
}

async fn open_with_command<S: LocalLaunchSlot + ?Sized>(
    place: &LocalPlace,
    command: &mut std::process::Command,
    recovery_directory: PathBuf,
    declaration: ClientDeclaration,
    launched: &mut S,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    let paths = &place.paths;
    launched.check_endpoint(&paths.socket())?;
    if let Some(overlap) = overlap(paths).await? {
        return Err(DocumentTransportError::WorkspaceOverlap(overlap));
    }
    let session = open_document(paths, recovery_directory, &declaration).await?;
    let stream = match connect_or_launch_local(&paths.socket(), command, launched).await {
        Ok(stream) => stream,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            // Another workspace may have opened between our first observation
            // and the runtime's authoritative registration check.
            if let Ok(Some(overlap)) = overlap(paths).await {
                return Err(DocumentTransportError::WorkspaceOverlap(overlap));
            }
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    };
    launched.check_endpoint(&paths.socket())?;
    let connection = negotiate(stream, &declaration).await?;
    adopt(session, place, declaration, launched, connection)
}

/// Connects to the runtime already serving the folder and starts none. On the
/// machine a workspace that is closed stays closed.
pub(crate) async fn attach_local_workspace(
    place: &LocalPlace,
    recovery_directory: PathBuf,
    declaration: ClientDeclaration,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    let paths = &place.paths;
    let connection = if place.on_machine() {
        let socket = place.address.socket();
        let listed = MachineRoute::Local(socket.to_owned())
            .call::<workspaces_rpc::List>(declaration.clone(), &())
            .await?;
        if !listed
            .workspaces
            .iter()
            .any(|entry| entry.open && entry.id == paths.runtime_id())
        {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the workspace is closed").into());
        }
        None
    } else {
        Some(connect_local(&paths.socket()).await?)
    };
    let session = open_document(paths, recovery_directory, &declaration).await?;
    let connection = match connection {
        Some(stream) => negotiate(stream, &declaration).await?,
        None => dial_document(&place.address, declaration.clone(), Some(paths.workspace())).await?,
    };
    let mut client = LocalReconnectSession::adopt(
        session,
        WorkspaceEndpoint::Local(place.address.clone()),
        declaration,
        Control::new(connection, None),
        Some(paths.clone()),
    )?;
    place.follow(&mut client)?;
    Ok(client)
}

pub(crate) async fn read_stop(paths: &WorkspacePaths) -> io::Result<Option<WorkspaceStopped>> {
    let paths = paths.clone();
    tokio::task::spawn_blocking(move || {
        cate_foundation::read_workspace_stop(&paths).map_err(io::Error::other)
    })
    .await
    .map_err(io::Error::other)?
}

pub(crate) async fn check_workspace_stop(
    paths: &WorkspacePaths,
    resume: Option<&EpochId>,
) -> Result<(), DocumentTransportError> {
    match (read_stop(paths).await?, resume) {
        (Some(stopped), Some(expected)) if &stopped.epoch == expected => Ok(()),
        (Some(stopped), None) => Err(DocumentTransportError::WorkspaceStopped(stopped)),
        (None, None) => Ok(()),
        _ => {
            Err(io::Error::new(io::ErrorKind::InvalidInput, "workspace stop epoch changed").into())
        }
    }
}

pub(crate) async fn overlap(paths: &WorkspacePaths) -> io::Result<Option<WorkspaceOverlap>> {
    let paths = paths.clone();
    match tokio::task::spawn_blocking(move || inspect_workspace_overlap(&paths))
        .await
        .map_err(io::Error::other)?
    {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        result => result,
    }
}

fn validate_client(
    paths: &WorkspacePaths,
    directory: &Path,
    declaration: &ClientDeclaration,
) -> Result<PathBuf, DocumentTransportError> {
    if !declaration.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid local client declaration",
        )
        .into());
    }
    Ok(paths.external_data_directory(directory)?)
}
async fn open_document(
    paths: &WorkspacePaths,
    directory: PathBuf,
    declaration: &ClientDeclaration,
) -> Result<LocalDocumentSession, DocumentTransportError> {
    let directory = validate_client(paths, &directory, declaration)?;
    let client = ClientId::new(device_id(&declaration.public_key)).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid local client identity")
    })?;
    // Refuse invalid recovery evidence before starting a workspace runtime.
    let mut session = LocalDocumentSession::open_recoverable_window(
        client,
        paths.runtime_id().to_owned(),
        directory,
    )
    .await?;
    session.enable_trust()?;
    Ok(session)
}
async fn negotiate(
    stream: LocalClientStream,
    declaration: &ClientDeclaration,
) -> io::Result<NegotiatedConnection<LocalClientStream>> {
    NegotiatedConnection::connect_client(
        stream,
        VersionInfo::default(),
        declaration.clone(),
        Instant::now() + Duration::from_secs(5),
    )
    .await
}
fn adopt<S: LocalLaunchSlot + ?Sized>(
    session: LocalDocumentSession,
    place: &LocalPlace,
    declaration: ClientDeclaration,
    launched: &mut S,
    connection: NegotiatedConnection<LocalClientStream>,
) -> Result<LocalReconnectSession, DocumentTransportError> {
    launched.check_endpoint(place.address.socket())?;
    let mut client = LocalReconnectSession::adopt(
        session,
        WorkspaceEndpoint::Local(place.address.clone()),
        declaration,
        Control::new(connection, None),
        Some(place.paths.clone()),
    )?;
    place.follow(&mut client)?;
    Ok(client)
}
