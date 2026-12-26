//! The workspaces that run on this machine, whether a window shows them or
//! not. Nothing here starts a runtime.

use super::*;
use crate::{
    LocalDocumentSession, LocalReconnectSession, this_machine,
    workspace_connection::{Control, WorkspaceEndpoint},
};
use cate_model::ClientId;
use cate_protocol::runtime_rpc::RunningWork;
use crate::workspace_host::LocalPlace;
use cate_protocol::workspaces_rpc;

/// How long a running runtime has to accept a connection.
const REACH: Duration = Duration::from_secs(5);
/// The same over SSH.
const REACH_MACHINE: Duration = Duration::from_secs(60);

/// Where a running workspace is.
pub enum RunningAt<'a> {
    Here(&'a Path),
    /// A folder on a machine that is ready to be used.
    Machine(PreparedWorkspace<'a>, &'a str),
}

/// Lists the workspaces running on this machine, and stops running ones here
/// and on other machines.
#[derive(Clone)]
pub struct RunningHere {
    data: DataPaths,
    client: ClientId,
    declaration: ClientDeclaration,
}

impl DesktopWorkspaces {
    pub fn running_here(&self) -> RunningHere {
        RunningHere {
            data: self.data.clone(),
            client: self.identity.client_id().clone(),
            declaration: self.declaration.clone(),
        }
    }
}

impl RunningHere {
    /// The canonical folders of every workspace running on this machine.
    pub async fn list(&self) -> io::Result<Vec<PathBuf>> {
        let data = self.data.clone();
        tokio::task::spawn_blocking(move || cate_foundation::active_workspaces(&data))
            .await
            .map_err(io::Error::other)?
    }

    /// The work that stopping that workspace would end.
    pub async fn work(&self, at: RunningAt<'_>) -> io::Result<Vec<RunningWork>> {
        if let RunningAt::Here(root) = at
            && let Some((socket, id)) = self.here(root).await?
        {
            let (_, entry) =
                crate::reconnect::machine_entry(&socket, self.declaration.clone(), &id).await?;
            return Ok(entry.work);
        }
        let mut client = self.reach(at).await?;
        let work = client
            .leave_outcome()
            .await
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?
            .work;
        client.stop();
        Ok(work)
    }

    /// Stops the workspace for everyone connected to it.
    pub async fn stop(&self, at: RunningAt<'_>) -> io::Result<()> {
        if let RunningAt::Here(root) = at
            && let Some((socket, id)) = self.here(root).await?
        {
            return this_machine::call::<workspaces_rpc::Close>(
                &socket,
                self.declaration.clone(),
                &workspaces_rpc::CloseWorkspace { id },
            )
            .await;
        }
        self.reach(at).await?.stop_runtime().await
    }

    /// The daemon's socket and the id of the workspace of a folder here,
    /// unless it has a runtime of its own.
    async fn here(&self, root: &Path) -> io::Result<Option<(PathBuf, String)>> {
        let place = LocalPlace::serving(WorkspacePaths::new(root, &self.data)?).await?;
        Ok(place
            .address
            .workspace()
            .map(|id| (place.address.socket().to_owned(), id.to_owned())))
    }

    async fn reach(&self, at: RunningAt<'_>) -> io::Result<LocalReconnectSession> {
        let session = LocalDocumentSession::new(self.client.clone());
        let mut client = match at {
            RunningAt::Here(root) => {
                let paths = WorkspacePaths::new(root, &self.data)?;
                LocalReconnectSession::new(session, paths.socket(), self.declaration.clone())
            }
            RunningAt::Machine(machine, folder) => {
                let endpoint = machine.machine.endpoint(folder, machine.data_root);
                let deadline = Instant::now() + REACH_MACHINE;
                let bridge = endpoint.dial(self.declaration.clone(), deadline).await?;
                let (child, connection) = bridge.into_parts();
                LocalReconnectSession::adopt(
                    session,
                    WorkspaceEndpoint::Machine(endpoint),
                    self.declaration.clone(),
                    Control::new(connection, Some(child)),
                    None,
                )
                .map_err(io::Error::other)?
            }
        };
        tokio::time::timeout(REACH, async {
            while !matches!(client.state(), ReconnectState::Live { .. }) {
                // The first failure answers: nothing runs there.
                if client.failure().is_some() || matches!(client.state(), ReconnectState::Stopped) {
                    return Err(io::Error::from(io::ErrorKind::ConnectionRefused));
                }
                client.step().await.map_err(io::Error::other)?;
            }
            Ok(())
        })
        .await
        .map_err(io::Error::from)??;
        Ok(client)
    }
}
