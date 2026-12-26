//! Closing a running workspace that another one overlaps.

use super::*;
use cate_desktop::RunningAt;
use cate_protocol::runtime_rpc::RunningWork;
use tokio::sync::oneshot;

pub(in crate::native_ui) enum RunningIntent {
    /// What stopping it would end.
    Ask(oneshot::Sender<io::Result<Vec<RunningWork>>>),
    /// Answered once it has agreed to stop; dropped when it did not.
    Stop(oneshot::Sender<()>),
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
