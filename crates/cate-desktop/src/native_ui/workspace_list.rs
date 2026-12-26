//! The workspaces the window lists: what each computer says it has, in the
//! person's order, and for a computer that never said anything what this
//! device remembers opening there.

use super::worker::Snapshot;
use cate_client::{ComputerState, placement_changes_at};
use cate_desktop::{ComputerList, DesktopWorkspace, SidebarComputer};
use cate_protocol::workspaces_rpc::DeviceInWorkspace;
use cate_transport::machine::{MachineTarget, SshTarget};
use std::collections::BTreeSet;
use tokio::{sync::watch, task::JoinHandle, time::Instant};

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct WorkspaceHistory {
    /// The sidebar's rows, computer by computer (see `relist`).
    pub listed: Vec<DesktopWorkspace>,
    /// The workspaces this device has in its sidebar.
    pub stored: Vec<DesktopWorkspace>,
    /// Every remembered one, the last opened first.
    pub recent: Vec<DesktopWorkspace>,
    /// Names given on this device, for workspaces no computer lists.
    pub names: Vec<(DesktopWorkspace, String)>,
    /// The computers paired workspaces run on, as their runtimes named them.
    pub computers: Vec<(DesktopWorkspace, String)>,
    /// The SSH machines this device saved, for the picker's Other computers.
    pub machines: Vec<SshTarget>,
    /// The computers this device knows with what they list.
    pub sidebar: Vec<SidebarComputer>,
    /// Folders refused since the window opened because they overlap an open
    /// one: no computer lists them, and their row keeps their card.
    pub refused: Vec<DesktopWorkspace>,
}

/// A workspace as its computer lists it.
pub(super) struct Listed<'a> {
    pub computer: &'a cate_client::ListedComputer,
    pub row: &'a cate_client::ListedWorkspace,
}

impl WorkspaceHistory {
    /// The rows of the sidebar. A computer's own list counts; while it never
    /// sent one and is not connected, what this device remembers of it.
    pub fn relist(&mut self) {
        let mut listed: Vec<DesktopWorkspace> = Vec::new();
        let remembered = &self.stored;
        let stored = |key: &str| {
            remembered
                .iter()
                .filter(|workspace| workspace.computer_key() == key)
                .cloned()
                .collect::<Vec<_>>()
        };
        for one in &self.sidebar {
            if one.computer.live || !one.workspaces.is_empty() {
                listed.extend(
                    one.workspaces
                        .iter()
                        .map(|(workspace, _)| workspace.clone()),
                );
            } else {
                listed.extend(stored(&one.computer.key));
            }
        }
        let mut known: BTreeSet<String> = self
            .sidebar
            .iter()
            .map(|one| one.computer.key.clone())
            .collect();
        for workspace in &self.stored {
            let key = workspace.computer_key();
            if known.insert(key.clone()) {
                listed.extend(stored(&key));
            }
        }
        listed.extend(
            self.refused
                .iter()
                .filter(|workspace| self.stored.contains(workspace))
                .cloned(),
        );
        let mut seen = Vec::new();
        listed.retain(|workspace| {
            let new = !seen.contains(workspace);
            seen.push(workspace.clone());
            new
        });
        self.listed = listed;
    }

    /// The remembered workspaces that are not in the sidebar.
    pub fn closed(&self) -> Vec<DesktopWorkspace> {
        let closed = |entry: &&DesktopWorkspace| !self.listed.contains(entry);
        self.recent.iter().filter(closed).cloned().collect()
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

    /// The name a workspace row shows: its computer's, else the one given
    /// here, else its folder's.
    pub fn name(&self, workspace: &DesktopWorkspace) -> String {
        if let Some(listed) = self.on_computer(workspace) {
            return listed.row.name.clone();
        }
        self.names
            .iter()
            .find(|(named, _)| named == workspace)
            .map_or_else(
                || super::workspace_name(workspace),
                |(_, name)| name.clone(),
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
            DesktopWorkspace::Direct { .. } => Some(
                self.computers
                    .iter()
                    .find(|(known, _)| known == workspace)
                    .map_or_else(|| "Remote computer".into(), |(_, name)| name.clone()),
            ),
        }
    }

    /// The other devices that are in it, as its computer says.
    pub fn devices(&self, workspace: &DesktopWorkspace) -> &[DeviceInWorkspace] {
        self.on_computer(workspace)
            .map_or(&[], |listed| &listed.row.devices)
    }

    /// Whether what changes the workspace on its computer can be asked now.
    /// One no computer lists is this device's alone.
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
                key: "this".into(),
                kind: ComputerKind::This,
                name: "This computer".into(),
                state: None,
                live,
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
    fn a_computers_list_is_its_rows_once_it_has_one() {
        let paired = DesktopWorkspace::Direct {
            scope: [1; 32],
            workspace: None,
        };
        let mut history = WorkspaceHistory {
            stored: vec![local("/gone"), paired.clone()],
            sidebar: vec![this(false, &[])],
            ..Default::default()
        };
        // Nothing heard from it: what this device remembers.
        history.relist();
        assert_eq!(history.listed, [local("/gone"), paired.clone()]);

        history.sidebar = vec![this(true, &["/a"])];
        history.relist();
        assert_eq!(history.listed, [local("/a"), paired.clone()]);
        assert_eq!(history.name(&local("/a")), "named /a");
        assert!(history.changeable(&local("/a")));

        // A connected computer that lists nothing has nothing.
        history.sidebar = vec![this(true, &[])];
        history.relist();
        assert_eq!(history.listed, std::slice::from_ref(&paired));

        // A refused folder keeps its row until it is closed.
        history.refused = vec![local("/gone")];
        history.relist();
        assert_eq!(history.listed, [paired.clone(), local("/gone")]);
        history.stored = vec![paired.clone()];
        history.relist();
        assert_eq!(history.listed, [paired]);

        // Its last list stays while it is away, unchangeable.
        history.sidebar = vec![this(false, &["/a"])];
        history.relist();
        assert_eq!(history.listed[0], local("/a"));
        assert!(!history.changeable(&local("/a")));
    }
}
