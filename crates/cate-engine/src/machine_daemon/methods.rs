//! What a connection on the machine itself may call, and what the daemon
//! judges by when it is asked to leave, stop or update.
use super::{
    Stopping,
    workspaces::{Failure, Workspaces},
};
use crate::{
    VersionService,
    direct_access_rpc::DirectAccessService,
    direct_network::DirectNetwork,
    repository::github::GitHubService,
    workspace::{ClientConnection, Departures, PowerHandle},
};
use cate_model::EpochId;
use cate_protocol::{
    MethodSpec, Reply, RpcError, RpcErrorCode, RpcMethod, api,
    machine_folders::FolderReply,
    runtime_rpc::{self as runtime, KeepAwake, Readiness, RuntimeStopped, UpdateOutcome},
    workspaces_rpc::{self as rpc, WorkspaceRefusal},
};
use cate_transport::{RpcRequest, RpcResponse, RpcService};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

/// Answer an unchanged list before the caller's deadline ends.
const POLL: Duration = Duration::from_secs(25);

/// What the daemon's connections share.
pub(super) struct Control {
    pub(super) workspaces: Workspaces,
    pub(super) power: PowerHandle,
    pub(super) epoch: EpochId,
    /// Never sleeps.
    pub(super) server: bool,
    pub(super) network: DirectNetwork,
    pub(super) settings: crate::workspace::MachineSettings,
    pub(super) computer: crate::computer_agents::ComputerAgentsOwner,
    /// The clients on the machine itself.
    pub(super) clients: Departures,
    /// Counts their comings and goings.
    pub(super) came_or_went: watch::Sender<u64>,
    /// The last client is taken to have dropped, so it is waited for. True
    /// until one leaves on purpose, or goes while a workspace is open.
    pub(super) dropped: AtomicBool,
    /// Someone asked the daemon to stop, and whether clients are told.
    pub(super) stop: watch::Sender<Option<Stopping>>,
    connected: AtomicU64,
}

/// One client on the machine; dropping it is its departure.
pub(super) struct Client {
    control: Arc<Control>,
    connection: Option<ClientConnection>,
    device: String,
}

impl Client {
    fn connection(&self) -> &ClientConnection {
        self.connection.as_ref().expect("held until the drop")
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let on_purpose = self.connection().leaving();
        drop(self.connection.take());
        self.control.connected.fetch_sub(1, Ordering::SeqCst);
        self.control.dropped.store(
            !on_purpose && self.control.workspaces.open_count() == 0,
            Ordering::SeqCst,
        );
        self.control.came_or_went.send_modify(|count| *count += 1);
    }
}

/// A slow or remote file system holds only the connection that asks.
async fn folders(directory: Option<String>, create: bool) -> Result<FolderReply, RpcError> {
    tokio::task::spawn_blocking(move || {
        super::folders::reply(directory.as_deref().map(std::path::Path::new), create)
    })
    .await
    .map_err(|_| RpcError {
        code: RpcErrorCode::Internal,
        message: "listing the folder failed".into(),
    })
}

