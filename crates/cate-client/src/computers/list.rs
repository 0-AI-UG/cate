//! The list itself: what this device keeps, what each connected computer says,
//! and the rows made from the two.
use super::{ComputerKind, ComputerState, ComputerTarget, computer_of, workspace_id_on};
use cate_protocol::runtime_rpc::{DirectNetworkMode, RunningWork, valid_machine_name};
use cate_protocol::workspaces_rpc::{self as rpc, DeviceInWorkspace};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The most computers a device keeps.
const MAX_COMPUTERS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredWorkspace {
    /// Its id on its computer.
    pub id: String,
    pub root: String,
    pub name: String,
    pub last_opened_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredComputer {
    pub target: ComputerTarget,
    /// The name it last reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its workspaces as last heard.
    #[serde(default)]
    pub workspaces: Vec<StoredWorkspace>,
}

/// The device's `computers` document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputersFile {
    pub computers: Vec<StoredComputer>,
    /// Sidebar order by workspace id; the others follow, computer by computer.
    pub order: Vec<String>,
}

impl ComputersFile {
    pub fn valid(&self) -> bool {
        let keys: BTreeSet<_> = self.computers.iter().map(|one| one.target.key()).collect();
        self.computers.len() <= MAX_COMPUTERS
            && keys.len() == self.computers.len()
            && self.order.len() <= MAX_COMPUTERS * rpc::MAX_WORKSPACES
            && self.computers.iter().all(|one| {
                one.target.valid()
                    && one.name.as_deref().is_none_or(valid_machine_name)
                    && one.workspaces.len() <= rpc::MAX_WORKSPACES
                    && one.workspaces.iter().all(|workspace| {
                        rpc::valid_workspace_id(&workspace.id)
                            && !workspace.root.is_empty()
                            && workspace.name.len() <= rpc::MAX_WORKSPACE_NAME
                    })
            })
    }
}

