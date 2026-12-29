//! The daemon of a computer, this one or one over SSH, as the desktop speaks
//! to it: one connection for the machine's own methods, and a workspace added
//! before it is named.
use crate::{
    DocumentTransportError, machine_workspace::MachineWorkspaceEndpoint,
    workspace_connection::refused_workspace, workspace_host,
};
use cate_foundation::paths::WorkspacePaths;
use cate_protocol::{
    ClientDeclaration, Compatibility, Message, Reply, RpcError, RpcMethod, VersionInfo,
    runtime_rpc, workspaces_rpc as rpc,
};
use cate_transport::{Frame, FrameReader, FrameWriter, LocalClientStream, NegotiatedConnection};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Child,
    time::{Instant, timeout_at},
};

const HANDSHAKE: Duration = Duration::from_secs(5);
/// The same over SSH.
const REACH_BRIDGE: Duration = Duration::from_secs(60);

/// The daemon said it stops on purpose.
#[derive(Debug)]
pub(crate) struct StoppedThere;

impl std::fmt::Display for StoppedThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cate was stopped there.")
    }
}

impl std::error::Error for StoppedThere {}

/// A connection on the machine itself.
pub(crate) struct MachineControl {
    compatibility: Compatibility,
    version: VersionInfo,
    read: FrameReader<Box<dyn AsyncRead + Send + Unpin>>,
    write: FrameWriter<Box<dyn AsyncWrite + Send + Unpin>>,
    next: u64,
    /// What the connection runs over, held as long as it: a bridge command
    /// or a relay's connection.
    _carrier: Option<Box<dyn std::any::Any + Send>>,
}

