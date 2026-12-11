use cate_model::EpochId;
use cate_protocol::{Reply, RpcError, RpcErrorCode, RpcMethod, runtime_rpc as rpc};
use cate_transport::{RpcRequest, RpcResponse};
use std::{io, time::Duration};
use tokio::sync::watch;

const PROGRAM_NAME_POLL: Duration = Duration::from_millis(50);
const PROGRAM_NAME_POLLS: usize = 10;

#[derive(Clone)]
pub(crate) struct RuntimeUpdateService {
    pub(crate) epoch: EpochId,
    pub(crate) paths: cate_foundation::paths::WorkspacePaths,
    pub(crate) connections: watch::Receiver<usize>,
    pub(crate) processes: watch::Receiver<usize>,
    pub(crate) buffers: watch::Receiver<usize>,
    pub(crate) admission: StopAdmission,
    pub(crate) document: DocumentHandle,
    pub(crate) shutdown: watch::Sender<Option<rpc::RuntimeStopped>>,
}

#[derive(Clone)]
pub(crate) struct StopAdmission {
    pub(crate) resources: BulkResources,
    pub(crate) processes: TrustHandle,
    pub(crate) text: TextBuffers,
}
impl StopAdmission {
    pub(crate) fn freeze(&self, clients: usize, require_idle: bool) -> io::Result<bool> {
        self.freeze_for(clients, require_idle, None, None)
    }

    /// No client is left to edit, and unsaved texts are recovered when the
    /// runtime starts again, so they do not hold a runtime left on purpose.
    pub(crate) fn freeze_after_leaving(
        &self,
        activity: cate_protocol::runtime_rpc::LifetimeActivity,
    ) -> io::Result<bool> {
        self.freeze_texts_and(false, 0, true, None, Some(activity))
    }

    pub(crate) fn freeze_after_idle_grace(
        &self,
        activity: cate_protocol::runtime_rpc::LifetimeActivity,
    ) -> io::Result<bool> {
        self.freeze_for(0, true, None, Some(activity))
    }
    fn freeze_for(
        &self,
        clients: usize,
        require_idle: bool,
        membership: Option<u64>,
        idle_policy: Option<cate_protocol::runtime_rpc::LifetimeActivity>,
    ) -> io::Result<bool> {
        self.freeze_texts_and(require_idle, clients, require_idle, membership, idle_policy)
    }
    fn freeze_texts_and(
        &self,
        require_closed_texts: bool,
        clients: usize,
        require_idle: bool,
        membership: Option<u64>,
        idle_policy: Option<cate_protocol::runtime_rpc::LifetimeActivity>,
    ) -> io::Result<bool> {
        if !self.text.freeze_updates(require_closed_texts) {
            return Ok(false);
        }
        let frozen = self
            .processes
            .freeze_process_admission(require_idle, idle_policy)
            .map_err(io::Error::other);
        let result = match frozen {
            Ok(true) => {
                let result = self
                    .resources
                    .close_if_membership(clients, membership)
                    .map_err(io::Error::other);
                if matches!(result, Ok(true)) {
                    return result;
                }
                self.processes.resume_process_admission();
                result
            }
            other => other,
        };
        self.text.resume();
        result
    }

    fn resume_failed_stop(&self) {
        self.resources.resume_failed_stop();
        self.processes.resume_process_admission();
        self.text.resume();
    }
}

/// Answers `runtime.whenLeft` and `runtime.leave` for one connection.
pub(crate) struct LeavingService {
    /// None for a connection that is no workspace client.
    pub(crate) client: Option<crate::workspace::ClientConnection>,
    /// Whether this runtime ever stops by itself.
    pub(crate) stops_when_idle: bool,
    pub(crate) trust: TrustHandle,
    pub(crate) document: DocumentHandle,
    pub(crate) lifetime: watch::Receiver<rpc::LifetimeSnapshot>,
    pub(crate) processes: watch::Receiver<crate::workspace::ProcessLifetime>,
    pub(crate) power: watch::Receiver<rpc::PowerSnapshot>,
}

