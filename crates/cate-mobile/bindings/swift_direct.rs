use crate::{
    MobileDirectInvitation, MobileDirectTransport,
    workspace_bridge::{
        WorkspaceAttachment, WorkspaceControl, WorkspaceControlError, WorkspaceControlSnapshot,
    },
};
use cate_client::{DocumentConnectionState, TrustState};
use cate_protocol::{ClientDeclaration, VersionInfo, pairing::format_direct_device_key};
use cate_transport::DirectIdentity;
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    runtime::Runtime,
    time::{Instant, sleep_until},
};

use WorkspaceControlError::{InvalidOpen, Retired, SynchronizationFailed, TransportFailed};

const WAIT: Duration = Duration::from_secs(10);
const LIVE_READ_SLICE: Duration = Duration::from_secs(1);

fn direct_runtime() -> Result<Runtime, WorkspaceControlError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| TransportFailed)
}

#[uniffi::export]
pub fn device_public_pin(device_key: Vec<u8>) -> Result<Vec<u8>, WorkspaceControlError> {
    DirectIdentity::from_pkcs8(&device_key)
        .map(|identity| identity.public_key().to_vec())
        .map_err(|_| InvalidOpen)
}

#[uniffi::export]
pub fn public_direct_device_code(public_pin: Vec<u8>) -> Result<String, WorkspaceControlError> {
    let pin = public_pin.try_into().map_err(|_| InvalidOpen)?;
    format_direct_device_key(&pin).ok_or(InvalidOpen)
}

#[derive(uniffi::Record)]
pub struct DirectPairingBinding {
    pub scope: Vec<u8>,
    pub runtime_pin: Vec<u8>,
    pub device_pin: Vec<u8>,
    pub endpoint: String,
}

fn local_bind(endpoint: SocketAddr) -> SocketAddr {
    match endpoint {
        SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    }
}

#[uniffi::export]
pub fn inspect_direct_invitation(
    code: String,
) -> Result<DirectPairingBinding, WorkspaceControlError> {
    let invitation = MobileDirectInvitation::parse(&code).map_err(|_| InvalidOpen)?;
    Ok(DirectPairingBinding {
        scope: invitation.workspace_scope().to_vec(),
        runtime_pin: invitation.runtime_pin().to_vec(),
        device_pin: invitation.device_pin().to_vec(),
        endpoint: invitation.workspace_endpoint().to_string(),
    })
}

#[uniffi::export]
pub fn redeem_direct_invitation(
    code: String,
    device_key: Vec<u8>,
) -> Result<DirectPairingBinding, WorkspaceControlError> {
    let invitation = MobileDirectInvitation::parse(&code).map_err(|_| InvalidOpen)?;
    let identity = DirectIdentity::from_pkcs8(&device_key).map_err(|_| InvalidOpen)?;
    let local = local_bind(invitation.workspace_endpoint());
    let runtime = direct_runtime()?;
    let paired = runtime
        .block_on(async {
            invitation
                .redeem(local, &identity, Instant::now() + WAIT)
                .await
        })
        .map_err(|_| TransportFailed)?;
    Ok(DirectPairingBinding {
        scope: paired.workspace_scope.to_vec(),
        runtime_pin: paired.runtime_pin.to_vec(),
        device_pin: paired.device_pin.to_vec(),
        endpoint: paired.endpoint.to_string(),
    })
}

struct DirectPeer {
    runtime: Runtime,
    transport: Option<MobileDirectTransport>,
    attachment: Option<Arc<WorkspaceAttachment>>,
}

fn connect_direct(
    address: String,
    runtime_pin: Vec<u8>,
    device_key: Vec<u8>,
) -> Result<(Runtime, MobileDirectTransport), WorkspaceControlError> {
    let endpoint: SocketAddr = address.parse().map_err(|_| InvalidOpen)?;
    if endpoint.port() == 0 || endpoint.ip().is_unspecified() || endpoint.ip().is_multicast() {
        return Err(InvalidOpen);
    }
    let pin = runtime_pin.try_into().map_err(|_| InvalidOpen)?;
    let identity = DirectIdentity::from_pkcs8(&device_key).map_err(|_| InvalidOpen)?;
    let declaration = ClientDeclaration {
        public_key: identity.public_key().to_vec(),
        name: "Cate for iOS".into(),
        features: Vec::new(),
    };
    let runtime = direct_runtime()?;
    let transport = runtime
        .block_on(MobileDirectTransport::connect(
            local_bind(endpoint),
            &identity,
            pin,
            endpoint,
            VersionInfo::default(),
            declaration,
            Instant::now() + WAIT,
        ))
        .map_err(|_| TransportFailed)?;
    Ok((runtime, transport))
}

