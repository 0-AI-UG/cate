//! The workspaces a computer's daemon has open, whether a window shows them
//! or not. Nothing here starts one.

use super::*;
use crate::this_machine::MachineRoute;
use cate_protocol::runtime_rpc::RunningWork;
use cate_protocol::workspaces_rpc;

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
    declaration: ClientDeclaration,
}

impl DesktopWorkspaces {
    pub fn running_here(&self) -> RunningHere {
        RunningHere {
            data: self.data.clone(),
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

    /// The work that closing that workspace would end.
    pub async fn work(&self, at: RunningAt<'_>) -> io::Result<Vec<RunningWork>> {
        let (route, id) = self.on_machine(&at)?;
        let (_, entry) =
            crate::reconnect::machine_entry(&route, self.declaration.clone(), &id).await?;
        Ok(entry.work)
    }

    /// Closes the workspace for everyone connected to it.
    pub async fn stop(&self, at: RunningAt<'_>) -> io::Result<()> {
        let (route, id) = self.on_machine(&at)?;
        route
            .call::<workspaces_rpc::Close>(
                self.declaration.clone(),
                &workspaces_rpc::CloseWorkspace { id },
            )
            .await
    }

    /// The daemon that serves the workspace and its id there.
    fn on_machine(&self, at: &RunningAt<'_>) -> io::Result<(MachineRoute, String)> {
        Ok(match at {
            RunningAt::Here(root) => {
                let paths = WorkspacePaths::new(root, &self.data)?;
                let socket = cate_foundation::prepare_machine_socket(&self.data.root)?;
                (
                    MachineRoute::Local(socket),
                    paths.runtime_id().to_owned(),
                )
            }
            RunningAt::Machine(machine, folder) => {
                let endpoint = machine.machine.endpoint(folder, machine.data_root.clone());
                let id = endpoint.id();
                (MachineRoute::Bridge(Box::new(endpoint)), id)
            }
        })
    }
}
