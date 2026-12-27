//! The whole state the app draws (`CoreState` in `ios/Cate/Core`). Every key
//! is always there: the app's decoder has no defaults.

use super::links::SpotRequest;
use super::{
    agents::{Agent, Agents, ChangedLines},
    computers::Machines,
    device::Settings,
    map, panels, theme, words,
    workspaces::Workspaces,
};
use cate_client::ComputerState;
use cate_client::{Thread, WorkspaceThreads, worktree_name};
use cate_model::{Document, PanelId, matches_search, relations::RelationContextMode};
use cate_protocol::repository_rpc::Checkouts;
use serde::Serialize;
use serde_json::{Value, json};

pub(super) struct State {
    client_id: String,
    pub(super) settings: Settings,
    query: String,
    dark: bool,
    theme: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    client_id: &'a str,
    machines: Vec<Machine>,
    workspaces: Vec<Workspace>,
    trust_prompt: Option<Value>,
    link_open_target: super::device::LinkOpenTarget,
    link_prompt: Option<Value>,
    spot_request: Option<&'a SpotRequest>,
    threads: Vec<MobileThread>,
    unreported_agents: Option<Value>,
    search: Value,
    theme: &'a Value,
    context_modes: Vec<Value>,
}

/// `MobileMachine`.
#[derive(Serialize)]
struct Machine {
    id: String,
    name: String,
    connection: words::Connection,
    power: Option<Value>,
    push: Option<Value>,
}

/// `MobileWorkspace`.
#[derive(Serialize)]
struct Workspace {
    id: String,
    machine: String,
    name: String,
    root: String,
    open: bool,
    connection: words::Connection,
    panels: Option<Vec<panels::Panel>>,
    worktrees: Vec<panels::Worktree>,
    relations: Vec<map::Relation>,
    agents: Vec<Agent>,
    others: Vec<panels::Other>,
}

impl State {
    pub(super) fn new(client_id: String, settings: Settings) -> Self {
        // Dark until the app says otherwise: the default theme is dark.
        let theme = theme::active(&settings.theme, true);
        Self {
            client_id,
            settings,
            query: String::new(),
            dark: true,
            theme,
        }
    }

    /// The app's appearance, which a theme that follows the system takes.
    pub(super) fn set_dark(&mut self, dark: bool) {
        if dark != self.dark {
            self.dark = dark;
            self.theme = theme::active(&self.settings.theme, dark);
        }
    }

    pub(super) fn set_query(&mut self, query: &str) {
        self.query = query.trim().to_owned();
    }