impl LeavingService {
    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        let Some(client) = &self.client else {
            return Reply::Error(RpcError {
                code: RpcErrorCode::Unauthorized,
                message: "workspace device admission required".into(),
            });
        };
        match call {
            rpc::Call::Leave(()) => {
                client.leave();
                rpc::Leave::reply(&()).expect("leave reply serializes")
            }
            rpc::Call::WhenLeft(()) => match self.when_left(client).await {
                Ok(outcome) => rpc::WhenLeft::reply(&outcome).expect("leave outcome serializes"),
                Err(error) => Reply::Error(error),
            },
            _ => unreachable!("leaving dispatch"),
        }
    }

    async fn when_left(
        &self,
        client: &crate::workspace::ClientConnection,
    ) -> Result<rpc::LeaveOutcome, RpcError> {
        let unavailable = |message: &str| RpcError {
            code: RpcErrorCode::Gone,
            message: message.into(),
        };
        let (others, other_devices) = client.others();
        let work = self.work().await.map_err(unavailable)?;
        let held = {
            let policy = self.lifetime.borrow();
            policy.always_available || self.processes.borrow().retains(policy.activity)
        };
        Ok(rpc::LeaveOutcome {
            stops: self.stops_when_idle
                && !others
                && !held
                && self.power.borrow().mode == rpc::KeepAwake::Off,
            other_devices,
            work,
        })
    }

    async fn work(&self) -> Result<Vec<rpc::RunningWork>, &'static str> {
        let unavailable = |_| "runtime activity unavailable";
        let mut active = self.trust.running_work().await.map_err(unavailable)?;
        // The name of a program first seen now is read off the worker.
        for _ in 0..PROGRAM_NAME_POLLS {
            if active.iter().all(|work| {
                work.program
                    .as_ref()
                    .is_none_or(|program| program.name.is_some())
            }) {
                break;
            }
            tokio::time::sleep(PROGRAM_NAME_POLL).await;
            active = self.trust.running_work().await.map_err(unavailable)?;
        }
        if active.is_empty() {
            return Ok(Vec::new());
        }
        let snapshot = self
            .document
            .snapshot()
            .await
            .map_err(|_| "workspace document unavailable")?;
        Ok(active
            .into_iter()
            .map(|work| {
                let label = match work.kind {
                    rpc::WorkKind::Agents => work
                        .panel
                        .as_ref()
                        .and_then(|panel| snapshot.document.panels.get(panel))
                        .map(|panel| panel.title.clone())
                        .filter(|title| !title.is_empty())
                        .unwrap_or_else(|| "Agent".into()),
                    rpc::WorkKind::Commands => work
                        .program
                        .and_then(|program| program.name)
                        .unwrap_or_else(|| "A command".into()),
                };
                rpc::RunningWork {
                    kind: work.kind,
                    label,
                    panel: work.panel,
                }
            })
            .collect())
    }
}

struct FrozenStop(Option<RuntimeUpdateService>);
impl FrozenStop {
    fn keep(mut self) {
        self.0.take();
    }
}
impl Drop for FrozenStop {
    fn drop(&mut self) {
        if let Some(service) = self.0.take() {
            service.document.resume_mutations();
            service.admission.resume_failed_stop();
        }
    }
}

