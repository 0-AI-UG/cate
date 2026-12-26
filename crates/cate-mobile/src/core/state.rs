//! The whole state the app draws (`CoreState` in `ios/Cate/Core`). Every key
//! is always there: the app's decoder has no defaults.

use super::{computers::Machines, device::Settings, theme, words, workspaces::Workspaces};
use cate_client::ComputerState;
use cate_model::relations::RelationContextMode;
use serde::Serialize;
use serde_json::{Value, json};

pub(super) struct State {
    client_id: String,
    pub(super) settings: Settings,
    query: String,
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
    link_prompt: Option<()>,
    threads: [(); 0],
    unreported_agents: Option<()>,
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
    push: Option<()>,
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
    panels: Option<()>,
    worktrees: [(); 0],
    relations: [(); 0],
    agents: [(); 0],
    others: [(); 0],
}

impl State {
    pub(super) fn new(client_id: String, settings: Settings) -> Self {
        Self {
            client_id,
            settings,
            query: String::new(),
            theme: theme::active(),
        }
    }

    pub(super) fn set_query(&mut self, query: &str) {
        self.query = query.trim().to_owned();
    }

    pub(super) fn json(&self, computers: &Machines, opened: &Workspaces) -> String {
        use RelationContextMode::{Always, Auto, Off, Once};
        let machines: Vec<_> = computers
            .list()
            .computers()
            .into_iter()
            .map(|computer| Machine {
                connection: computers.connection(&computer.key),
                power: computers.power(&computer.key),
                id: computer.key,
                name: computer.name,
                push: None,
            })
            .collect();
        let workspaces: Vec<_> = computers
            .list()
            .entries()
            .into_iter()
            .map(|row| Workspace {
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
                panels: None,
                worktrees: [],
                relations: [],
                agents: [],
                others: [],
            })
            .collect();
        let search = self.query.to_lowercase();
        let found: Vec<_> = workspaces
            .iter()
            .filter(|row| row.name.to_lowercase().contains(&search))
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
            link_prompt: None,
            threads: [],
            unreported_agents: None,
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
