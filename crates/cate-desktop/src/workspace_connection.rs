use crate::{
    DocumentTransportError, local_workspace::read_stop,
    machine_workspace::MachineWorkspaceEndpoint, workspace_host,
};
use cate_foundation::paths::WorkspacePaths;
use cate_protocol::{
    BulkHandle, ClientDeclaration, Compatibility, VersionInfo, runtime_rpc,
    tunnel_rpc::TunnelTicket, workspaces_rpc,
};
use cate_transport::NetworkWriter;
#[cfg(target_os = "macos")]
use cate_transport::PendingAddress;
use cate_transport::{
    BulkChannel, FrameReader, FrameWriter, LocalAddress, LocalClientStream, NegotiatedConnection,
    NetworkReader, NetworkResources, NetworkSession, TunnelChannel, bulk_channel, tunnel_channel,
};
use std::{io, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Child,
    sync::watch,
    time::{Instant, timeout_at},
};

const HANDSHAKE: Duration = Duration::from_secs(5);
/// How long a machine has to open a workspace that a connection names.
const OPENING: Duration = Duration::from_secs(60);
const TUNNEL_OPEN: Duration = Duration::from_secs(10);
type Reader = NetworkReader;
type Writer = NetworkWriter;
pub(crate) use cate_transport::{
    NO_WAY_THROUGH, NetworkWorkspaceEndpoint, SERVICE_FAILED, no_way, service_failure,
};

/// A connection to the computer itself, which names no workspace.
pub(crate) async fn computer_control(
    endpoint: &NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
) -> io::Result<crate::this_machine::MachineControl> {
    let control = Control::network(endpoint.dial(declaration).await?);
    Ok((*control).into_machine())
}

/// The workspaces of the computer behind the pin; None when the pin is a
/// folder's own runtime, which has only that folder.
pub(crate) async fn machine_workspaces(
    endpoint: &NetworkWorkspaceEndpoint,
    declaration: ClientDeclaration,
) -> io::Result<Option<workspaces_rpc::WorkspaceList>> {
    let mut control = Control::network(endpoint.dial(declaration).await?);
    if control.compatibility != Compatibility::Compatible {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "that computer runs another version of Cate",
        ));
    }
    let listed = workspace_host::repair_call::<workspaces_rpc::List>(
        &mut control.read,
        &mut control.write,
        1,
        &(),
    )
    .await?;
    if listed.is_some() {
        // Gone on purpose, so it does not count as a device that dropped.
        workspace_host::repair_call::<runtime_rpc::Leave>(
            &mut control.read,
            &mut control.write,
            2,
            &(),
        )
        .await?;
    }
    Ok(listed)
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum WorkspaceEndpoint {
    Local(LocalAddress),
    Machine(MachineWorkspaceEndpoint),
    Network(NetworkWorkspaceEndpoint),
}

impl WorkspaceEndpoint {
    pub(crate) async fn dial(
        &self,
        declaration: ClientDeclaration,
        local_paths: Option<&WorkspacePaths>,
    ) -> Result<Box<Control>, DocumentTransportError> {
        match self {
            Self::Local(endpoint) => match dial_document(
                endpoint,
                declaration,
                local_paths.map(WorkspacePaths::workspace),
            )
            .await
            {
                Ok(connection) => Ok(Control::new(connection, None)),
                Err(DocumentTransportError::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    if endpoint.workspace().is_none()
                        && let Some(paths) = local_paths
                        && let Some(stopped) = read_stop(paths).await?
                    {
                        return Err(DocumentTransportError::WorkspaceStopped(stopped));
                    }
                    Err(error.into())
                }
                Err(error) => Err(error),
            },
            Self::Machine(endpoint) => {
                let (child, connection) = endpoint
                    .dial(declaration, Instant::now() + HANDSHAKE)
                    .await?
                    .into_parts();
                Ok(Control::new(connection, Some(child)))
            }
            Self::Network(endpoint) => Ok(Control::network(endpoint.dial(declaration).await?)),
        }
    }
}

pub(crate) enum ResourceEndpoint {
    Local(LocalAddress),
    Machine(MachineWorkspaceEndpoint),
    Network(NetworkResources),
}

impl ResourceEndpoint {
    pub(crate) async fn bulk(
        &self,
        declaration: ClientDeclaration,
        handle: BulkHandle,
    ) -> io::Result<(BulkChannel<Reader, Writer>, Option<Child>)> {
        let deadline = Instant::now() + HANDSHAKE;
        match self {
            Self::Local(address) => {
                let stream = address.connect().await?;
                Ok((
                    bulk_channel(stream, address.hello(), declaration, handle, deadline).await?,
                    None,
                ))
            }
            Self::Machine(endpoint) => {
                let (child, stream) = endpoint.spawn(deadline).await?;
                Ok((
                    bulk_channel(stream, endpoint.hello(), declaration, handle, deadline).await?,
                    Some(child),
                ))
            }
            Self::Network(resources) => {
                Ok((resources.bulk(declaration, handle, deadline).await?, None))
            }
        }
    }

