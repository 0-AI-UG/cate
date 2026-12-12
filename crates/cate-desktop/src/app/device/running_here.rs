//! The workspaces that run on this machine, whether a window shows them or
//! not (architecture 7.3, 7.4). Nothing here starts a runtime.

use super::*;
use crate::{LocalDocumentSession, LocalReconnectSession};
use cate_model::ClientId;
use cate_protocol::runtime_rpc::RunningWork;

/// How long a running runtime has to accept a connection.
const REACH: Duration = Duration::from_secs(5);

/// Lists and stops the workspaces running on this machine.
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

    /// The work that stopping the workspace running at `root` would end.
    pub async fn work(&self, root: &Path) -> io::Result<Vec<RunningWork>> {
        let mut client = self.reach(root).await?;
        let work = client
            .leave_outcome()
            .await
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?
            .work;
        client.stop();
        Ok(work)
    }

    /// Stops the runtime at `root` for everyone connected to it.
    pub async fn stop(&self, root: &Path) -> io::Result<()> {
        self.reach(root).await?.stop_runtime().await
    }

    async fn reach(&self, root: &Path) -> io::Result<LocalReconnectSession> {
        let paths = WorkspacePaths::new(root, &self.data)?;
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(self.client.clone()),
            paths.socket(),
            self.declaration.clone(),
        );
        tokio::time::timeout(REACH, async {
            while !matches!(client.state(), ReconnectState::Live { .. }) {
                if matches!(
                    client.state(),
                    ReconnectState::Blocked { .. }
                        | ReconnectState::Exhausted
                        | ReconnectState::Stopped
                ) {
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