impl Control {
    pub(super) fn new(
        workspaces: Workspaces,
        power: PowerHandle,
        epoch: EpochId,
        server: bool,
        network: DirectNetwork,
        settings: crate::workspace::MachineSettings,
        computer: crate::computer_agents::ComputerAgentsOwner,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspaces,
            power,
            epoch,
            server,
            network,
            settings,
            computer,
            clients: Departures::new(),
            came_or_went: watch::channel(0).0,
            dropped: AtomicBool::new(true),
            stop: watch::channel(None).0,
            connected: AtomicU64::new(0),
        })
    }

    /// GitHub for one connection on the machine's channel.
    pub(super) fn github(&self) -> GitHubService {
        GitHubService::new(None, self.computer.clone())
    }

    pub(super) fn connect(self: &Arc<Self>, device: String, name: &str) -> Client {
        let connection = self.clients.connect(&device, name);
        self.connected.fetch_add(1, Ordering::SeqCst);
        self.came_or_went.send_modify(|count| *count += 1);
        Client {
            control: self.clone(),
            connection: Some(connection),
            device,
        }
    }

    /// The clients on the machine itself now.
    pub(super) fn connected(&self) -> u64 {
        self.connected.load(Ordering::SeqCst)
    }

    /// A person asked to keep the machine awake.
    pub(super) fn kept_awake(&self) -> bool {
        self.power.subscribe().borrow().mode != KeepAwake::Off
    }

    async fn when_left(
        &self,
        device: &str,
        id: Option<&str>,
    ) -> Result<runtime::LeaveOutcome, Failure> {
        let open = self.workspaces.activities(id).await?;
        let kept_awake = self.kept_awake();
        let mut outcome = runtime::LeaveOutcome {
            stops: false,
            other_devices: Vec::new(),
            work: Vec::new(),
        };
        for activity in open {
            // Without a workspace named: those the caller's device is in.
            if id.is_none() && !activity.devices.iter().any(|one| one.id == device) {
                continue;
            }
            let others: Vec<_> = activity
                .devices
                .iter()
                .filter(|one| one.id != device)
                .collect();
            let held = kept_awake || (self.server && activity.programs);
            let stops = others.is_empty() && !held;
            outcome.stops |= stops;
            for other in others {
                if !other.name.is_empty() && !outcome.other_devices.contains(&other.name) {
                    outcome.other_devices.push(other.name.clone());
                }
            }
            if id.is_some() || stops {
                outcome.work.extend(
                    activity
                        .work
                        .into_iter()
                        .filter(|work| work.kind == runtime::WorkKind::Commands),
                );
            }
        }
        outcome.other_devices.sort();
        Ok(outcome)
    }

    /// Who is on the machine and whether work runs, for a stop or an update
    /// that the device `asking` wants. Its own further connections share
    /// nothing with anyone.
    async fn status(&self, asking: &str) -> runtime::StopStatus {
        // Read first: a change after it makes the confirmation expire.
        let revision = self.revision();
        let activities = self.workspaces.activities(None).await.unwrap_or_default();
        let mut devices: std::collections::BTreeSet<&str> = activities
            .iter()
            .flat_map(|activity| &activity.devices)
            .map(|device| device.id.as_str())
            .collect();
        let here = self.clients.devices();
        devices.extend(here.iter().map(|(id, _)| id.as_str()));
        let shared = devices.iter().any(|device| *device != asking);
        let busy = activities
            .iter()
            .any(|activity| !activity.work.is_empty() || activity.unsaved);
        let readiness = if shared {
            Readiness::Shared
        } else if busy {
            Readiness::Busy
        } else {
            Readiness::Idle
        };
        runtime::StopStatus {
            epoch: self.epoch.clone(),
            readiness,
            clients: u32::try_from(devices.len()).unwrap_or(u32::MAX),
            membership_revision: revision,
            busy,
        }
    }

    fn revision(&self) -> u64 {
        *self.workspaces.changes().borrow() + *self.came_or_went.borrow()
    }

    /// The workspaces with who is on the machine and who can reach it.
    fn listing(&self) -> rpc::WorkspaceList {
        // Read first: a change after it is seen by the next poll.
        let revision = self.listing_revision();
        let network = self.network.snapshot(false).mode;
        let mut listed = self.workspaces.list();
        let mut devices: std::collections::BTreeSet<_> = listed
            .workspaces
            .iter()
            .flat_map(|workspace| workspace.devices.iter().cloned())
            .collect();
        devices.extend(
            self.clients
                .devices()
                .into_iter()
                .map(|(id, name)| rpc::DeviceInWorkspace { id, name }),
        );
        listed.revision = revision;
        listed.devices = devices.into_iter().collect();
        listed.network = network;
        listed
    }

    /// Grows with every change of what `listing` says.
    fn listing_revision(&self) -> u64 {
        self.revision() + self.network.snapshot(false).revision
    }

    /// Returns once the listing differs from the one at `seen`.
    async fn listing_changed(&self, seen: u64) {
        let mut workspaces = self.workspaces.changes();
        let mut clients = self.came_or_went.subscribe();
        loop {
            let network = self.network.changes();
            workspaces.borrow_and_update();
            clients.borrow_and_update();
            if self.listing_revision() != seen {
                return;
            }
            tokio::select! {
                Ok(()) = workspaces.changed() => {}
                Ok(()) = clients.changed() => {}
                () = network => {}
            }
        }
    }
}

pub(super) struct MachineService {
    pub(super) control: Arc<Control>,
    /// None for a peer that declared no client, or may only repair.
    pub(super) client: Option<Client>,
    /// On this machine, not a paired device.
    pub(super) host_local: bool,
    pub(super) github: GitHubService,
}

impl MachineService {
    fn device(&self) -> Result<&str, RpcError> {
        match &self.client {
            Some(client) => Ok(&client.device),
            None => Err(RpcError {
                code: RpcErrorCode::Unauthorized,
                message: "device admission required".into(),
            }),
        }
    }