    pub(crate) async fn tunnel(
        &self,
        declaration: ClientDeclaration,
        ticket: TunnelTicket,
    ) -> io::Result<(TunnelChannel<Reader, Writer>, Option<Child>)> {
        let deadline = Instant::now() + TUNNEL_OPEN;
        timeout_at(deadline, async {
            let (mut channel, child) = match self {
                Self::Local(address) => {
                    let stream = address.connect().await?;
                    (
                        tunnel_channel(stream, address.hello(), declaration, ticket, deadline)
                            .await?,
                        None,
                    )
                }
                Self::Machine(endpoint) => {
                    let (child, stream) = endpoint.spawn(deadline).await?;
                    (
                        tunnel_channel(stream, endpoint.hello(), declaration, ticket, deadline)
                            .await?,
                        Some(child),
                    )
                }
                Self::Network(resources) => {
                    (resources.tunnel(declaration, ticket, deadline).await?, None)
                }
            };
            channel.expect_ready().await?;
            Ok((channel, child))
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "workspace tunnel opening deadline"))?
    }
}

/// A one-use tunnel opening issued by the current workspace control.
pub struct WorkspaceTunnelOpening {
    route: Arc<ResourceEndpoint>,
    declaration: ClientDeclaration,
    ticket: TunnelTicket,
    control_closed: watch::Receiver<()>,
}

impl WorkspaceTunnelOpening {
    pub(crate) fn new(
        route: Arc<ResourceEndpoint>,
        declaration: ClientDeclaration,
        ticket: TunnelTicket,
        control_closed: watch::Receiver<()>,
    ) -> Self {
        Self {
            route,
            declaration,
            ticket,
            control_closed,
        }
    }

    /// Open the dedicated resource independently of the workspace control.
    pub async fn connect(self) -> io::Result<WorkspaceTunnel> {
        let Self {
            route,
            declaration,
            ticket,
            mut control_closed,
        } = self;
        let (channel, child) = tokio::select! {
            biased;
            _ = control_closed.changed() => Err(tunnel_control_closed()),
            result = route.tunnel(declaration, ticket) => result,
        }?;
        Ok(WorkspaceTunnel {
            channel,
            _child: child,
            control_closed,
        })
    }
}

fn tunnel_control_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "workspace tunnel control closed",
    )
}

/// An admitted stream to a loopback port on the workspace runtime's machine.
pub struct WorkspaceTunnel {
    channel: TunnelChannel<Reader, Writer>,
    _child: Option<Child>,
    control_closed: watch::Receiver<()>,
}

impl WorkspaceTunnel {
    /// Forward until both sides finish or the issuing control closes.
    pub async fn forward(self, target: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        let Self {
            channel,
            _child,
            mut control_closed,
        } = self;
        tokio::select! {
            biased;
            _ = control_closed.changed() => Err(tunnel_control_closed()),
            result = channel.forward(target) => result,
        }
    }
}

pub(crate) struct Control {
    pub(crate) version: VersionInfo,
    pub(crate) compatibility: Compatibility,
    pub(crate) read: FrameReader<Reader>,
    pub(crate) write: FrameWriter<Writer>,
    _child: Option<Child>,
    network: Option<NetworkResources>,
    #[cfg(target_os = "macos")]
    pending_lan_address: Option<PendingAddress>,
    tunnel_lifetime: watch::Sender<()>,
}

impl Control {
    fn into_machine(self) -> crate::this_machine::MachineControl {
        crate::this_machine::MachineControl::from_parts(
            self.compatibility,
            self.version,
            self.read,
            self.write,
            Some(Box::new((self._child, self.network, self.tunnel_lifetime))),
        )
    }

    fn network(session: Box<NetworkSession>) -> Box<Self> {
        let session = *session;
        Box::new(Self {
            version: session.version,
            compatibility: session.compatibility,
            read: session.read,
            write: session.write,
            _child: None,
            network: Some(session.resources),
            #[cfg(target_os = "macos")]
            pending_lan_address: session.pending_address,
            tunnel_lifetime: watch::channel(()).0,
        })
    }