impl MachineControl {
    /// Negotiate on a stream just connected to the daemon's socket.
    pub(crate) async fn over(
        stream: LocalClientStream,
        declaration: ClientDeclaration,
    ) -> io::Result<Self> {
        let deadline = Instant::now() + HANDSHAKE;
        let connection = timeout_at(
            deadline,
            NegotiatedConnection::connect_client(
                stream,
                VersionInfo::default(),
                declaration,
                deadline,
            ),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "machine connection deadline"))??;
        Ok(Self::adopt(connection, None))
    }

    /// A connection already negotiated on the machine itself.
    pub(crate) fn adopt<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
        connection: NegotiatedConnection<S>,
        bridge: Option<Child>,
    ) -> Self {
        let compatibility = connection.compatibility();
        let version = connection.peer_version().clone();
        let (read, write) = connection.into_parts();
        Self {
            compatibility,
            version,
            read: read.map_io(|io| Box::new(io) as _),
            write: write.map_io(|io| Box::new(io) as _),
            next: 1,
            _carrier: bridge.map(|child| Box::new(child) as _),
        }
    }

    pub(crate) fn from_parts(
        compatibility: Compatibility,
        version: VersionInfo,
        read: FrameReader<Box<dyn AsyncRead + Send + Unpin>>,
        write: FrameWriter<Box<dyn AsyncWrite + Send + Unpin>>,
        carrier: Option<Box<dyn std::any::Any + Send>>,
    ) -> Self {
        Self {
            compatibility,
            version,
            read,
            write,
            next: 1,
            _carrier: carrier,
        }
    }

    pub(crate) async fn connect(socket: &Path, declaration: ClientDeclaration) -> io::Result<Self> {
        Self::over(cate_transport::connect_local(socket).await?, declaration).await
    }

    /// The daemon speaks this client's protocol.
    pub(crate) fn compatible(&self) -> bool {
        self.compatibility == Compatibility::Compatible
    }

    /// The version the daemon runs.
    pub(crate) fn version(&self) -> &VersionInfo {
        &self.version
    }

    /// None when the daemon does not know the method.
    pub(crate) async fn try_call<M: RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> io::Result<Option<M::Output>> {
        let id = self.next;
        self.next += 1;
        workspace_host::repair_call::<M>(&mut self.read, &mut self.write, id, params).await
    }

    pub(crate) async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> io::Result<M::Output> {
        self.try_call::<M>(params).await?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the engine of this computer does not offer this",
            )
        })
    }

    /// Sends one request and returns the computer's answer, a refusal included.
    pub(crate) async fn exchange(
        &mut self,
        mut message: Message,
        timeout_ms: u32,
    ) -> io::Result<Reply> {
        // The connection numbers its requests itself.
        let Message::Request { id, .. } = &mut message else {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        };
        *id = self.next;
        self.next += 1;
        let id = *id;
        let answer = async {
            self.write.enqueue(&Frame::Control(message))?;
            self.write.flush().await?;
            match self.read.next_frame().await? {
                Some(Frame::Control(Message::Response { id: of, reply })) if of == id => Ok(reply),
                Some(Frame::Control(Message::RuntimeStopped(_))) => Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    StoppedThere,
                )),
                // It stopped before it answered.
                None => Err(io::ErrorKind::UnexpectedEof.into()),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the computer did not answer the request",
                )),
            }
        };
        tokio::time::timeout(Duration::from_millis(u64::from(timeout_ms)), answer)
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }

    /// The method's answer, keeping why the computer refused.
    pub(crate) async fn ask<M: RpcMethod>(
        &mut self,
        params: &M::Params,
    ) -> io::Result<Result<M::Output, RpcError>> {
        let message = M::request(0, params).map_err(io::Error::other)?;
        match self.exchange(message, M::SPEC.timeout_ms).await? {
            Reply::Ok(value) => M::decode_output(value).map(Ok).map_err(io::Error::other),
            Reply::Error(error) => Ok(Err(error)),
        }
    }

    /// End on purpose, so a daemon nothing else holds does not wait.
    pub(crate) async fn leave(mut self) {
        if self.compatible() {
            let _ = self.try_call::<runtime_rpc::Leave>(&()).await;
        }
    }

    /// Put the folder of `paths` on the machine's list, so a connection can
    /// name it. A daemon of another version is left to the workspace
    /// connection, which reports it.
    pub(crate) async fn add(
        &mut self,
        paths: &WorkspacePaths,
    ) -> Result<(), DocumentTransportError> {
        let root = paths.workspace().to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "unsupported workspace path")
        })?;
        match self.add_folder(root, paths.runtime_id()).await? {
            None => Ok(()),
            Some(refusal) => Err(refused_workspace(refusal, Some(paths.workspace()))),
        }
    }

    /// The same for a folder by its path on that computer, whose workspace
    /// has `id`. Some is why the computer does not take it.
    pub(crate) async fn add_folder(
        &mut self,
        root: &str,
        id: &str,
    ) -> io::Result<Option<rpc::WorkspaceRefusal>> {
        if !self.compatible() {
            return Ok(None);
        }
        match self
            .call::<rpc::Add>(&rpc::AddWorkspace { root: root.into() })
            .await?
        {
            rpc::AddOutcome::Added { id: added } if added == id => Ok(None),
            rpc::AddOutcome::Added { .. } => Err(io::Error::other("the workspace folder moved")),
            rpc::AddOutcome::Refused { refusal } => Ok(Some(refusal)),
        }
    }
}

/// How to reach the daemon of a computer.
pub(crate) enum MachineRoute {
    /// This computer's, on its socket.
    Local(PathBuf),
    /// One over SSH or WSL, through a bridge that starts nothing.
    Bridge(Box<MachineWorkspaceEndpoint>),
}

impl MachineRoute {
    pub(crate) async fn connect(
        &self,
        declaration: ClientDeclaration,
    ) -> io::Result<MachineControl> {
        match self {
            Self::Local(socket) => Box::pin(MachineControl::connect(socket, declaration)).await,
            Self::Bridge(endpoint) => {
                Box::pin(endpoint.machine(declaration, Instant::now() + REACH_BRIDGE))
                    .await?
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "machine runtime absent")
                    })
            }
        }
    }

    /// Call one method of the machine and leave.
    pub(crate) async fn call<M: RpcMethod>(
        &self,
        declaration: ClientDeclaration,
        params: &M::Params,
    ) -> io::Result<M::Output> {
        let mut machine = self.connect(declaration).await?;
        let output = machine.call::<M>(params).await;
        machine.leave().await;
        output
    }
}