    /// The reply, and the daemon's stop once it is sent.
    fn stopping(&self, outcome: UpdateOutcome, how: Stopping) -> RpcResponse {
        let reply = runtime::CommitIdleStop::reply(&outcome).expect("stop outcome serializes");
        if outcome != UpdateOutcome::Committed {
            return reply.into();
        }
        // Nothing opens any more.
        self.control.workspaces.freeze();
        let control = self.control.clone();
        RpcResponse::with_completion(reply, move || {
            control.stop.send_replace(Some(how));
        })
    }

    async fn commit_stop(&self, expected: runtime::StopStatus, confirmed: bool) -> RpcResponse {
        if expected.epoch != self.control.epoch {
            return self.stopping(UpdateOutcome::StaleEpoch, Stopping::Asked);
        }
        let asking = self.device().unwrap_or_default();
        let current = self.control.status(asking).await;
        if current.clients != expected.clients
            || current.membership_revision != expected.membership_revision
        {
            return Reply::Error(RpcError {
                code: RpcErrorCode::Conflict,
                message: "runtime Stop confirmation expired; inspect current activity".into(),
            })
            .into();
        }
        self.stopping(
            match current.readiness {
                Readiness::Shared if !confirmed => UpdateOutcome::Shared,
                // A confirmed stop that names no work ends none.
                _ if current.busy && !(confirmed && expected.busy) => UpdateOutcome::Busy,
                _ => UpdateOutcome::Committed,
            },
            Stopping::Asked,
        )
    }

    /// An update or a repair ends the daemon for the next one. Other clients
    /// refuse it; running work does unless the person said it may end. Its
    /// connections just drop, so that clients come back to the next one.
    async fn commit_update(&self, expected: EpochId, idle: bool) -> RpcResponse {
        if expected != self.control.epoch {
            return self.stopping(UpdateOutcome::StaleEpoch, Stopping::Dropped);
        }
        let asking = self.device().unwrap_or_default();
        let current = self.control.status(asking).await;
        self.stopping(
            match current.readiness {
                Readiness::Shared => UpdateOutcome::Shared,
                _ if idle && current.busy => UpdateOutcome::Busy,
                _ => UpdateOutcome::Committed,
            },
            Stopping::Dropped,
        )
    }

    async fn answer(&self, request: RpcRequest) -> Result<RpcResponse, RpcError> {
        if runtime::METHODS
            .iter()
            .chain(cate_protocol::github_rpc::METHODS)
            .any(|method| method.name == request.method)
        {
            return self.runtime(request).await;
        }
        let workspaces = &self.control.workspaces;
        let reply = match rpc::Call::decode(request.method, request.params)? {
            rpc::Call::Version(_) => unreachable!("version dispatch"),
            // Asked for now, so ask each open workspace what it does now.
            rpc::Call::List(()) => {
                workspaces.activities(None).await.map_err(failed)?;
                rpc::List::reply(&self.control.listing())
            }
            rpc::Call::Poll(cursor) => {
                let changed = self.control.listing_changed(cursor.revision);
                let _ = tokio::time::timeout(POLL, changed).await;
                rpc::Poll::reply(&self.control.listing())
            }
            rpc::Call::ListFolders(query) => {
                rpc::ListFolders::reply(&folders(query.directory, false).await?)
            }
            rpc::Call::CreateFolder(folder) => {
                rpc::CreateFolder::reply(&folders(Some(folder.directory), true).await?)
            }
            rpc::Call::Add(request) => {
                rpc::Add::reply(&workspaces.add(&request.root).await.map_err(failed)?)
            }
            rpc::Call::Rename(request) => rpc::Rename::reply(
                &workspaces
                    .rename(&request.id, &request.name)
                    .await
                    .map_err(failed)?,
            ),
            rpc::Call::Remove(request) => rpc::Remove::reply(
                &workspaces
                    .remove(&request.id, request.stop)
                    .await
                    .map_err(failed)?,
            ),
            rpc::Call::Close(request) => {
                rpc::Close::reply(&workspaces.close(&request.id).await.map_err(failed)?)
            }
            rpc::Call::WhenLeft(query) => rpc::WhenLeft::reply(
                &self
                    .control
                    .when_left(self.device()?, query.id.as_deref())
                    .await
                    .map_err(failed)?,
            ),
        };
        Ok(reply.expect("workspaces reply serializes").into())
    }

