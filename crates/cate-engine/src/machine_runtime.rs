//! What belongs to the computer rather than to a project: the socket's accept
//! loop, known devices, network access, keep awake, the host's Git sign-in and
//! the daemon's stop. One workspace is open on it for now.
use crate::{
    DocumentTask, EngineConfig, LocalDeviceRegistry, LocalServeReport, RuntimeEndpoint,
    runtime_rpc::running_work,
    server::Arrivals,
    workspace_runtime::{Driven, Hosting, Workspace},
};
use cate_protocol::{
    runtime_rpc::{LifetimeActivity, LifetimeSnapshot, RunningWork, RuntimeStopped},
    workspaces_rpc::DeviceInWorkspace,
};
use std::{future::Future, io, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot, watch};

/// How long the runtime waits once its last client left on purpose: a beat
/// that lets a window closing with others settle.
const LEFT_GRACE: Duration = Duration::from_secs(2);

/// What the machine's daemon lends a workspace it opens.
#[derive(Clone)]
pub(crate) struct MachineLink {
    /// The daemon's socket, which `cate` in the workspace's terminals dials.
    pub(crate) socket: PathBuf,
    /// The machine's one keep-awake owner.
    pub(crate) power: crate::workspace::PowerHandle,
    /// The machine never sleeps: its workspaces run until someone stops them.
    pub(crate) server: bool,
    /// How long a workspace stays once its last client's connection dropped.
    pub(crate) grace: Duration,
    /// The machine's one network access.
    pub(crate) network: crate::direct_network::DirectNetwork,
    /// The machine's known and paired devices.
    pub(crate) devices: LocalDeviceRegistry,
}

impl std::fmt::Debug for MachineLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MachineLink")
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}

/// What an open workspace tells the machine's list.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Activity {
    pub(crate) work: Vec<RunningWork>,
    /// Files with changes nobody saved yet.
    pub(crate) unsaved: bool,
    /// A program runs in one of its terminals.
    pub(crate) programs: bool,
    pub(crate) devices: Vec<DeviceInWorkspace>,
    /// It is kept going, so the machine stays awake.
    pub(crate) kept: bool,
}

/// How an open workspace tells the machine about itself.
pub(crate) struct Listing {
    pub(crate) activity: watch::Sender<Activity>,
    /// Asked for what holds now, rather than what was last said.
    pub(crate) asks: mpsc::Receiver<oneshot::Sender<Activity>>,
}

/// Running work has no change event, so it is read again while the workspace
/// is open.
const ACTIVITY_POLL: Duration = Duration::from_millis(500);

async fn report(
    listing: Option<Listing>,
    departures: crate::workspace::Departures,
    trust: crate::TrustHandle,
    document: crate::DocumentHandle,
    mut kept: watch::Receiver<bool>,
    mut buffers: watch::Receiver<usize>,
    mut processes: watch::Receiver<crate::workspace::ProcessLifetime>,
) {
    let Some(Listing { activity, mut asks }) = listing else {
        return std::future::pending().await;
    };
    let mut asked: Option<oneshot::Sender<Activity>> = None;
    loop {
        let devices = departures
            .devices()
            .into_iter()
            .map(|(id, name)| DeviceInWorkspace { id, name })
            .collect();
        // A workspace too busy to say keeps what it said last.
        let work = running_work(&trust, &document).await.ok();
        let held = *kept.borrow_and_update();
        let unsaved = *buffers.borrow_and_update() != 0;
        let programs = processes.borrow_and_update().program_active;
        activity.send_if_modified(|last| {
            let next = Activity {
                work: work.unwrap_or_else(|| last.work.clone()),
                unsaved,
                programs,
                devices,
                kept: held,
            };
            let changed = *last != next;
            *last = next;
            changed
        });
        if let Some(asked) = asked.take() {
            let _ = asked.send(activity.borrow().clone());
        }
        tokio::select! {
            () = tokio::time::sleep(ACTIVITY_POLL) => {}
            Ok(()) = kept.changed() => {}
            Ok(()) = buffers.changed() => {}
            Some(next) = asks.recv() => asked = Some(next),
        }
    }
}

pub(crate) struct Machine {
    /// None for a workspace of the machine, which listens for all of them.
    pub(crate) direct: Option<crate::direct_network::DirectNetworkOwner>,
    pub(crate) direct_state: crate::direct_network::DirectNetwork,
    devices: LocalDeviceRegistry,
    github_credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    git_identity: Arc<crate::repository::GitIdentity>,
    browser_passwords: Option<Arc<crate::browser_passwords::PasswordStore>>,
}