impl RuntimeUpdateService {
    pub(crate) fn call(&self, request: RpcRequest) -> Reply {
        if let Err(error) = rpc::Call::decode(request.method, request.params) {
            return Reply::Error(error);
        }
        if request.method == rpc::STOP_READINESS {
            return match self.stop_status() {
                Ok(status) => {
                    rpc::StopReadiness::reply(&status).expect("runtime stop status serializes")
                }
                Err(error) => Reply::Error(error),
            };
        }
        let repairing = request.method == rpc::REPAIR_READINESS;
        let readiness = match self.readiness(usize::from(!repairing)) {
            Ok(readiness) => readiness,
            Err(error) => return Reply::Error(error),
        };
        let status = rpc::UpdateStatus {
            epoch: self.epoch.clone(),
            readiness,
        };
        match request.method {
            rpc::REPAIR_READINESS => rpc::RepairReadiness::reply(&status),
            _ => rpc::UpdateReadiness::reply(&status),
        }
        .expect("runtime update status serializes")
    }

    fn stop_status(&self) -> Result<rpc::StopStatus, RpcError> {
        let (clients, membership_revision) = self
            .admission
            .resources
            .membership()
            .map_err(|_| stop_scope_changed())?;
        if clients == 0
            || membership_revision == u64::MAX
            || self.processes.has_changed().is_err()
            || self.buffers.has_changed().is_err()
        {
            return Err(stop_scope_changed());
        }
        let busy = *self.processes.borrow() != 0 || *self.buffers.borrow() != 0;
        let readiness = if clients > 1 {
            rpc::Readiness::Shared
        } else if busy {
            rpc::Readiness::Busy
        } else {
            rpc::Readiness::Idle
        };
        Ok(rpc::StopStatus {
            epoch: self.epoch.clone(),
            readiness,
            clients,
            membership_revision,
            busy,
        })
    }

    fn readiness(&self, expected_clients: usize) -> Result<rpc::Readiness, RpcError> {
        let connections = *self.connections.borrow();
        if connections < expected_clients
            || self.connections.has_changed().is_err()
            || self.processes.has_changed().is_err()
            || self.buffers.has_changed().is_err()
        {
            return Err(RpcError {
                code: RpcErrorCode::Gone,
                message: "runtime activity unavailable".into(),
            });
        }
        Ok(if connections > expected_clients {
            rpc::Readiness::Shared
        } else if *self.processes.borrow() != 0 || *self.buffers.borrow() != 0 {
            rpc::Readiness::Busy
        } else {
            rpc::Readiness::Idle
        })
    }

