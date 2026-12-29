//! The machine's one daemon: its socket, the list of its workspaces and the
//! open ones. A workspace opens when a connection names it and runs on its own
//! thread, so one that fails to open, serve or close never reaches another.
use crate::{
    EngineConfig, EpochSource, LocalDeviceRegistry, LocalRuntime, OsEpochSource,
    computer_agents::ComputerAgentsOwner,
    direct_network::DirectNetworkOwner,
    machine_runtime::MachineLink,
    machine_socket::MachineSocket,
    network_home::NetworkHome,
    server::{Answered, Arrival, Handed, hook_peer},
    workspace::{Computer, LidTools, MachineSettings, PowerOwner},
};
use cate_foundation::device_id;
use cate_protocol::{
    Compatibility, VersionInfo,
    runtime_rpc::{DirectNetworkMode, RuntimeStopped},
    workspaces_rpc::WorkspaceRefusal,
};
use cate_transport::{Admission, Greeting, RpcSession};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{net::UnixStream, sync::watch, task::JoinSet, time::Instant};

pub(crate) mod folders;
mod methods;
mod workspaces;
use methods::Control;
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
/// How long the daemon stays once its last client left on purpose.
const LEFT_GRACE: Duration = Duration::from_secs(2);

/// What a serving daemon says once its workspaces can be named.
pub struct MachineReady {
    pub socket: PathBuf,
    pub epoch: cate_model::EpochId,
    /// The listener given by `with_direct`.
    pub direct: Option<crate::DirectRuntimeAccess>,
}

type OnReady = Box<dyn FnOnce(&MachineReady) -> io::Result<()> + Send>;

