//! The machine's one daemon: its socket, the list of its workspaces and the
//! open ones. A workspace opens when a connection names it and runs on its own
//! thread, so one that fails to open, serve or close never reaches another.
use crate::{
    EngineConfig, EpochSource, LocalRuntime, OsEpochSource,
    machine_runtime::MachineLink,
    machine_socket::MachineSocket,
    server::{Answered, hook_peer},
    workspace::PowerOwner,
};
use cate_protocol::{Compatibility, VersionInfo, workspaces_rpc::WorkspaceRefusal};
use cate_transport::{Admission, Greeting, RpcSession};
use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{net::UnixStream, sync::watch, task::JoinSet, time::Instant};

mod methods;
mod workspaces;
use workspaces::Workspaces;

/// A composition under way, on the workspace's own thread.
pub type Composing = Pin<Box<dyn Future<Output = io::Result<LocalRuntime>>>>;
/// Composes one workspace of the machine, as `start_local_terminals` and what
/// a host adds to it. The configuration names the folder and holds the lease
/// of it instead of a socket.
pub type ComposeWorkspace = Arc<dyn Fn(EngineConfig) -> Composing + Send + Sync>;

/// Connections of the machine whose hello or workspace is still awaited, and
/// those on the machine itself.
const MAX_CONNECTIONS: usize = 128;
const HELLO: Duration = Duration::from_secs(5);
/// How long a workspace and the daemon stay once a connection dropped: it may
/// come back after sleep, a network change or a restarting app.
const GRACE: Duration = Duration::from_secs(5 * 60);

/// The bound daemon. Binding is being this machine's only one.
pub struct MachineDaemon {
    socket: MachineSocket,
    server: bool,
    grace: Duration,
    keep_awake: Option<PathBuf>,
}

impl MachineDaemon {
    /// Take the machine's lock and socket below `data_root`. Call inside a
    /// Tokio runtime; fails with `AddrInUse` while another daemon serves.
    pub fn bind(data_root: &Path) -> io::Result<Self> {
        Ok(Self {
            socket: MachineSocket::bind(data_root)?,
            server: !crate::workspace::this_machine().sleeps,
            grace: GRACE,
            keep_awake: None,
        })
    }

    /// Whether this machine never sleeps, instead of what it says itself.
    pub fn with_server(mut self, server: bool) -> Self {
        self.server = server;
        self
    }

    /// Stay this long, instead of five minutes, once a connection dropped.
    pub fn with_idle_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Hold the machine awake with `program` instead of `caffeinate`.
    pub fn with_keep_awake_program(mut self, program: PathBuf) -> Self {
        self.keep_awake = Some(program);
        self
    }

    /// Serve until `shutdown`, then close every open workspace.
    pub async fn serve(
        self,
        compose: ComposeWorkspace,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let (kept, demanded) = watch::channel(false);
        let power = PowerOwner::start(OsEpochSource.fresh_epoch()?, demanded, self.keep_awake);
        let link = MachineLink {
            socket: self.socket.data.machine_socket(),
            power: power.handle(),
            server: self.server,
            grace: self.grace,
        };
        let workspaces = Workspaces::open(self.socket.data.clone(), compose, link, kept).await?;
        let (stopping, stopped) = watch::channel(false);
        let mut connections = JoinSet::new();
        tokio::pin!(shutdown);
        let result = loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break Ok(()),
                Some(_) = connections.join_next() => {}
                accepted = self.socket.listener.accept() => match accepted {
                    Ok(stream) => {
                        if connections.len() < MAX_CONNECTIONS {
                            connections.spawn(connection(stream, workspaces.clone(), stopped.clone()));
                        }
                    }
                    Err(error) if matches!(error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted |
                        io::ErrorKind::ConnectionReset | io::ErrorKind::NotConnected |
                        io::ErrorKind::PermissionDenied
                    ) => {}
                    Err(error) => break Err(error),
                },
            }
        };
        stopping.send_replace(true);
        workspaces.close_all().await;
        while connections.join_next().await.is_some() {}
        let released = power.shutdown().await;
        result.and(released)
    }
}

/// Route one connection: into the workspace its hello or its token names, or
/// onto the machine.
async fn connection(
    stream: UnixStream,
    workspaces: Workspaces,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<()> {
    let peer = hook_peer(&stream);
    let greeting = tokio::select! {
        biased;
        _ = stopped.wait_for(|stopped| *stopped) => return Ok(()),
        greeting = Greeting::read(stream, VersionInfo::default(), Instant::now() + HELLO) => greeting?,
    };
    // A peer of another version may only read the version; it opens nothing.
    let compatible = greeting.compatibility() == Compatibility::Compatible;
    let hello = greeting.hello();
    let routed = if !compatible {
        None
    } else if let Some(token) = &hello.caller {
        // A token names its workspace. A caller reaches that one only, and
        // only while it is open.
        let workspace = token.workspace();
        if hello
            .workspace
            .as_deref()
            .is_some_and(|named| named != workspace)
        {
            Some(Err(WorkspaceRefusal::UnknownCaller))
        } else {
            Some(workspaces.join_open(workspace).await)
        }
    } else if let Some(workspace) = &hello.workspace {
        Some(workspaces.join(workspace).await)
    } else {
        None
    };
    let deadline = Instant::now() + HELLO;
    match routed {
        Some(Ok(handed)) => {
            let connection = greeting.answer(deadline).await?;
            // A workspace that closed meanwhile drops the connection.
            let _ = handed.send(Answered { connection, peer }).await;
            Ok(())
        }
        Some(Err(refusal)) => greeting.refuse(refusal, deadline).await,
        None => {
            if greeting.hello().caller.is_some()
                || greeting.hello().bulk.is_some()
                || greeting.hello().tunnel.is_some()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the machine serves only its own methods",
                ));
            }
            let admission = if compatible && greeting.hello().client.is_some() {
                Admission::HostWorkspaceClient
            } else {
                Admission::Pending
            };
            let connection = greeting.answer(deadline).await?;
            let ended = async move {
                let _ = stopped.wait_for(|stopped| *stopped).await;
                None
            };
            RpcSession::new(
                connection,
                admission,
                Arc::new(methods::MachineService(workspaces)),
            )?
            .serve_until_runtime_stop(ended)
            .await
        }
    }
}