    pub(crate) async fn commit(&self, request: RpcRequest) -> RpcResponse {
        use rpc::{Readiness, UpdateOutcome as Outcome};
        let response = |outcome| {
            rpc::CommitIdleUpdate::reply(&outcome).expect("idle update outcome serializes")
        };
        let (expected, clients, require_idle) =
            match rpc::Call::decode(request.method, request.params) {
                Ok(rpc::Call::CommitIdleStop(status)) => return self.stop(status, false).await,
                Ok(rpc::Call::CommitConfirmedStop(status)) => return self.stop(status, true).await,
                Ok(rpc::Call::CommitIdleUpdate(request)) => (request.expected_epoch, 1, true),
                Ok(rpc::Call::CommitConfirmedUpdate(request)) => (request.expected_epoch, 1, false),
                Ok(rpc::Call::CommitIdleRepair(request)) => (request.expected_epoch, 0, true),
                Ok(rpc::Call::CommitConfirmedRepair(request)) => (request.expected_epoch, 0, false),
                Ok(_) => unreachable!("idle update commit dispatch"),
                Err(error) => return Reply::Error(error).into(),
            };
        if expected != self.epoch {
            return response(Outcome::StaleEpoch).into();
        }
        match self.readiness(clients) {
            Ok(Readiness::Shared) => return response(Outcome::Shared).into(),
            Ok(Readiness::Busy) if require_idle => return response(Outcome::Busy).into(),
            Ok(Readiness::Idle | Readiness::Busy) => {}
            Err(error) => return Reply::Error(error).into(),
        }
        if self.document.flush().await.is_err() {
            return Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "workspace could not be flushed for runtime shutdown".into(),
            })
            .into();
        }
        match self.admission.freeze(clients, require_idle) {
            Ok(true) => shutdown_after_reply(&self.shutdown, response(Outcome::Committed), None),
            Ok(false) => response(if *self.connections.borrow() > clients {
                Outcome::Shared
            } else {
                Outcome::Busy
            })
            .into(),
            Err(_) => Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "runtime admission could not be frozen".into(),
            })
            .into(),
        }
    }

    async fn stop(&self, expected: rpc::StopStatus, confirmed: bool) -> RpcResponse {
        use rpc::{Readiness, UpdateOutcome as Outcome};
        let reply = |outcome| {
            rpc::CommitIdleStop::reply(&outcome).expect("runtime stop outcome serializes")
        };
        if expected.epoch != self.epoch {
            return reply(Outcome::StaleEpoch).into();
        }
        let current = match self.stop_status() {
            Ok(current) => current,
            Err(error) => return Reply::Error(error).into(),
        };
        if current.clients != expected.clients
            || current.membership_revision != expected.membership_revision
        {
            return Reply::Error(stop_scope_changed()).into();
        }
        if !confirmed && current.readiness == Readiness::Shared {
            return reply(Outcome::Shared).into();
        }
        let require_idle = !confirmed || !expected.busy;
        match self.admission.freeze_for(
            current.clients as usize,
            require_idle,
            Some(current.membership_revision),
            None,
        ) {
            Ok(true) => {}
            Ok(false) => {
                if self.admission.resources.membership().ok()
                    != Some((current.clients, current.membership_revision))
                {
                    return Reply::Error(stop_scope_changed()).into();
                }
                return reply(Outcome::Busy).into();
            }
            Err(_) => return stop_error("runtime admission could not be frozen").into(),
        }
        let frozen = FrozenStop(Some(self.clone()));
        // Mutation enqueue and the pause share one lock, so the flush orders
        // after every admitted edit, including edits from other clients.
        if self.document.pause_mutations().is_err() || self.document.flush().await.is_err() {
            return stop_error("workspace could not be flushed for runtime shutdown").into();
        }
        Self::persist_stop(frozen, reply(Outcome::Committed)).await
    }

    async fn persist_stop(frozen: FrozenStop, committed: Reply) -> RpcResponse {
        // The worker owns the admission/endpoint lease and the completion
        // action even if the caller disconnects while the record is syncing.
        tokio::task::spawn_blocking(move || {
            let service = frozen.0.as_ref().expect("frozen shutdown owner");
            let (reply, notice) =
                match cate_foundation::record_workspace_stop(&service.paths, &service.epoch) {
                    Ok(()) => (
                        committed,
                        Some(rpc::RuntimeStopped {
                            epoch: service.epoch.clone(),
                        }),
                    ),
                    Err(cate_foundation::StoreError::DurabilityUnknown(_)) => {
                        (stop_error("runtime stop durability is unknown"), None)
                    }
                    Err(_) => return stop_error("runtime stop intent could not be stored").into(),
                };
            let reply = shutdown_after_reply(&service.shutdown, reply, notice);
            frozen.keep();
            reply
        })
        .await
        .unwrap_or_else(|_| stop_error("runtime stop storage worker failed").into())
    }
}
fn stop_scope_changed() -> RpcError {
    RpcError {
        code: RpcErrorCode::Conflict,
        message: "runtime Stop confirmation expired; inspect current activity".into(),
    }
}
fn shutdown_after_reply(
    shutdown: &watch::Sender<Option<rpc::RuntimeStopped>>,
    reply: Reply,
    notice: Option<rpc::RuntimeStopped>,
) -> RpcResponse {
    let shutdown = shutdown.clone();
    RpcResponse::with_completion(reply, move || {
        shutdown.send_replace(notice);
    })
}

fn stop_error(message: &str) -> Reply {
    Reply::Error(RpcError {
        code: RpcErrorCode::Internal,
        message: message.into(),
    })
}

use crate::{BulkResources, DocumentHandle, TextBuffers, TrustHandle};
