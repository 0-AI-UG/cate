//! The workspaces the window lists: what each computer says it has, in the
//! person's order.

use super::worker::Snapshot;
use cate_client::{ComputerState, placement_changes_at};
use cate_desktop::{ComputerList, DesktopWorkspace, SidebarComputer};
use cate_protocol::workspaces_rpc::DeviceInWorkspace;
use cate_transport::machine::{MachineTarget, SshTarget};
use tokio::{sync::watch, task::JoinHandle, time::Instant};

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct WorkspaceHistory {
    /// The sidebar's rows, computer by computer.
    pub listed: Vec<DesktopWorkspace>,
    /// Every computer's workspaces, the last opened first.
    pub recent: Vec<DesktopWorkspace>,
    /// The SSH machines this device saved, for the picker's Other computers.
    pub machines: Vec<SshTarget>,
    /// The computers this device knows with what they list.
    pub sidebar: Vec<SidebarComputer>,
}

/// A workspace as its computer lists it.
pub(super) struct Listed<'a> {
    pub computer: &'a cate_client::ListedComputer,
    pub row: &'a cate_client::ListedWorkspace,
}

impl WorkspaceHistory {
    /// Draws the rows and the recents from what the computers list.
    pub fn relist(&mut self) {
        let rows = || self.sidebar.iter().flat_map(|one| &one.workspaces);
        self.listed = rows().map(|(workspace, _)| workspace.clone()).collect();
        let mut recent: Vec<_> = rows().collect();
        recent.sort_by_key(|(_, row)| std::cmp::Reverse(row.last_opened_at));
        self.recent = recent
            .into_iter()
            .map(|(workspace, _)| workspace.clone())
            .collect();
    }

    pub fn on_computer(&self, workspace: &DesktopWorkspace) -> Option<Listed<'_>> {
        self.sidebar.iter().find_map(|one| {
            let (_, row) = one
                .workspaces
                .iter()
                .find(|(listed, _)| listed == workspace)?;
            Some(Listed {
                computer: &one.computer,
                row,
            })
        })
    }

    /// The name a workspace row shows: its computer's, else its folder's.
    pub fn name(&self, workspace: &DesktopWorkspace) -> String {
        self.on_computer(workspace).map_or_else(
            || super::workspace_name(workspace),
            |listed| listed.row.name.clone(),
        )
    }

    /// The other computer a workspace runs on, as lists name it (Electron
    /// `machineOf`). None for one on this computer.
    pub fn computer(&self, workspace: &DesktopWorkspace) -> Option<String> {
        if let Some(listed) = self.on_computer(workspace) {
            return (listed.computer.kind != cate_client::ComputerKind::This)
                .then(|| listed.computer.name.clone());
        }
        match workspace {
            DesktopWorkspace::Local(_) => None,
            DesktopWorkspace::Remote {
                target: MachineTarget::Ssh(target),
                ..
            } => Some(target.destination.clone()),
            DesktopWorkspace::Remote {
                target: MachineTarget::Wsl { distribution },
                ..
            } => Some(format!("WSL: {distribution}")),
            DesktopWorkspace::Direct { scope, .. } => {
                let key = cate_client::paired_key(scope);
                let computer = self.sidebar.iter().find(|one| one.computer.key == key);
                Some(
                    computer
                        .map_or_else(|| "Remote computer".into(), |one| one.computer.name.clone()),
                )
            }
        }
    }

    /// The other devices that are in it, as its computer says.
    pub fn devices(&self, workspace: &DesktopWorkspace) -> &[DeviceInWorkspace] {
        self.on_computer(workspace)
            .map_or(&[], |listed| &listed.row.devices)
    }

    /// Whether what changes the workspace on its computer can be asked now.
    pub fn changeable(&self, workspace: &DesktopWorkspace) -> bool {
        self.on_computer(workspace)
            .is_none_or(|listed| listed.computer.live)
    }
}

/// Ends the task with the window's worker.
pub(super) struct Following(JoinHandle<()>);

impl Drop for Following {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Keeps the window's rows current with what the computers say, also when a
/// dropped one stops counting as reachable by time alone.
pub(super) fn follow(
    computers: ComputerList,
    own_device: String,
    updates: watch::Sender<Snapshot>,
) -> Following {
    let mut changes = computers.subscribe();
    Following(tokio::spawn(async move {
        loop {
            changes.borrow_and_update();
            let sidebar = computers.sidebar(&own_device);
            let now = std::time::Instant::now();
            let moves = sidebar
                .iter()
                .filter_map(|one| placement_changes_at(one.computer.state.as_ref(), now))
                .min();
            updates.send_if_modified(|snapshot| {
                if snapshot.history.sidebar == sidebar {
                    return false;
                }
                snapshot.history.sidebar = sidebar;
                snapshot.history.relist();
                true
            });
            let moved = async {
                match moves {
                    Some(at) => tokio::time::sleep_until(Instant::from_std(at)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                changed = changes.changed() => if changed.is_err() {
                    return;
                },
                // Nothing changed but the time: draw again.
                () = moved => updates.send_modify(|_| ()),
            }
        }
    }))
}

/// A connection of this device as the sidebar's placement reads it.
pub(super) fn dropped_at(since: Instant) -> ComputerState {
    ComputerState::Offline {
        last_seen: Some(since.into_std()),
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_client::{ComputerKind, ListedComputer, ListedWorkspace};

    fn local(path: &str) -> DesktopWorkspace {
        DesktopWorkspace::Local(path.into())
    }

    fn this(live: bool, rows: &[&str]) -> SidebarComputer {
        SidebarComputer {
            computer: ListedComputer {
                update: None,
                key: "this".into(),
                kind: ComputerKind::This,
                name: "This computer".into(),
                state: None,
                live,
                devices: Vec::new(),
                network: None,
            },
            workspaces: rows
                .iter()
                .map(|path| {
                    let row = ListedWorkspace {
                        id: format!("this/{path}"),
                        computer: "this".into(),
                        root: (*path).into(),
                        name: format!("named {path}"),
                        last_opened_at: 0,
                        open: false,
                        work: Vec::new(),
                        devices: Vec::new(),
                    };
                    (local(path), row)
                })
                .collect(),
        }
    }

    #[test]
    fn rows_are_what_computers_list_and_recents_are_the_last_opened() {
        let mut one = this(true, &["/b", "/a"]);
        one.workspaces[1].1.last_opened_at = 2;
        one.workspaces[0].1.last_opened_at = 1;
        let mut other = this(false, &["/c"]);
        other.computer.key = "ssh:box".into();
        other.workspaces[0].1.last_opened_at = 3;
        let mut history = WorkspaceHistory {
            sidebar: vec![one, other],
            ..Default::default()
        };
        history.relist();
        assert_eq!(history.listed, [local("/b"), local("/a"), local("/c")]);
        assert_eq!(history.recent, [local("/c"), local("/a"), local("/b")]);
        assert_eq!(history.name(&local("/a")), "named /a");
        // A list stays while its computer is away, unchangeable.
        assert!(history.changeable(&local("/a")));
        assert!(!history.changeable(&local("/c")));

        // What no computer lists has no row.
        history.sidebar.pop();
        history.relist();
        assert_eq!(history.recent, [local("/a"), local("/b")]);
    }
}
