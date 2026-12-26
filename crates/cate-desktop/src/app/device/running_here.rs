//! The workspaces a computer's daemon has open, whether a window shows them
//! or not. Nothing here starts one.

use super::*;
use crate::workspace_host::LocalPlace;
use crate::{LocalDocumentSession, LocalReconnectSession, this_machine::MachineRoute};
use cate_model::ClientId;
use cate_protocol::runtime_rpc::RunningWork;
use cate_protocol::workspaces_rpc;

/// How long a running runtime has to accept a connection.
const REACH: Duration = Duration::from_secs(5);

/// Where a running workspace is.
pub enum RunningAt<'a> {
    Here(&'a Path),
    /// A folder on a machine that is ready to be used.
    Machine(PreparedWorkspace<'a>, &'a str),
}

/// Lists the workspaces open on this computer, and closes open ones here and
/// on other machines.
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
    /// The canonical folders of every workspace open on this computer. None
    /// while its daemon does not run or is of another version.
    pub async fn list(&self) -> io::Result<Vec<PathBuf>> {
        let socket = cate_foundation::prepare_machine_socket(&self.data.root)?;
        let listed = MachineRoute::Local(socket)
            .call::<workspaces_rpc::List>(self.declaration.clone(), &())
            .await;
        let listed = match listed {
            Ok(listed) => listed,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::Unsupported
                ) =>
            {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let open = listed.workspaces.into_iter().filter(|entry| entry.open);
        let mut roots: Vec<PathBuf> = open.map(|entry| entry.root.into()).collect();
        roots.sort();
        Ok(roots)
    }

    /// The work that stopping that workspace would end.
    pub async fn work(&self, at: RunningAt<'_>) -> io::Result<Vec<RunningWork>> {
        if let Some((route, id)) = self.on_machine(&at).await? {
            let (_, entry) =
                crate::reconnect::machine_entry(&route, self.declaration.clone(), &id).await?;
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
        if let Some((route, id)) = self.on_machine(&at).await? {
            return route
                .call::<workspaces_rpc::Close>(
                    self.declaration.clone(),
                    &workspaces_rpc::CloseWorkspace { id },
                )
                .await;
        }
        self.reach(at).await?.stop_runtime().await
    }

    /// The daemon that serves the workspace and its id there, unless it is a
    /// folder here with a runtime of its own.
    async fn on_machine(&self, at: &RunningAt<'_>) -> io::Result<Option<(MachineRoute, String)>> {
        Ok(match at {
            RunningAt::Here(root) => {
                let place = LocalPlace::serving(WorkspacePaths::new(root, &self.data)?).await?;
                place.address.workspace().map(|id| {
                    (
                        MachineRoute::Local(place.address.socket().to_owned()),
                        id.to_owned(),
                    )
                })
            }
            RunningAt::Machine(machine, folder) => {
                let endpoint = machine.machine.endpoint(folder, machine.data_root.clone());
                let id = endpoint.id();
                Some((MachineRoute::Bridge(Box::new(endpoint)), id))
            }
        })
    }

    async fn reach(&self, at: RunningAt<'_>) -> io::Result<LocalReconnectSession> {
        let RunningAt::Here(root) = at else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let paths = WorkspacePaths::new(root, &self.data)?;
        let session = LocalDocumentSession::new(self.client.clone());
        let mut client =
            LocalReconnectSession::new(session, paths.socket(), self.declaration.clone());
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