/// The bound daemon. Binding is being this machine's only one.
pub struct MachineDaemon {
    socket: MachineSocket,
    server: bool,
    grace: Duration,
    keep_awake: Option<PathBuf>,
    direct: Option<SocketAddr>,
    bonjour_helper: Option<PathBuf>,
    computer: crate::ComputerConfig,
    ready: Option<OnReady>,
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
            direct: None,
            bonjour_helper: None,
            computer: Default::default(),
            ready: None,
        })
    }

    /// Where the machine's state files are.
    pub fn directory(&self) -> &Path {
        &self.socket.data.machine
    }

    /// Run `ready` once the daemon serves. An error ends the daemon.
    pub fn with_ready(
        mut self,
        ready: impl FnOnce(&MachineReady) -> io::Result<()> + Send + 'static,
    ) -> Self {
        self.ready = Some(Box::new(ready));
        self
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

    /// Listen for paired devices at `address` for as long as the daemon
    /// runs, whatever network access the machine chose.
    pub fn with_direct(mut self, address: SocketAddr) -> Self {
        self.direct = Some(address);
        self
    }

    /// Announce same-network access with this installed helper.
    pub fn with_bonjour_helper(mut self, helper: PathBuf) -> Self {
        self.bonjour_helper = Some(helper);
        self
    }

    /// The person's shell and agent CLIs, the same for every workspace.
    pub fn with_computer(mut self, computer: crate::ComputerConfig) -> Self {
        self.computer = computer;
        self
    }

    /// Serve until `shutdown`, a stop someone asked for or nothing holding
    /// the daemon any longer, then close every open workspace.
    pub async fn serve(
        self,
        compose: ComposeWorkspace,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let (kept, demanded) = watch::channel(false);
        let epoch = OsEpochSource.fresh_epoch()?;
        let directory = self.socket.data.machine.clone();
        // The machine's lock makes this daemon their only writer.
        let settings = MachineSettings::open(&directory, epoch.clone()).await?;
        let computer = Computer {
            program: self.keep_awake,
            settings: Some(settings.clone()),
            lid: LidTools::system(&self.socket.data.root),
        };
        let power = PowerOwner::start(epoch.clone(), demanded, computer);
        let (loading, bonjour) = (directory.clone(), self.bonjour_helper);
        let home_epoch = epoch.clone();
        let home = tokio::task::spawn_blocking(move || {
            NetworkHome::machine(&loading, home_epoch, bonjour)
        })
        .await
        .map_err(io::Error::other)??;
        let rates = self.computer.model_rates;
        let mut agents = ComputerAgentsOwner::new(epoch.clone(), self.computer);
        if rates {
            agents = agents.with_model_rates(&directory);
        }
        // The machine's lock makes this daemon their only writer.
        let devices = LocalDeviceRegistry::open(directory, Box::new(()))
            .await
            .map_err(io::Error::other)?;
        let (mut listeners, network) =
            DirectNetworkOwner::open(home, devices.clone(), settings.clone()).await;
        let direct = match self.direct {
            Some(address) => Some(listeners.configure_manual(address, None).await?),
            None => None,
        };
        let link = MachineLink {
            computer: agents.clone(),
            socket: self.socket.data.machine_socket(),
            power: power.handle(),
            server: self.server,
            grace: self.grace,
            settings: settings.clone(),
            network: network.clone(),
            devices: devices.clone(),
        };
        let workspaces = Workspaces::open(self.socket.data.clone(), compose, link, kept).await?;
        let control = Control::new(
            workspaces.clone(),
            power.handle(),
            epoch,
            self.server,
            network,
            settings.clone(),
            agents,
        );
        let (stopping, stopped) = watch::channel(Stopping::No);
        let mut connections = JoinSet::new();
        let (net_stop, net_stopped) = watch::channel(None);
        let routing = control.clone();
        let listening = tokio::spawn(listeners.serve(
            move |listener, stop| {
                let control = routing.clone();
                let host = move |arrival, stopped| arrive(arrival, control.clone(), stopped);
                tokio::spawn(listener.serve(host, stop))
            },
            net_stopped,
        ));
        let mut stop = control.stop.subscribe();
        let idle = idle(&control, self.grace);
        let disk = settings.drive_disk();
        tokio::pin!(shutdown, idle, disk);
        let announced = self.ready.map_or(Ok(()), |ready| {
            ready(&MachineReady {
                socket: self.socket.data.machine_socket(),
                epoch: control.epoch.clone(),
                direct,
            })
        });
        let result = loop {
            if announced.is_err() {
                break Ok(Stopping::Dropped);
            }
            tokio::select! {
                biased;
                () = &mut shutdown => break Ok(Stopping::Dropped),
                how = stop.wait_for(Option::is_some) => {
                    break Ok(how.ok().and_then(|how| *how).unwrap_or(Stopping::Asked));
                }
                () = &mut idle => break Ok(Stopping::Dropped),
                result = &mut disk => break result.map(|()| Stopping::Dropped),
                Some(_) = connections.join_next() => {}
                accepted = self.socket.listener.accept() => match accepted {
                    Ok(stream) => {
                        if connections.len() < MAX_CONNECTIONS {
                            connections.spawn(connection(stream, control.clone(), stopped.clone()));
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
        let how = *result.as_ref().unwrap_or(&Stopping::Dropped);
        stopping.send_replace(how);
        // The workspaces close first, while their devices are still connected
        // to be told.
        workspaces.close_all(how == Stopping::Asked).await;
        if how == Stopping::Asked {
            net_stop.send_replace(Some(methods::stopped(&control.epoch)));
        }
        drop(net_stop);
        let listened = listening.await.map_err(io::Error::other).flatten();
        while connections.join_next().await.is_some() {}
        let released = power.shutdown().await;
        let drained = devices.shutdown().await.map_err(io::Error::other);
        announced
            .and(result.map(drop))
            .and(listened.map(drop))
            .and(released)
            .and(drained)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopping {
    No,
    /// Connections just end: their clients come back.
    Dropped,
    /// Someone asked for it, and the clients are told.
    Asked,
}

/// Resolves once no client is on the machine, no workspace is open and no
/// keep-awake request holds the daemon, after the grace period.
async fn idle(control: &Control, grace: Duration) {
    let mut clients = control.came_or_went.subscribe();
    let mut workspaces = control.workspaces.changes();
    let mut power = control.power.subscribe();
    loop {
        let network = control.network.changes();
        clients.borrow_and_update();
        workspaces.borrow_and_update();
        power.borrow_and_update();
        let free = control.connected() == 0
            && control.workspaces.open_count() == 0
            && !control.kept_awake()
            && control.network.snapshot(false).mode == DirectNetworkMode::Off;
        let grace = if control.dropped.load(Ordering::SeqCst) {
            grace
        } else {
            grace.min(LEFT_GRACE)
        };
        tokio::select! {
            Ok(()) = clients.changed() => {}
            Ok(()) = workspaces.changed() => {}
            Ok(()) = power.changed() => {}
            () = network => {}
            () = tokio::time::sleep(grace), if free => return,
        }
    }
}

/// Route one paired device as a connection on the socket is routed: into the
/// workspace its hello names, or onto the machine. Callers never arrive here.
async fn arrive(
    arrival: Arrival,
    control: Arc<Control>,
    stopped: watch::Receiver<Option<RuntimeStopped>>,
) -> io::Result<()> {
    let workspace = arrival
        .compatible()
        .then(|| arrival.workspace().map(str::to_owned))
        .flatten();
    if let Some(workspace) = workspace {
        return match control.workspaces.join(&workspace).await {
            Ok((handed, hold)) => {
                let peer = arrival.admit().await?;
                // A workspace that closed meanwhile drops the connection.
                let _ = handed.send((Handed::Network(Box::new(peer)), hold)).await;
                Ok(())
            }
            Err(refusal) => arrival.refuse(refusal).await,
        };
    }
    let peer = arrival.admit().await?;
    let declared = peer.declaration();
    let client = control.connect(device_id(&declared.public_key), &declared.name);
    let service = methods::MachineService {
        control: control.clone(),
        client: Some(client),
        host_local: false,
        github: control.github(),
    };
    peer.serve_control_only(control.clone(), Arc::new(service), stopped)
        .await
}

/// Route one connection: into the workspace its hello or its token names, or
/// onto the machine.
async fn connection(
    stream: UnixStream,
    control: Arc<Control>,
    mut stopped: watch::Receiver<Stopping>,
) -> io::Result<()> {
    let workspaces = &control.workspaces;
    let peer = hook_peer(&stream);
    let greeting = tokio::select! {
        biased;
        _ = stopped.wait_for(|stopped| *stopped != Stopping::No) => return Ok(()),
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
        Some(Ok((handed, hold))) => {
            let connection = greeting.answer(deadline).await?;
            // A workspace that closed meanwhile drops the connection.
            let local = Box::new(Answered { connection, peer });
            let _ = handed.send((Handed::Local(local), hold)).await;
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
            let declared = greeting.hello().client.clone();
            // A newer client may only repair: replace this daemon.
            let newer =
                greeting.hello().version.compatibility > cate_protocol::COMPATIBILITY_VERSION;
            let (admission, client) = match declared {
                Some(declared) if compatible => (
                    Admission::HostWorkspaceClient,
                    Some(control.connect(device_id(&declared.public_key), &declared.name)),
                ),
                Some(_) if newer => (Admission::LocalRepair, None),
                _ => (Admission::Pending, None),
            };
            let connection = greeting.answer(deadline).await?;
            let epoch = control.epoch.clone();
            let ended = async move {
                let how = stopped.wait_for(|stopped| *stopped != Stopping::No).await;
                matches!(how.as_deref(), Ok(Stopping::Asked)).then(|| methods::stopped(&epoch))
            };
            let service = methods::MachineService {
                control: control.clone(),
                client,
                host_local: true,
                github: control.github(),
            };
            RpcSession::new(connection, admission, Arc::new(service))?
                .serve_until_runtime_stop(ended)
                .await
        }
    }
}
