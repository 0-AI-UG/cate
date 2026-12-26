//! The whole state the app draws (`CoreState` in `ios/Cate/Core`). Every key
//! is always there: the app's decoder has no defaults.

use super::{device::Settings, theme};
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
    machines: [(); 0],
    workspaces: [(); 0],
    trust_prompt: Option<()>,
    link_open_target: super::device::LinkOpenTarget,
    link_prompt: Option<()>,
    threads: [(); 0],
    unreported_agents: Option<()>,
    search: Value,
    theme: &'a Value,
    context_modes: Vec<Value>,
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

    pub(super) fn json(&self) -> String {
        use RelationContextMode::{Always, Auto, Off, Once};
        let snapshot = Snapshot {
            client_id: &self.client_id,
            machines: [],
            workspaces: [],
            trust_prompt: None,
            link_open_target: self.settings.link_open_target,
            link_prompt: None,
            threads: [],
            unreported_agents: None,
            search: json!({ "query": self.query, "workspaceIds": [] }),
            theme: &self.theme,
            context_modes: [Auto, Once, Always, Off]
                .map(|mode| json!({ "mode": mode, "label": mode.label() }))
                .to_vec(),
        };
        // Strings, numbers and lists only: it always serialises.
        serde_json::to_string(&snapshot).unwrap_or_default()
    }
}
