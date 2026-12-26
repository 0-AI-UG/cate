//! The daemon of this computer, as the desktop speaks to it: one connection
//! for the machine's own methods, and a workspace added before it is named.
use crate::{DocumentTransportError, workspace_connection::refused_workspace, workspace_host};
use cate_foundation::paths::WorkspacePaths;
use cate_protocol::{
    ClientDeclaration, Compatibility, RpcMethod, VersionInfo, runtime_rpc, workspaces_rpc as rpc,
};
use cate_transport::{FrameReader, FrameWriter, LocalClientStream, NegotiatedConnection};
use std::{io, path::Path, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    time::{Instant, timeout_at},
};

const HANDSHAKE: Duration = Duration::from_secs(5);

/// A connection on the machine itself.
pub(crate) struct MachineControl {
    compatibility: Compatibility,
    read: FrameReader<ReadHalf<LocalClientStream>>,
    write: FrameWriter<WriteHalf<LocalClientStream>>,
    next: u64,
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
        let compatibility = connection.compatibility();
        let (read, write) = connection.into_parts();
        Ok(Self {
            compatibility,
            read,
            write,
            next: 1,
        })
    }

    pub(crate) async fn connect(socket: &Path, declaration: ClientDeclaration) -> io::Result<Self> {
        Self::over(cate_transport::connect_local(socket).await?, declaration).await
    }

    /// The daemon speaks this client's protocol.
    pub(crate) fn compatible(&self) -> bool {
        self.compatibility == Compatibility::Compatible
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
        if !self.compatible() {
            return Ok(());
        }
        let root = paths.workspace().to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "unsupported workspace path")
        })?;
        let added = self
            .call::<rpc::Add>(&rpc::AddWorkspace { root: root.into() })
            .await?;
        match added {
            rpc::AddOutcome::Added { id } if id == paths.runtime_id() => Ok(()),
            rpc::AddOutcome::Added { .. } => {
                Err(io::Error::other("the workspace folder moved").into())
            }
            rpc::AddOutcome::Refused { refusal } => {
                Err(refused_workspace(refusal, Some(paths.workspace())))
            }
        }
    }
}

/// Call one method of the machine and leave.
pub(crate) async fn call<M: RpcMethod>(
    socket: &Path,
    declaration: ClientDeclaration,
    params: &M::Params,
) -> io::Result<M::Output> {
    let mut machine = MachineControl::connect(socket, declaration).await?;
    let output = machine.call::<M>(params).await;
    machine.leave().await;
    output
}