#[uniffi::export]
pub fn workspace_folder(
    address: String,
    runtime_pin: Vec<u8>,
    device_key: Vec<u8>,
) -> Result<String, WorkspaceControlError> {
    let (runtime, transport) = connect_direct(address, runtime_pin, device_key)?;
    runtime
        .block_on(async { transport.workspace_folder(Instant::now() + WAIT).await })
        .map_err(|_| TransportFailed)
}

/// A pinned Direct transport owned by one native workspace attachment.
#[derive(uniffi::Object)]
pub struct DirectWorkspacePeer {
    state: Mutex<DirectPeer>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drive {
    Opening,
    Live,
}

#[uniffi::export]
impl DirectWorkspacePeer {
    #[uniffi::constructor]
    pub fn connect(
        address: String,
        runtime_pin: Vec<u8>,
        device_key: Vec<u8>,
    ) -> Result<Arc<Self>, WorkspaceControlError> {
        let (runtime, transport) = connect_direct(address, runtime_pin, device_key)?;
        Ok(Arc::new(Self {
            state: Mutex::new(DirectPeer {
                runtime,
                transport: Some(transport),
                attachment: None,
            }),
        }))
    }

    /// Drive only to the next visible synchronization or trust milestone.
    pub fn advance(
        &self,
        workspace: Arc<WorkspaceControl>,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Result<bool, WorkspaceControlError> {
        self.drive(workspace, attachment, Drive::Opening)
    }

    /// Drive one bounded slice on the exact live attachment. Quiet read
    /// timeouts preserve the transport and any buffered reply bytes.
    pub fn poll_live(
        &self,
        workspace: Arc<WorkspaceControl>,
        attachment: Arc<WorkspaceAttachment>,
    ) -> Result<bool, WorkspaceControlError> {
        self.drive(workspace, attachment, Drive::Live)
    }

    pub fn close(&self) {
        if let Ok(mut peer) = self.state.lock() {
            peer.transport.take();
        }
    }
}

impl DirectWorkspacePeer {
    fn drive(
        &self,
        workspace: Arc<WorkspaceControl>,
        attachment: Arc<WorkspaceAttachment>,
        drive: Drive,
    ) -> Result<bool, WorkspaceControlError> {
        let mut state = self.state.lock().map_err(|_| Retired)?;
        let bound = match &state.attachment {
            Some(active) => active.matches(&attachment),
            None => drive == Drive::Opening,
        };
        if !bound || workspace.with_attachment(&attachment, |_| ()).is_none() {
            return Ok(false);
        }
        let DirectPeer {
            runtime,
            transport,
            attachment: bound,
        } = &mut *state;
        let Some(active) = transport.as_mut() else {
            return Ok(false);
        };
        *bound = Some(Arc::clone(&attachment));
        let result = runtime.block_on(pump(active, &workspace, &attachment, drive));
        if !matches!(result, Ok(true)) {
            transport.take();
            workspace.connection_lost(attachment);
        }
        result
    }
}

async fn pump(
    transport: &mut MobileDirectTransport,
    workspace: &WorkspaceControl,
    attachment: &WorkspaceAttachment,
    drive: Drive,
) -> Result<bool, WorkspaceControlError> {
    let deadline = Instant::now() + WAIT;
    loop {
        let Some((snapshot, blocked)) = workspace.with_attachment(attachment, |control| {
            (
                WorkspaceControlSnapshot::from(&*control),
                control.document().state() == DocumentConnectionState::Blocked
                    || matches!(
                        control.trust().state(),
                        TrustState::Blocked | TrustState::Stopped
                    ),
            )
        }) else {
            return Ok(false);
        };
        if blocked {
            return Err(SynchronizationFailed);
        }
        if drive == Drive::Opening && (snapshot.ready || snapshot.can_choose_initial_trust) {
            return Ok(true);
        }
        let Some(fetch) =
            workspace.with_attachment(attachment, |control| control.take_bulk_fetch())
        else {
            return Ok(false);
        };
        if let Some(fetch) = fetch {
            let bytes = transport
                .fetch(&fetch, deadline)
                .await
                .map_err(|_| TransportFailed)?;
            let Some(result) = workspace.with_attachment(attachment, |control| {
                control.complete_bulk_fetch(&fetch, &bytes)
            }) else {
                return Ok(false);
            };
            result.map_err(|_| SynchronizationFailed)?;
            if drive == Drive::Live {
                return Ok(true);
            }
            continue;
        }
        if drive == Drive::Live {
            let Some(copy) = workspace.with_attachment(attachment, |control| {
                control.take_terminal_copy_bulk_fetch()
            }) else {
                return Ok(false);
            };
            if let Some(fetch) = copy {
                let bytes = transport.fetch_terminal_copy(&fetch, deadline).await.ok();
                return Ok(workspace
                    .with_attachment(attachment, |control| {
                        control.complete_terminal_copy_bulk_fetch(&fetch, bytes);
                    })
                    .is_some());
            }
            let Some(terminal) =
                workspace.with_attachment(attachment, |control| control.take_terminal_bulk_fetch())
            else {
                return Ok(false);
            };
            if let Some(fetch) = terminal {
                let bytes = transport.fetch_terminal(&fetch, deadline).await.ok();
                return Ok(workspace
                    .with_attachment(attachment, |control| {
                        control.complete_terminal_bulk_fetch(&fetch, bytes);
                    })
                    .is_some());
            }
            let Some(file) =
                workspace.with_attachment(attachment, |control| control.take_file_bulk_fetch())
            else {
                return Ok(false);
            };
            if let Some(fetch) = file {
                let bytes = transport.fetch_file(&fetch, deadline).await.ok();
                return Ok(workspace
                    .with_attachment(attachment, |control| {
                        control.complete_file_bulk_fetch(&fetch, bytes);
                    })
                    .is_some());
            }
        }
        let Some((retry_at, request_deadline, requests)) =
            workspace.with_attachment(attachment, |control| {
                let now = Instant::now();
                let retry_at = control
                    .trust_retry_at(now)
                    .into_iter()
                    .chain(control.terminal_retry_at(now))
                    .chain(control.power_retry_at(now))
                    .chain(control.workspace_warning_retry_at(now))
                    .chain(control.panel_retry_at(now))
                    .min();
                let requests = control.take_requests();
                (retry_at, control.request_deadline(), requests)
            })
        else {
            return Ok(false);
        };
        let requests = requests.map_err(|_| SynchronizationFailed)?;
        if !requests.is_empty() {
            transport
                .send(requests, deadline)
                .await
                .map_err(|_| TransportFailed)?;
        }
        let idle_at = Instant::now() + LIVE_READ_SLICE;
        let retry_before_deadline = retry_at.filter(|at| *at < deadline);
        let request_before_deadline = request_deadline.filter(|at| *at < deadline);
        let reply = tokio::select! {
            biased;
            () = sleep_until(request_before_deadline.unwrap_or(deadline)), if request_before_deadline.is_some() => continue,
            reply = transport.receive(deadline) => reply,
            () = sleep_until(idle_at), if drive == Drive::Live => {
                return Ok(workspace.with_attachment(attachment, |_| ()).is_some());
            }
            () = sleep_until(retry_before_deadline.unwrap_or(deadline)), if retry_before_deadline.is_some() => continue,
        }
        .map_err(|_| TransportFailed)?;
        let Some(result) =
            workspace.with_attachment(attachment, |control| control.receive(attachment.id, reply))
        else {
            return Ok(false);
        };
        result.map_err(|_| SynchronizationFailed)?;
        if drive == Drive::Live {
            return Ok(true);
        }
    }
}
