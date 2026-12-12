//! The workspaces running on this machine, for the sidebar's "Running in
//! background" (architecture 7.4).

use super::*;
use cate_desktop::RunningHere;
use cate_protocol::runtime_rpc::RunningWork;
use std::time::Duration;
use tokio::{sync::oneshot, time::Instant};

/// How often the machine's running workspaces are read again.
const REFRESH: Duration = Duration::from_secs(15);

/// When to look again after the list changed: a runtime left on purpose
/// stops after a moment plus its shutdown.
const FOLLOW_UP: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(8)];

pub(in crate::native_ui) enum RunningIntent {
    /// What stopping it would end.
    Ask(oneshot::Sender<io::Result<Vec<RunningWork>>>),
    Stop,
}

/// Keeps the window's list of running workspaces current.
pub(super) async fn observe_running(
    here: RunningHere,
    updates: watch::Sender<Snapshot>,
) -> std::convert::Infallible {
    let mut snapshots = updates.subscribe();
    loop {
        let listed = snapshots.borrow_and_update().history.listed.clone();
        let listed_at = Instant::now();
        let mut follow_up = FOLLOW_UP.iter().map(|after| listed_at + *after);
        loop {
            // An unreadable registry keeps what is shown.
            if let Ok(running) = here.list().await {
                updates.send_if_modified(|snapshot| {
                    let changed = snapshot.running != running;
                    if changed {
                        snapshot.running = running;
                    }
                    changed
                });
            }
            let again = follow_up.next().unwrap_or_else(|| Instant::now() + REFRESH);
            tokio::select! {
                _ = snapshots.wait_for(|snapshot| snapshot.history.listed != listed) => break,
                () = tokio::time::sleep_until(again) => {}
            }
        }
    }
}

impl Owner {
    /// Asks or stops a running workspace without holding up the shown one.
    pub(super) fn serve_running(
        &self,
        workspaces: &DesktopWorkspaces,
        root: PathBuf,
        intent: RunningIntent,
    ) {
        let here = workspaces.running_here();
        let updates = self.updates.clone();
        tokio::spawn(async move {
            match intent {
                RunningIntent::Ask(answer) => {
                    let _ = answer.send(here.work(&root).await);
                }
                RunningIntent::Stop => {
                    let stopped = here.stop(&root).await;
                    updates.send_modify(|snapshot| match stopped {
                        Ok(()) => snapshot.running.retain(|running| *running != root),
                        Err(error) => {
                            let name = snapshot.history.name(&DesktopWorkspace::Local(root));
                            snapshot.notice = Some(format!("Could not stop {name}. {error}"));
                        }
                    });
                }
            }
        });
    }
}
