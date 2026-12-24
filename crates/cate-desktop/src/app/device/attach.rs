//! Connecting again to workspaces that kept running while the app was closed
//! (Electron `observeExisting`). Nothing here starts a runtime.

use super::*;
use cate_client::TrustState;
use std::sync::atomic::Ordering;

/// How long a running runtime has to show its workspace.
const ATTACH: Duration = Duration::from_secs(5);

/// The most workspaces one launch reconnects.
const LAUNCH_RECONNECTS: usize = 16;

impl DesktopWorkspaces {
    /// The next window that asks reconnects the running workspaces.
    pub fn reconnect_running_once(&self) {
        self.reconnects_running.store(true, Ordering::Relaxed);
    }

    /// Whether the calling window is the one that reconnects them.
    pub fn takes_running(&self) -> bool {
        self.reconnects_running.swap(false, Ordering::Relaxed)
    }

    /// The listed workspaces that run on this machine, in the list's order.
    pub async fn listed_and_running(&self) -> io::Result<Vec<PathBuf>> {
        let running = self.running_here().list().await?;
        if running.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .history
            .list()
            .await?
            .sidebar
            .into_iter()
            .filter_map(|workspace| match workspace {
                DesktopWorkspace::Local(root) if running.contains(&root) => Some(root),
                _ => None,
            })
            .take(LAUNCH_RECONNECTS)
            .collect())
    }

    /// Connects to the runtime running at `root`; `None` when it does not
    /// trust the folder or runs another version, which only an open can settle.
    pub async fn attach_running(
        &self,
        root: &Path,
    ) -> io::Result<Option<DesktopWorkspaceConnection>> {
        self.ensure_open()?;
        timeout_at(Instant::now() + ATTACH, async {
            let paths = self.resolve_local(root).await?;
            let mut workspace = Box::pin(self.open_local_paths(paths, LocalOpen::Attach))
                .await
                .map_err(io::Error::other)?;
            let client = workspace.client_mut().expect("attached workspace");
            loop {
                let trust = client.session().trust().map(|trust| trust.state());
                match client.state() {
                    ReconnectState::Live { .. } if trust == Some(TrustState::Trusted) => break,
                    ReconnectState::Synchronizing { .. }
                        if trust != Some(TrustState::AwaitingDecision) => {}
                    _ => {
                        client.stop();
                        return Ok(None);
                    }
                }
                client.step().await.map_err(io::Error::other)?;
            }
            Ok(Some(DesktopWorkspaceConnection::Local(Box::new(workspace))))
        })
        .await
        .map_err(io::Error::from)?
    }
}