    pub(crate) fn new<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
        connection: NegotiatedConnection<S>,
        child: Option<Child>,
    ) -> Box<Self> {
        let version = connection.peer_version().clone();
        let compatibility = connection.compatibility();
        let (read, write) = connection.into_parts();
        Box::new(Self {
            version,
            compatibility,
            read: read.map_io(|io| Box::new(io) as Reader),
            write: write.map_io(|io| Box::new(io) as Writer),
            _child: child,
            network: None,
            #[cfg(target_os = "macos")]
            pending_lan_address: None,
            tunnel_lifetime: watch::channel(()).0,
        })
    }

    /// Commit the candidate only after the normal workspace document flow
    /// has confirmed admission on this control connection.
    #[cfg(target_os = "macos")]
    pub(crate) fn confirm_workspace_admission(&mut self) -> io::Result<()> {
        if let Some(candidate) = self.pending_lan_address.take() {
            candidate.confirm()?;
        }
        Ok(())
    }

    pub(crate) fn tunnel_lifetime(&self) -> watch::Receiver<()> {
        self.tunnel_lifetime.subscribe()
    }

    pub(crate) fn take_resource_route(&mut self, endpoint: &WorkspaceEndpoint) -> ResourceEndpoint {
        match endpoint {
            WorkspaceEndpoint::Local(address) => ResourceEndpoint::Local(address.clone()),
            WorkspaceEndpoint::Machine(endpoint) => ResourceEndpoint::Machine(endpoint.clone()),
            WorkspaceEndpoint::Network(_) => ResourceEndpoint::Network(
                self.network
                    .take()
                    .expect("network control owns its resource route"),
            ),
        }
    }
}

/// What a runtime that will not serve the workspace says, in the words the
/// connection states already have.
fn refused(error: io::Error, folder: Option<&Path>) -> DocumentTransportError {
    use cate_protocol::workspaces_rpc::WorkspaceRefusal;
    match error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<WorkspaceRefusal>())
    {
        Some(refusal) => refused_workspace(refusal.clone(), folder),
        None => error.into(),
    }
}

/// A refusal of the machine for `folder`, as the connection states know it.
pub(crate) fn refused_workspace(
    refusal: cate_protocol::workspaces_rpc::WorkspaceRefusal,
    folder: Option<&Path>,
) -> DocumentTransportError {
    use cate_protocol::workspaces_rpc::WorkspaceRefusal;
    match (&refusal, folder) {
        (WorkspaceRefusal::Nested { root, .. }, Some(folder)) => {
            DocumentTransportError::WorkspaceOverlap(cate_foundation::WorkspaceOverlap {
                requested: folder.to_owned(),
                active: root.into(),
            })
        }
        (WorkspaceRefusal::MissingFolder { .. }, _) => {
            io::Error::new(io::ErrorKind::NotFound, refusal.to_string()).into()
        }
        _ => io::Error::other(refusal).into(),
    }
}

pub(crate) async fn dial_document(
    address: &LocalAddress,
    declaration: ClientDeclaration,
    folder: Option<&Path>,
) -> Result<NegotiatedConnection<LocalClientStream>, DocumentTransportError> {
    // The machine answers once the workspace is open, which takes long in a
    // large folder.
    let wait = if address.workspace().is_some() {
        OPENING
    } else {
        HANDSHAKE
    };
    let deadline = Instant::now() + wait;
    let connected = timeout_at(deadline, async {
        let stream = address.connect().await?;
        let version = VersionInfo::default();
        match address.workspace() {
            Some(workspace) => {
                NegotiatedConnection::connect_workspace(
                    stream,
                    version,
                    declaration,
                    workspace.to_owned(),
                    deadline,
                )
                .await
            }
            None => {
                NegotiatedConnection::connect_client(stream, version, declaration, deadline).await
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "document connection deadline"))?;
    connected.map_err(|error| refused(error, folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_transport::Frame;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex, split},
        time::timeout,
    };

    #[tokio::test]
    async fn active_tunnel_stops_when_the_desktop_control_is_retired() {
        let (wire, runtime) = duplex(256);
        let (target, mut browser) = duplex(256);
        let (control, control_closed) = watch::channel(());
        let (reader, writer) = split(wire);
        let tunnel = WorkspaceTunnel {
            channel: TunnelChannel::from_parts(
                FrameReader::new(Box::new(reader) as Reader),
                FrameWriter::new(Box::new(writer) as Writer),
            )
            .unwrap(),
            _child: None,
            control_closed,
        };
        let hold_runtime_open = async {
            let mut runtime = FrameReader::new(runtime);
            browser.write_all(b"request").await.unwrap();
            assert!(matches!(
                runtime.next_frame().await.unwrap(),
                Some(Frame::Binary(bytes)) if bytes.as_ref() == b"request"
            ));

            browser
                .write_all(b"queued before retirement")
                .await
                .unwrap();
            drop(control);
            assert!(runtime.next_frame().await.unwrap().is_none());
            assert_eq!(browser.read(&mut [0]).await.unwrap(), 0);
        };
        let (result, ()) = timeout(Duration::from_secs(1), async {
            tokio::join!(tunnel.forward(target), hold_runtime_open)
        })
        .await
        .expect("tunnel retirement without a runtime-side close");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotConnected);
    }
}
