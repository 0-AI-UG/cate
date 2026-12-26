//! The workspaces running on this machine, for the sidebar's "Running in
//! background".

use super::*;
use cate_desktop::{RunningAt, RunningHere};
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
    /// Answered once it has agreed to stop; dropped when it did not.
    Stop(oneshot::Sender<()>),
}

/// Keeps the window's list of running workspaces current.
pub(super) async fn observe_running(
    here: RunningHere,
    updates: watch::Sender<Snapshot>,
    mut in_front: watch::Receiver<bool>,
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
            let again = follow_up.next();
            tokio::select! {
                _ = snapshots.wait_for(|snapshot| snapshot.history.listed != listed) => break,
                () = async {
                    match again {
                        Some(again) => tokio::time::sleep_until(again).await,
                        None => refresh_due(&mut in_front).await,
                    }
                } => {}
            }
        }
    }
}

/// The next regular refresh: after [`REFRESH`] while the app is in front, and
/// right away when it comes back there.
async fn refresh_due(in_front: &mut watch::Receiver<bool>) {
    let due = Instant::now() + REFRESH;
    if *in_front.borrow_and_update() {
        tokio::select! {
            () = tokio::time::sleep_until(due) => return,
            Ok(_) = in_front.wait_for(|front| !*front) => {}
        }
    }
    if in_front.wait_for(|front| *front).await.is_err() {
        tokio::time::sleep_until(due).await;
    }
}

impl Owner {
    /// Asks or stops a running workspace without holding up the shown one.
    /// One on another machine is reached through `machine`, which has to be
    /// the one it runs on.
    pub(super) fn serve_running(
        &self,
        workspaces: &DesktopWorkspaces,
        machine: Option<&Arc<RemoteMachine>>,
        workspace: DesktopWorkspace,
        intent: RunningIntent,
    ) {
        let here = workspaces.running_here();
        let machine = machine.cloned();
        let updates = self.updates.clone();
        tokio::spawn(async move {
            let at = match (&workspace, &machine) {
                (DesktopWorkspace::Local(root), _) => Ok(RunningAt::Here(root)),
                (DesktopWorkspace::Remote { target, folder }, Some(machine))
                    if machine.target == *target =>
                {
                    Ok(RunningAt::Machine(machine.prepared(), folder))
                }
                _ => Err(io::Error::from(io::ErrorKind::NotConnected)),
            };
            match intent {
                RunningIntent::Ask(answer) => {
                    let work = match at {
                        Ok(at) => here.work(at).await,
                        Err(error) => Err(error),
                    };
                    let _ = answer.send(work);
                }
                RunningIntent::Stop(stopped) => {
                    let result = match at {
                        Ok(at) => here.stop(at).await,
                        Err(error) => Err(error),
                    };
                    match result {
                        Ok(()) => {
                            if let DesktopWorkspace::Local(root) = &workspace {
                                updates.send_modify(|snapshot| {
                                    snapshot.running.retain(|running| running != root);
                                });
                            }
                            let _ = stopped.send(());
                        }
                        Err(error) => updates.send_modify(|snapshot| {
                            let name = snapshot.history.name(&workspace);
                            snapshot.notice = Some(format!("Could not close {name}. {error}"));
                        }),
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn running_workspaces_refresh_only_while_the_app_is_in_front_and_when_it_returns() {
        let (front, mut in_front) = watch::channel(true);
        let started = Instant::now();
        refresh_due(&mut in_front).await;
        assert_eq!(started.elapsed(), REFRESH);

        // It leaves during the wait and comes back much later.
        let started = Instant::now();
        let away = Duration::from_secs(5);
        let back = Duration::from_secs(600);
        tokio::join!(refresh_due(&mut in_front), async {
            tokio::time::sleep(away).await;
            front.send_replace(false);
            tokio::time::sleep(back - away).await;
            assert_eq!(started.elapsed(), back);
            front.send_replace(true);
        });
        assert_eq!(started.elapsed(), back);

        // Nobody reports any more: the plain interval.
        drop(front);
        let started = Instant::now();
        refresh_due(&mut in_front).await;
        assert_eq!(started.elapsed(), REFRESH);
    }
}