impl Machine {
    /// Open the machine's owners. Their files still lie with the one
    /// workspace, so they are opened through its endpoint.
    pub(crate) async fn open(
        config: &EngineConfig,
        endpoint: &Arc<RuntimeEndpoint>,
    ) -> io::Result<Self> {
        let device_directory = endpoint.paths().data_root().join("device");
        let git_identity = tokio::task::spawn_blocking(move || {
            Arc::new(crate::repository::GitIdentity::load(&device_directory))
        })
        .await
        .map_err(io::Error::other)?;
        let (devices, direct, direct_state) = match &config.machine {
            Some(link) => (
                link.devices.for_workspace(endpoint.clone()),
                None,
                link.network.clone(),
            ),
            None => {
                let devices = endpoint
                    .clone()
                    .open_local_devices()
                    .await
                    .map_err(io::Error::other)?;
                let home = crate::network_home::NetworkHome::workspace(endpoint.clone());
                let (direct, state) =
                    crate::direct_network::DirectNetworkOwner::open(home, devices.clone()).await;
                (devices, Some(direct), state)
            }
        };
        Ok(Self {
            direct,
            direct_state,
            devices,
            github_credential: config.github_credential.clone(),
            git_identity,
            browser_passwords: config.browser_passwords.clone(),
        })
    }