    async fn runtime(&self, request: RpcRequest) -> Result<RpcResponse, RpcError> {
        if crate::computer_agents::serves(request.method) {
            // Only an admitted client, not a peer that may only repair.
            self.device()?;
            return Ok(self.control.computer.call(request).await.into());
        }
        if cate_protocol::github_rpc::METHODS
            .iter()
            .any(|method| method.name == request.method)
        {
            self.device()?;
            return Ok(self.github.call(request).await.into());
        }
        if matches!(
            request.method,
            runtime::MACHINE_SETTINGS
                | runtime::SET_MACHINE_SETTING
                | runtime::POLL_MACHINE_SETTINGS
        ) {
            return Ok(self.control.settings.call(request).await.into());
        }
        if matches!(
            request.method,
            runtime::POWER_STATUS
                | runtime::POLL_POWER_STATUS
                | runtime::SET_KEEP_AWAKE
                | runtime::SET_KEEP_SCREEN_ON
                | runtime::SET_LID
        ) {
            return Ok(self.control.power.call(request).await.into());
        }
        if matches!(
            request.method,
            runtime::DIRECT_NETWORK
                | runtime::SET_DIRECT_NETWORK
                | runtime::DIRECT_ACCESS
                | runtime::INVITE_DIRECT_DEVICE
                | runtime::CANCEL_DIRECT_INVITATION
                | runtime::REVOKE_DIRECT_DEVICE
                | runtime::DEVICE_PUSH_STATUS
                | runtime::REGISTER_DEVICE_PUSH
                | runtime::UNREGISTER_DEVICE_PUSH
        ) {
            let access = DirectAccessService {
                epoch: self.control.epoch.clone(),
                network: self.control.network.clone(),
                host_local: self.host_local,
                device: self.client.as_ref().map(|client| client.device.clone()),
            };
            return Ok(access.call(request).await.into());
        }
        let response = match runtime::Call::decode(request.method, request.params)? {
            runtime::Call::Machine(()) => {
                runtime::Machine::reply(&crate::workspace::this_machine())
                    .expect("machine serializes")
                    .into()
            }
            runtime::Call::Leave(()) => {
                self.device()?;
                if let Some(client) = &self.client {
                    client.connection().leave();
                }
                runtime::Leave::reply(&()).expect("leave serializes").into()
            }
            runtime::Call::StopReadiness(()) => {
                let status = self.control.status(self.device()?).await;
                runtime::StopReadiness::reply(&status)
                    .expect("stop status serializes")
                    .into()
            }
            runtime::Call::UpdateReadiness(()) | runtime::Call::RepairReadiness(()) => {
                let asking = self.device().unwrap_or_default();
                let status = runtime::UpdateStatus {
                    epoch: self.control.epoch.clone(),
                    readiness: self.control.status(asking).await.readiness,
                };
                runtime::UpdateReadiness::reply(&status)
                    .expect("update status serializes")
                    .into()
            }
            runtime::Call::CommitIdleStop(status) => self.commit_stop(status, false).await,
            runtime::Call::CommitConfirmedStop(status) => self.commit_stop(status, true).await,
            runtime::Call::CommitIdleUpdate(commit) => {
                self.commit_update(commit.expected_epoch, true).await
            }
            runtime::Call::CommitConfirmedUpdate(commit) => {
                self.commit_update(commit.expected_epoch, false).await
            }
            runtime::Call::CommitIdleRepair(commit) => {
                self.commit_update(commit.expected_epoch, true).await
            }
            runtime::Call::CommitConfirmedRepair(commit) => {
                self.commit_update(commit.expected_epoch, false).await
            }
            _ => {
                return Err(RpcError {
                    code: RpcErrorCode::MethodNotFound,
                    message: "not a method of the machine".into(),
                });
            }
        };
        Ok(response)
    }
}

impl RpcService for MachineService {
    fn methods(&self) -> &'static [MethodSpec] {
        rpc::MACHINE_METHODS
    }

    async fn respond(&self, request: RpcRequest) -> RpcResponse {
        if request.method == api::VERSION {
            return VersionService.call(request).await.into();
        }
        self.answer(request)
            .await
            .unwrap_or_else(|error| Reply::Error(error).into())
    }

    async fn call(&self, request: RpcRequest) -> Reply {
        // Only the server dispatches here, through `respond`.
        let _ = request;
        Reply::Error(RpcError {
            code: RpcErrorCode::Internal,
            message: "machine methods answer with a response".into(),
        })
    }
}

/// What the daemon's machine connections are told as it stops on purpose.
pub(super) fn stopped(epoch: &EpochId) -> RuntimeStopped {
    RuntimeStopped {
        epoch: epoch.clone(),
    }
}

fn failed(failure: Failure) -> RpcError {
    let (code, message) = match failure {
        Failure::NotListed => (RpcErrorCode::Gone, WorkspaceRefusal::NotListed.to_string()),
        Failure::Invalid(message) => (RpcErrorCode::InvalidRequest, message),
        Failure::Conflict(message) => (RpcErrorCode::Conflict, message),
        Failure::Storage(message) => (RpcErrorCode::Internal, message),
    };
    RpcError { code, message }
}