/// Where the update of a computer's daemon stands, as this device knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// It runs the older version `from`, and replacing it ends running work
    /// or other people use it: the person decides.
    Waiting {
        from: String,
    },
    Installing,
    Restarting,
    Failed {
        from: String,
        failure: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedComputer {
    pub key: String,
    pub kind: ComputerKind,
    /// As lists name it: this computer, else its label or the name it reported.
    pub name: String,
    /// None while this device is not connected to it and does not try.
    pub state: Option<ComputerState>,
    /// Its workspaces are what it says now, not what it said last.
    pub live: bool,
    /// The devices connected to it, in a workspace or not. Empty until it says.
    pub devices: Vec<rpc::DeviceInWorkspace>,
    /// Who the network lets reach it. None until it says.
    pub network: Option<DirectNetworkMode>,
    pub update: Option<UpdateState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedWorkspace {
    /// Its id on this device.
    pub id: String,
    /// The key of its computer.
    pub computer: String,
    /// Canonical folder on its computer.
    pub root: String,
    pub name: String,
    pub last_opened_at: u64,
    /// Open on its computer, here or anywhere. False while that is not known.
    pub open: bool,
    pub work: Vec<RunningWork>,
    pub devices: Vec<DeviceInWorkspace>,
}

/// The computers of one device.
#[derive(Debug, Default)]
pub struct Computers {
    file: ComputersFile,
    /// What each connected computer says.
    live: BTreeMap<String, Vec<rpc::WorkspaceEntry>>,
    reports: BTreeMap<String, (Vec<rpc::DeviceInWorkspace>, DirectNetworkMode)>,
    updates: BTreeMap<String, UpdateState>,
    states: BTreeMap<String, ComputerState>,
    changed: bool,
}

impl Computers {
    /// This computer comes first when the device runs Cate itself.
    pub fn new(mut file: ComputersFile, runs_here: bool) -> Self {
        let here = ComputerTarget::This;
        if runs_here && !file.computers.iter().any(|one| one.target == here) {
            file.computers.insert(
                0,
                StoredComputer {
                    target: here,
                    name: None,
                    workspaces: Vec::new(),
                },
            );
        }
        Self {
            file,
            ..Self::default()
        }
    }

    pub fn file(&self) -> &ComputersFile {
        &self.file
    }

    /// The document to write, once after each change to it.
    pub fn take_changed(&mut self) -> Option<ComputersFile> {
        std::mem::take(&mut self.changed).then(|| self.file.clone())
    }

    /// The last document could not be written: hand it out again.
    pub fn not_written(&mut self) {
        self.changed = true;
    }

    pub fn target(&self, key: &str) -> Option<&ComputerTarget> {
        self.stored(key).map(|one| &one.target)
    }

    fn stored(&self, key: &str) -> Option<&StoredComputer> {
        self.file
            .computers
            .iter()
            .find(|one| one.target.key() == key)
    }

    fn stored_mut(&mut self, key: &str) -> Option<&mut StoredComputer> {
        self.file
            .computers
            .iter_mut()
            .find(|one| one.target.key() == key)
    }

    /// Adds a computer, or takes how to reach it from now on: a computer paired
    /// with again keeps its list and the workspaces open on it.
    pub fn add(&mut self, target: ComputerTarget) -> String {
        let key = target.key();
        match self.stored_mut(&key) {
            Some(known) if known.target == target => {}
            Some(known) => {
                known.target = target;
                self.changed = true;
            }
            None => {
                self.file.computers.push(StoredComputer {
                    target,
                    name: None,
                    workspaces: Vec::new(),
                });
                self.changed = true;
            }
        }
        key
    }

    /// Drops it with everything kept about it here. Its workspaces stay on it.
    pub fn forget(&mut self, key: &str) -> bool {
        let before = self.file.computers.len();
        self.file.computers.retain(|one| one.target.key() != key);
        self.live.remove(key);
        self.reports.remove(key);
        self.states.remove(key);
        self.file.order.retain(|id| computer_of(id) != key);
        let forgot = before != self.file.computers.len();
        self.changed |= forgot;
        forgot
    }

    /// A computer's connection changed. Only a connected one is live.
    pub fn set_state(&mut self, key: &str, state: Option<ComputerState>) {
        if state != Some(ComputerState::Connected) {
            self.live.remove(key);
            self.reports.remove(key);
        }
        match state {
            Some(state) => self.states.insert(key.to_owned(), state),
            None => self.states.remove(key),
        };
    }

    /// Kept while the computer comes and goes: an update restarts it.
    pub fn set_update(&mut self, key: &str, update: Option<UpdateState>) {
        match update {
            Some(update) => self.updates.insert(key.to_owned(), update),
            None => self.updates.remove(key),
        };
    }

    /// The list a connected computer sent.
    pub fn received(&mut self, key: &str, workspaces: &[rpc::WorkspaceEntry]) {
        let Some(known) = self.stored_mut(key) else {
            return;
        };
        let stored: Vec<_> = workspaces
            .iter()
            .map(|entry| StoredWorkspace {
                id: entry.id.clone(),
                root: entry.root.clone(),
                name: entry.name.clone(),
                last_opened_at: entry.last_opened_at,
            })
            .collect();
        let mut changed = known.workspaces != stored;
        known.workspaces = stored;
        let listed: BTreeSet<_> = workspaces
            .iter()
            .map(|entry| workspace_id_on(key, &entry.id))
            .collect();
        let before = self.file.order.len();
        self.file
            .order
            .retain(|id| computer_of(id) != key || listed.contains(id));
        changed |= before != self.file.order.len();
        self.changed |= changed;
        self.live.insert(key.to_owned(), workspaces.to_vec());
    }

    /// Who a connected computer says is on it and may reach it.
    pub fn reported(
        &mut self,
        key: &str,
        devices: &[rpc::DeviceInWorkspace],
        network: DirectNetworkMode,
    ) {
        if self.stored(key).is_some() {
            self.reports
                .insert(key.to_owned(), (devices.to_vec(), network));
        }
    }

    /// A computer's own name, and for a paired one where it was reached.
    pub fn learned(&mut self, key: &str, name: Option<&str>) {
        let name = name
            .filter(|name| valid_machine_name(name))
            .map(str::to_owned);
        if let Some(known) = self.stored_mut(key)
            && name.is_some()
            && known.name != name
        {
            known.name = name;
            self.changed = true;
        }
    }

    /// Sets the sidebar order.
    pub fn reorder(&mut self, ids: &[String]) {
        let mut seen = BTreeSet::new();
        let order: Vec<_> = ids
            .iter()
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect();
        if order != self.file.order {
            self.file.order = order;
            self.changed = true;
        }
    }

    pub fn computers(&self) -> Vec<ListedComputer> {
        self.file
            .computers
            .iter()
            .map(|one| {
                let key = one.target.key();
                ListedComputer {
                    kind: one.target.kind(),
                    name: name_of(one),
                    state: self.states.get(&key).cloned(),
                    live: self.live.contains_key(&key),
                    devices: self
                        .reports
                        .get(&key)
                        .map_or_else(Vec::new, |(devices, _)| devices.clone()),
                    network: self.reports.get(&key).map(|(_, network)| *network),
                    update: self.updates.get(&key).cloned(),
                    key,
                }
            })
            .collect()
    }

    pub fn computer(&self, key: &str) -> Option<ListedComputer> {
        self.computers().into_iter().find(|one| one.key == key)
    }

    fn rows(&self) -> Vec<ListedWorkspace> {
        let mut rows = Vec::new();
        for one in &self.file.computers {
            let computer = one.target.key();
            let id = |on: &str| workspace_id_on(&computer, on);
            match self.live.get(&computer) {
                Some(live) => rows.extend(live.iter().map(|entry| ListedWorkspace {
                    id: id(&entry.id),
                    computer: computer.clone(),
                    root: entry.root.clone(),
                    name: entry.name.clone(),
                    last_opened_at: entry.last_opened_at,
                    open: entry.open,
                    work: entry.work.clone(),
                    devices: entry.devices.clone(),
                })),
                None => rows.extend(one.workspaces.iter().map(|entry| ListedWorkspace {
                    id: id(&entry.id),
                    computer: computer.clone(),
                    root: entry.root.clone(),
                    name: entry.name.clone(),
                    last_opened_at: entry.last_opened_at,
                    open: false,
                    work: Vec::new(),
                    devices: Vec::new(),
                })),
            }
        }
        rows
    }

    /// Every workspace, in sidebar order.
    pub fn entries(&self) -> Vec<ListedWorkspace> {
        let rank: BTreeMap<_, _> = self
            .file
            .order
            .iter()
            .enumerate()
            .map(|(index, id)| (id.as_str(), index))
            .collect();
        let mut rows = self.rows();
        rows.sort_by_key(|row| rank.get(row.id.as_str()).copied().unwrap_or(usize::MAX));
        rows
    }

    /// The same, last opened first.
    pub fn recent(&self) -> Vec<ListedWorkspace> {
        let mut rows = self.rows();
        rows.sort_by_key(|row| std::cmp::Reverse(row.last_opened_at));
        rows
    }

    pub fn get(&self, id: &str) -> Option<ListedWorkspace> {
        self.rows().into_iter().find(|row| row.id == id)
    }

    /// Every computer with its workspaces in sidebar order, this computer first.
    pub fn groups(&self) -> Vec<(ListedComputer, Vec<ListedWorkspace>)> {
        let mut entries = self.entries();
        self.computers()
            .into_iter()
            .map(|computer| {
                let (of, rest) = std::mem::take(&mut entries)
                    .into_iter()
                    .partition(|row| row.computer == computer.key);
                entries = rest;
                (computer, of)
            })
            .collect()
    }

    /// Of the workspaces open on this device, those their computer no longer
    /// lists (removed elsewhere, or its computer forgotten); they close.
    pub fn unlisted<'a>(&self, open: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let listed: BTreeSet<_> = self.rows().into_iter().map(|row| row.id).collect();
        open.into_iter()
            .filter(|id| !listed.contains(*id))
            .map(str::to_owned)
            .collect()
    }

    /// Where a workspace is, to show next to its name: its folder, with the
    /// computer when it is on another one.
    pub fn location(&self, row: &ListedWorkspace) -> String {
        match self.stored(&row.computer) {
            Some(one) if one.target != ComputerTarget::This => {
                format!("{}:{}", name_of(one), row.root)
            }
            _ => row.root.clone(),
        }
    }

    /// The workspaces open on a computer, which a device started again joins.
    pub fn open_on(&self, key: &str) -> Vec<String> {
        self.live.get(key).map_or_else(Vec::new, |live| {
            live.iter()
                .filter(|entry| entry.open)
                .map(|entry| workspace_id_on(key, &entry.id))
                .collect()
        })
    }
}

fn name_of(computer: &StoredComputer) -> String {
    match &computer.target {
        ComputerTarget::This => "This computer".into(),
        ComputerTarget::Paired { .. } => computer
            .name
            .clone()
            .unwrap_or_else(|| "Remote computer".into()),
        ComputerTarget::Ssh { command } => ssh_label(command),
        ComputerTarget::Wsl { distribution } => format!("WSL {distribution}"),
    }
}

/// The user and host of an ssh command line.
fn ssh_label(command: &str) -> String {
    command
        .split_whitespace()
        .skip(1)
        .find(|word| word.contains('@'))
        .or_else(|| command.split_whitespace().next_back())
        .unwrap_or(command)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0000000000000000000000000000000a";
    const B: &str = "0000000000000000000000000000000b";

    fn entry(id: &str, open: bool, opened: u64) -> rpc::WorkspaceEntry {
        rpc::WorkspaceEntry {
            id: id.into(),
            root: format!("/work/{id}"),
            name: id.into(),
            open,
            last_opened_at: opened,
            work: Vec::new(),
            devices: Vec::new(),
        }
    }

    fn studio(port: u16) -> ComputerTarget {
        ComputerTarget::Paired {
            scope: [1; 32],
            runtime_key: vec![2; 44],
            direct: ([127, 0, 0, 1], port).into(),
        }
    }

    fn ids(rows: &[ListedWorkspace]) -> Vec<String> {
        rows.iter().map(|row| row.id.clone()).collect()
    }

    #[test]
    fn a_computers_list_is_kept_while_it_is_away_and_its_order_is_this_devices() {
        let mut computers = Computers::new(ComputersFile::default(), true);
        let paired = computers.add(studio(4000));
        computers.set_state("this", Some(ComputerState::Connected));
        computers.received("this", &[entry(A, true, 2), entry(B, false, 5)]);
        computers.set_state(&paired, Some(ComputerState::Connected));
        computers.received(&paired, &[entry(A, false, 9)]);
        computers.learned(&paired, Some("studio"));
        let (here_a, here_b, there) = (
            workspace_id_on("this", A),
            workspace_id_on("this", B),
            workspace_id_on(&paired, A),
        );
        assert_eq!(
            ids(&computers.entries()),
            [&here_a, &here_b, &there].map(String::clone)
        );
        assert_eq!(
            ids(&computers.recent()),
            [&there, &here_b, &here_a].map(String::clone)
        );
        computers.reorder(&[there.clone(), here_b.clone(), there.clone()]);
        assert_eq!(
            ids(&computers.entries()),
            [&there, &here_b, &here_a].map(String::clone)
        );
        assert!(computers.entries()[2].open);

        // Away: the last list, nothing open or running.
        computers.set_state("this", None);
        assert!(!computers.computer("this").unwrap().live);
        assert!(!computers.entries()[2].open);
        assert_eq!(computers.entries().len(), 3);

        let written = computers.take_changed().unwrap();
        assert!(written.valid());
        assert!(computers.take_changed().is_none());
        let written = serde_json::to_string(&written).unwrap();
        let read = Computers::new(serde_json::from_str(&written).unwrap(), true);
        assert_eq!(ids(&read.entries()), ids(&computers.entries()));
        assert_eq!(read.computer(&paired).unwrap().name, "studio");
        assert_eq!(
            read.location(&read.entries()[0]),
            format!("studio:/work/{A}")
        );
        assert_eq!(read.location(&read.entries()[1]), format!("/work/{B}"));
    }

    #[test]
    fn what_a_computer_no_longer_lists_closes_and_leaves_the_order() {
        let mut computers = Computers::new(ComputersFile::default(), true);
        computers.set_state("this", Some(ComputerState::Connected));
        computers.received("this", &[entry(A, true, 1), entry(B, true, 2)]);
        let (a, b) = (workspace_id_on("this", A), workspace_id_on("this", B));
        computers.reorder(&[b.clone(), a.clone()]);
        assert_eq!(computers.open_on("this"), [a.clone(), b.clone()]);
        computers.received("this", &[entry(A, true, 1)]);
        assert_eq!(computers.unlisted([a.as_str(), b.as_str()]), [b]);
        assert_eq!(computers.file().order, [a]);
    }

    #[test]
    fn pairing_again_keeps_the_list_and_forgetting_drops_all_of_it() {
        let mut computers = Computers::new(ComputersFile::default(), false);
        let key = computers.add(studio(4000));
        computers.set_state(&key, Some(ComputerState::Connected));
        computers.received(&key, &[entry(A, true, 1)]);
        computers.reorder(&[workspace_id_on(&key, A)]);
        assert_eq!(computers.add(studio(5000)), key);
        assert_eq!(computers.computers().len(), 1);
        assert_eq!(computers.entries().len(), 1);
        assert!(computers.forget(&key));
        assert!(computers.entries().is_empty() && computers.file().order.is_empty());
        assert!(!computers.forget(&key));
    }

    #[test]
    fn an_ssh_computer_is_named_by_who_and_where() {
        let mut computers = Computers::new(ComputersFile::default(), false);
        let key = computers.add(ComputerTarget::Ssh {
            command: "ssh -p 22 me@box".into(),
        });
        assert_eq!(computers.computer(&key).unwrap().name, "me@box");
        let groups = computers.groups();
        assert_eq!(groups.len(), 1);
        assert!(groups[0].1.is_empty());
    }
}