    /// Serve until `shutdown`, an update, an idle stop or a failed owner, then
    /// close the workspace.
    pub(crate) async fn serve(
        self,
        mut workspace: Workspace,
        arrivals: Arrivals,
        listing: Option<Listing>,
        shutdown: impl Future<Output = Option<RuntimeStopped>>,
        idle_grace: Option<Duration>,
        link: Option<MachineLink>,
    ) -> io::Result<LocalServeReport> {
        let Self {
            direct,
            direct_state,
            devices,
            github_credential,
            git_identity,
            browser_passwords,
        } = self;
        let endpoint = workspace.document.endpoint.clone();
        let resources = workspace.resources.clone();
        let presence = workspace.presence.clone();
        let lifetime = workspace.lifetime.clone();
        let trust = workspace.trust.handle();
        let text_buffers = workspace.files.text_buffers();
        let mut text_activity = text_buffers.activity();
        let checkout_clients = resources.session_activity().map_err(io::Error::other)?;
        let mut activity = resources.session_activity().map_err(io::Error::other)?;
        let process_activity = trust.process_activity();
        let mut process_lifetime = trust.process_lifetime();
        let admission = crate::runtime_rpc::StopAdmission {
            resources: resources.clone(),
            processes: trust,
            text: text_buffers,
        };
        let (update_shutdown, mut update_requested) = tokio::sync::watch::channel(None);
        let service_runtime = crate::runtime_rpc::RuntimeUpdateService {
            epoch: endpoint.epoch().clone(),
            paths: endpoint.paths().clone(),
            connections: activity.clone(),
            processes: process_activity,
            buffers: text_activity.clone(),
            admission: admission.clone(),
            document: workspace.document.handle.clone(),
            shutdown: update_shutdown,
        };
        // A workspace of the machine has no policy of its own: its agents'
        // turns and a client in use keep it, and on a server any program in
        // a terminal does too.
        let server = link.as_ref().is_some_and(|link| link.server);
        let fixed = |agents: bool| {
            watch::channel(LifetimeSnapshot {
                epoch: endpoint.epoch().clone(),
                revision: 0,
                always_available: false,
                activity: LifetimeActivity {
                    agents,
                    commands: false,
                    clients: true,
                },
            })
        };
        let (_kept_rule, kept_rule) = fixed(true);
        // Leaving a workspace of the machine stops it once its agents are
        // done, so a turn under way does not say it stays.
        let (_leaving_rule, leaving_rule) = fixed(false);
        let hosted = link.is_some();
        let (mut lifetime_state, leaving_lifetime) = if hosted {
            (kept_rule, leaving_rule)
        } else {
            (lifetime.subscribe(), lifetime.subscribe())
        };
        let (demand, demanded) = watch::channel(false);
        let follow = crate::workspace::follow_demand(
            process_lifetime.clone(),
            presence,
            lifetime_state.clone(),
            demand,
            server,
        );
        let (power, service_power, kept) = match &link {
            Some(link) => (None, link.power.clone(), demanded),
            None => {
                let (_, unused) = watch::channel(false);
                let computer = crate::workspace::Computer {
                    lid: crate::workspace::LidTools::system(endpoint.paths().data_root()),
                    ..Default::default()
                };
                let power = crate::workspace::PowerOwner::start(
                    endpoint.epoch().clone(),
                    demanded,
                    computer,
                );
                let handle = power.handle();
                (Some(power), handle, unused)
            }
        };
        let mut power_state = service_power.subscribe();
        let departures = crate::workspace::Departures::new();
        let report = report(
            listing,
            departures.clone(),
            workspace.trust.handle(),
            workspace.document.handle.clone(),
            kept,
            workspace.files.text_buffers().activity(),
            process_lifetime.clone(),
        );
        let mut left_on_purpose = departures.left_on_purpose();
        let idle = async move {
            let Some(grace) = idle_grace else {
                return std::future::pending::<io::Result<()>>().await;
            };
            loop {
                let count = *activity.borrow_and_update();
                let left = *left_on_purpose.borrow_and_update();
                // Unsaved texts are recovered on the next start, so they
                // hold only a runtime whose clients dropped.
                let buffers = *text_activity.borrow_and_update() != 0 && !left;
                let grace = if left { grace.min(LEFT_GRACE) } else { grace };
                let (always_available, retained) = {
                    let policy = lifetime_state.borrow_and_update();
                    (policy.always_available, policy.activity)
                };
                let retaining_processes = {
                    let processes = process_lifetime.borrow_and_update();
                    processes.retains(retained) || (server && processes.program_active)
                };
                let keep_awake = power_state.borrow_and_update().mode
                    != cate_protocol::runtime_rpc::KeepAwake::Off;
                tokio::select! {
                    biased;
                    result = activity.changed() => { if result.is_err() { return Err(io::Error::other("client activity owner stopped")); } },
                    result = process_lifetime.changed() => { if result.is_err() { return Err(io::Error::other("process activity owner stopped")); } },
                    result = left_on_purpose.changed() => { if result.is_err() { return Err(io::Error::other("client departure owner stopped")); } },
                    result = text_activity.changed() => { if result.is_err() { return Err(io::Error::other("text buffer owner stopped")); } },
                    result = lifetime_state.changed() => { if result.is_err() { return Err(io::Error::other("workspace settings owner stopped")); } },
                        result = power_state.changed() => { if result.is_err() { return Err(io::Error::other("workspace power owner stopped")); } },
                        () = tokio::time::sleep(grace), if count == 0 && !retaining_processes && !buffers && !always_available && !keep_awake => {
                            let freeze = |activity| if left {
                                admission.freeze_after_leaving(activity)
                            } else {
                                admission.freeze_after_idle_grace(activity)
                            };
                            if (hosted || lifetime.refresh_external().await?)
                                && crate::runtime_rpc::freeze_past_locks(|| {
                                    if power_state.borrow().mode != cate_protocol::runtime_rpc::KeepAwake::Off {
                                        return Ok(crate::runtime_rpc::Freeze::Refused);
                                    }
                                    if hosted {
                                        freeze(retained)
                                    } else {
                                        lifetime.freeze_idle(freeze)
                                    }
                                }).await? {
                            return Ok(());
                        }
                    },
                }
            }
        };
        let callers = workspace.callers();
        let (services, drivers) = workspace.serving(
            Hosting {
                runtime: service_runtime,
                direct: crate::direct_access_rpc::DirectAccessService {
                    epoch: endpoint.epoch().clone(),
                    network: direct_state,
                    host_local: false,
                    device: None,
                },
                power: service_power,
                departures,
                leaving_lifetime,
                server,
                stops_when_idle: idle_grace.is_some(),
                machine_hosted: hosted,
                github_credential,
                git_identity,
                browser_passwords,
            },
            checkout_clients,
        );
        // Network access belongs to the folder's own socket until it belongs
        // to the machine.
        let DocumentTask { task, .. } = &mut workspace.document;
        let mut driven = Driven::default();
        let mut idle_failure = None;
        let served = endpoint
            .serve_resources(
                arrivals,
                devices,
                resources,
                Some(callers),
                direct,
                services,
                async {
                    tokio::select! {
                        notice = shutdown => return notice,
                        _ = update_requested.changed() => return update_requested.borrow_and_update().clone(),
                        result = idle => { idle_failure = result.err(); },
                        ended = drivers.run(task) => { driven = ended; },
                        () = report => {},
                        // It ends only with the rule, and then nobody asks.
                        () = async {
                            follow.await;
                            std::future::pending().await
                        } => {},
                    }
                    None
                },
            )
            .await;
        let power_stopped = match power {
            Some(power) => power.shutdown().await,
            None => Ok(()),
        };
        let closed = workspace.close(driven.document).await;
        // All shutdown work has finished even when one result is an error.
        closed.owners?;
        power_stopped?;
        if let Some(error) = idle_failure.or(driven.failure) {
            return Err(error);
        }
        closed.document?;
        served
    }
}