    pub(super) fn json(
        &self,
        computers: &Machines,
        opened: &Workspaces,
        agents: &mut Agents,
        link: Option<&str>,
        spot: Option<&SpotRequest>,
    ) -> String {
        use RelationContextMode::{Always, Auto, Off, Once};
        let machines: Vec<_> = computers
            .list()
            .computers()
            .into_iter()
            .map(|computer| Machine {
                connection: computers.connection(&computer.key),
                power: computers.power(&computer.key),
                push: computers.push(&computer.key),
                id: computer.key,
                name: computer.name,
            })
            .collect();
        agents.reading();
        let mut threads = Vec::new();
        let mut unreported = 0;
        let mut first_unreported = None;
        let workspaces: Vec<_> = computers
            .list()
            .entries()
            .into_iter()
            .map(|row| {
                let contents = opened.contents(&row.id);
                let rows =
                    contents.map_or_else(Vec::new, |contents| agents.rows(&row.id, contents));
                if let Some(contents) = contents {
                    let read = agents.threads(&row.id, contents);
                    if read.unreported > 0 {
                        unreported += read.unreported;
                        first_unreported.get_or_insert_with(|| row.id.clone());
                    }
                    let machine = computers
                        .list()
                        .computer(&row.computer)
                        .map_or_else(String::new, |computer| computer.name);
                    if let Some(document) = contents.document.as_deref() {
                        let git = contents.checkouts.as_deref();
                        let workspace = (row.id.as_str(), row.name.as_str(), machine.as_str());
                        threads.extend(listed(workspace, document, git, read, &rows));
                    }
                }
                let (panels, worktrees) = contents.map_or_else(
                    || (None, Vec::new()),
                    |contents| panels::listed(contents, &row.root, &self.theme),
                );
                let others = contents.map_or_else(Vec::new, |contents| {
                    panels::others(contents, &self.client_id)
                });
                Workspace {
                    connection: match opened.state(&row.id) {
                        None => words::not_open(),
                        // While its computer is away it says what the computer
                        // does.
                        Some(state) if computers.live(&row.computer) => {
                            words::workspace(state, std::time::Instant::now())
                        }
                        Some(ComputerState::Closed) => words::not_open(),
                        Some(_) => computers.connection(&row.computer),
                    },
                    id: row.id,
                    machine: row.computer,
                    name: row.name,
                    root: row.root,
                    open: row.open,
                    panels,
                    worktrees,
                    relations: contents
                        .and_then(|contents| contents.document.as_deref())
                        .map_or_else(Vec::new, map::relations),
                    agents: rows,
                    others,
                }
            })
            .collect();
        threads
            .retain(|thread| matches_search(&self.query, &[&thread.title, &thread.workspace_name]));
        let found: Vec<_> = workspaces
            .iter()
            .filter(|row| matches_search(&self.query, &[&row.name]))
            .map(|row| row.id.clone())
            .collect();
        let trust_prompt = opened.trust_question().and_then(|id| {
            let row = computers.list().get(id)?;
            Some(json!({ "workspaceId": id, "label": computers.list().location(&row) }))
        });
        let snapshot = Snapshot {
            client_id: &self.client_id,
            machines,
            workspaces,
            trust_prompt,
            link_open_target: self.settings.link_open_target,
            link_prompt: link.map(|url| json!({ "url": url })),
            spot_request: spot,
            threads,
            unreported_agents: first_unreported
                .map(|id| json!({ "count": unreported, "workspaceId": id })),
            search: json!({ "query": self.query, "workspaceIds": found }),
            theme: &self.theme,
            context_modes: [Auto, Once, Always, Off]
                .map(|mode| json!({ "mode": mode, "label": mode.label() }))
                .to_vec(),
        };
        // Strings, numbers and lists only: it always serialises.
        serde_json::to_string(&snapshot).unwrap_or_default()
    }
}

/// `MobileThread`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MobileThread {
    key: String,
    workspace_id: String,
    workspace_name: String,
    machine_name: String,
    panel_id: String,
    panel_type: Value,
    title: String,
    agent_id: &'static str,
    agent_name: &'static str,
    worktree: Option<String>,
    attention: Option<String>,
    since: Option<u64>,
    changed_lines: Option<ChangedLines>,
}

fn listed(
    (workspace, name, machine): (&str, &str, &str),
    document: &Document,
    git: Option<&Checkouts>,
    read: WorkspaceThreads,
    agents: &[Agent],
) -> Vec<MobileThread> {
    let thread = |thread: Thread| {
        let panel = document.panels.get(&thread.panel)?;
        let agent = agents
            .iter()
            .find(|agent| agent.panel_id == thread.panel.as_str());
        Some(MobileThread {
            key: json!([workspace, thread.panel.as_str()]).to_string(),
            workspace_id: workspace.to_owned(),
            workspace_name: name.to_owned(),
            machine_name: machine.to_owned(),
            panel_id: thread.panel.as_str().to_owned(),
            panel_type: json!(panel.kind),
            title: thread.title,
            agent_id: thread.provider.as_str(),
            agent_name: thread.provider.definition().display_name,
            worktree: worktree_label(document, git, &thread.panel),
            attention: agent.and_then(|agent| agent.attention.clone()),
            since: agent.map(|agent| agent.since),
            changed_lines: agent.and_then(|agent| agent.changed_lines),
        })
    };
    read.threads.into_iter().filter_map(thread).collect()
}

/// The label of the linked checkout a panel is in (Electron `worktreeLabel`).
fn worktree_label(document: &Document, git: Option<&Checkouts>, panel: &PanelId) -> Option<String> {
    let id = document.panels.get(panel)?.worktree.as_ref()?;
    let worktree = document.worktrees.get(id)?;
    let none = Checkouts::default();
    Some(worktree_name(worktree, git.unwrap_or(&none)))
}
