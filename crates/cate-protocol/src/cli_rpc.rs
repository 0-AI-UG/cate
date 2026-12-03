//! The Cate API policy callers are admitted under. It is stored as the `cli*`
//! workspace settings of the cate-model catalog and served by the generic
//! workspace settings service.

use cate_model::settings::SettingsTable;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApiArea {
    Panels,
    Canvas,
    Terminal,
    Browser,
    Editor,
    Agent,
    Notification,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiAccess {
    Read,
    Control,
    ReadOrControl,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiExtra {
    None,
    Passwords,
    Skills,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaPolicy {
    pub read: bool,
    pub control: bool,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliPolicy {
    pub enabled: bool,
    pub panels: AreaPolicy,
    pub canvas: AreaPolicy,
    pub terminal: AreaPolicy,
    pub browser: AreaPolicy,
    pub editor: AreaPolicy,
    pub agent: AreaPolicy,
    pub notification: AreaPolicy,
    pub passwords: bool,
    pub skills: bool,
}
impl CliPolicy {
    /// The policy the `cli*` workspace settings grant. A missing or invalid
    /// key follows its catalog default.
    pub fn from_settings(values: &Map<String, Value>) -> Self {
        let table = SettingsTable::workspace();
        let mut policy = Self::default();
        for (key, field) in policy.fields() {
            *field = values
                .get(key)
                .filter(|value| table.validate(key, value))
                .or(table.default_value(key).as_ref())
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        policy
    }

    /// The `cli*` workspace settings of this policy.
    pub fn to_settings(&self) -> Map<String, Value> {
        let mut policy = self.clone();
        policy
            .fields()
            .into_iter()
            .map(|(key, field)| (key.to_owned(), Value::Bool(*field)))
            .collect()
    }

    fn fields(&mut self) -> [(&'static str, &mut bool); 17] {
        [
            ("cliEnabled", &mut self.enabled),
            ("cliPanelReadEnabled", &mut self.panels.read),
            ("cliPanelControlEnabled", &mut self.panels.control),
            ("cliCanvasReadEnabled", &mut self.canvas.read),
            ("cliCanvasControlEnabled", &mut self.canvas.control),
            ("cliTerminalReadEnabled", &mut self.terminal.read),
            ("cliTerminalInputEnabled", &mut self.terminal.control),
            ("cliBrowserReadEnabled", &mut self.browser.read),
            ("cliBrowserControlEnabled", &mut self.browser.control),
            ("cliEditorReadEnabled", &mut self.editor.read),
            ("cliEditorControlEnabled", &mut self.editor.control),
            ("cliAgentReadEnabled", &mut self.agent.read),
            ("cliAgentControlEnabled", &mut self.agent.control),
            ("cliNotificationReadEnabled", &mut self.notification.read),
            (
                "cliNotificationControlEnabled",
                &mut self.notification.control,
            ),
            ("cliBrowserPasswordsEnabled", &mut self.passwords),
            ("cliSkillInstallEnabled", &mut self.skills),
        ]
    }

    pub fn allows(&self, area: ApiArea, access: ApiAccess, extra: ApiExtra) -> bool {
        let area = match area {
            ApiArea::Panels => self.panels,
            ApiArea::Canvas => self.canvas,
            ApiArea::Terminal => self.terminal,
            ApiArea::Browser => self.browser,
            ApiArea::Editor => self.editor,
            ApiArea::Agent => self.agent,
            ApiArea::Notification => self.notification,
        };
        self.enabled
            && match access {
                ApiAccess::Read => area.read,
                ApiAccess::Control => area.control,
                ApiAccess::ReadOrControl => area.read || area.control,
            }
            && match extra {
                ApiExtra::None => true,
                ApiExtra::Passwords => self.passwords,
                ApiExtra::Skills => self.skills,
            }
    }
}
