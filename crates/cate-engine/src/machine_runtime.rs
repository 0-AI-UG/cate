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
    runtime_rpc::{RunningWork, RuntimeStopped},
    workspaces_rpc::DeviceInWorkspace,
};
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::sync::watch;

/// How long the runtime waits once its last client left on purpose: a beat
/// that lets a window closing with others settle.
const LEFT_GRACE: Duration = Duration::from_secs(2);

/// What an open workspace tells the machine's list.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Activity {
    pub(crate) work: Vec<RunningWork>,
    pub(crate) devices: Vec<DeviceInWorkspace>,
}

/// Running work has no change event, so it is read again while the workspace
/// is open.
const ACTIVITY_POLL: Duration = Duration::from_millis(500);

async fn report(
    activity: Option<watch::Sender<Activity>>,
    departures: crate::workspace::Departures,
    trust: crate::TrustHandle,
    document: crate::DocumentHandle,
) {
    let Some(activity) = activity else {
        return std::future::pending().await;
    };
    loop {
        let devices = departures
            .devices()
            .into_iter()
            .map(|(id, name)| DeviceInWorkspace { id, name })
            .collect();
        // A workspace too busy to say keeps what it said last.
        let work = running_work(&trust, &document).await.ok();
        activity.send_if_modified(|last| {
            let next = Activity {
                work: work.unwrap_or_else(|| last.work.clone()),
                devices,
            };
            let changed = *last != next;
            *last = next;
            changed
        });
        tokio::time::sleep(ACTIVITY_POLL).await;
    }
}

pub(crate) struct Machine {
    pub(crate) direct: crate::direct_network::DirectNetworkOwner,
    pub(crate) direct_state: crate::direct_network::DirectNetwork,
    devices: LocalDeviceRegistry,
    github_credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    git_identity: Arc<crate::repository::GitIdentity>,
    browser_passwords: Option<Arc<crate::browser_passwords::PasswordStore>>,
    bundled_skills: Arc<crate::skill_catalog::BundledSkills>,
}

impl Machine {
    /// Open the machine's owners. Their files still lie with the one
    /// workspace, so they are opened through its endpoint.
    pub(crate) async fn open(
        config: &EngineConfig,
        endpoint: &Arc<RuntimeEndpoint>,
        bundled_skills: Arc<crate::skill_catalog::BundledSkills>,
    ) -> io::Result<Self> {
        let device_directory = endpoint.paths().data_root().join("device");
        let git_identity = tokio::task::spawn_blocking(move || {
            Arc::new(crate::repository::GitIdentity::load(&device_directory))
        })
        .await
        .map_err(io::Error::other)?;
        let devices = endpoint
            .clone()
            .open_local_devices()
            .await
            .map_err(io::Error::other)?;
        let (direct, direct_state) =
            crate::direct_network::DirectNetworkOwner::open(endpoint.clone(), devices.clone())
                .await;
        Ok(Self {
            direct,
            direct_state,
            devices,
            github_credential: config.github_credential.clone(),
            git_identity,
            browser_passwords: config.browser_passwords.clone(),
            bundled_skills,
        })
    }

    /// Serve until `shutdown`, an update, an idle stop or a failed owner, then
    /// close the workspace.
    pub(crate) async fn serve(
        self,
        mut workspace: Workspace,
        arrivals: Arrivals,
        listing: Option<watch::Sender<Activity>>,
        shutdown: impl Future<Output = Option<RuntimeStopped>>,
        idle_grace: Option<Duration>,
    ) -> io::Result<LocalServeReport> {
        let Self {
            direct,
            direct_state,
            devices,
            github_credential,
            git_identity,
            browser_passwords,
            bundled_skills,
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
        let mut lifetime_state = lifetime.subscribe();
        let power = crate::workspace::PowerOwner::start(
            endpoint.epoch().clone(),
            process_lifetime.clone(),
            presence,
            lifetime_state.clone(),
        );
        let service_power = power.handle();
        let mut power_state = service_power.subscribe();
        let departures = crate::workspace::Departures::new();
        let report = report(
            listing,
            departures.clone(),
            workspace.trust.handle(),
            workspace.document.handle.clone(),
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
                let retaining_processes = process_lifetime.borrow_and_update().retains(retained);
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
                            if lifetime.refresh_external().await?
                                && crate::runtime_rpc::freeze_past_locks(|| {
                                    if power_state.borrow().mode != cate_protocol::runtime_rpc::KeepAwake::Off {
                                        return Ok(crate::runtime_rpc::Freeze::Refused);
                                    }
                                    lifetime.freeze_idle(|activity| if left {
                                        admission.freeze_after_leaving(activity)
                                    } else {
                                        admission.freeze_after_idle_grace(activity)
                                    })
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
                stops_when_idle: idle_grace.is_some(),
                github_credential,
                git_identity,
                browser_passwords,
                bundled_skills,
            },
            checkout_clients,
        );
        // Network access belongs to the folder's own socket until it belongs
        // to the machine.
        let direct = (!endpoint.machine_hosted()).then_some(direct);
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
                    }
                    None
                },
            )
            .await;
        let power_stopped = power.shutdown().await;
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
