//! The shown workspace's shared settings from the runtime's generic workspace
//! settings service. The Tools settings page shows the terminal shell and the
//! search engine. The service is observed while the
//! workspace is connected: its canvas follows a change too. Edits show at once
//! through the optimistic client owner and roll back when the runtime refuses
//! them.

use super::{WorkspacesView, bind_button_action, design, worker::Request};
use crate::native_ui::design::ui_px;
use cate_client::{MachineSettingEdit, MachineSettings, MachineSettingsUpdate, ReconnectState};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_model::settings::SettingsTable;
use cate_protocol::{
    RpcErrorCode,
    runtime_rpc::{MachineSettingChange, MachineSettingsFeed},
};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, Window,
    base::Disableable,
    component::{
        Sizable,
        button::Button,
        input::{Input, InputState},
    },
    div,
    prelude::*,
};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::time::Instant;

const RETRY_DELAY: Duration = Duration::from_secs(1);

const READ_ERROR: &str = "Could not read workspace settings. Retrying…";
const CHANGED: &str = "Workspace settings changed outside Cate. Review them and try again.";
const SAVE_ERROR: &str = "The computer did not confirm the workspace setting.";
const CLOSED: &str = "The connection closed before confirming the workspace setting.";

/// A view that shows workspace settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SettingsViewer {
    Browser,
    Cli,
    Terminal,
}

#[derive(Clone)]
pub(super) enum WorkspaceSettingsIntent {
    Toggle(SettingsViewer),
    /// Observes for the viewer, or lets go.
    Show(SettingsViewer, bool),
    Set {
        key: &'static str,
        value: Value,
    },
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct WorkspaceSettingsScreen {
    viewers: std::collections::BTreeSet<SettingsViewer>,
    /// Runtime values with a pending edit on top; `None` before the first
    /// snapshot.
    values: Option<Map<String, Value>>,
    saving: bool,
    error: Option<&'static str>,
}

impl WorkspaceSettingsScreen {
    pub(super) fn viewing(&self, viewer: SettingsViewer) -> bool {
        self.viewers.contains(&viewer)
    }

    fn open(&self) -> bool {
        !self.viewers.is_empty()
    }

    pub(super) fn values(&self) -> Option<&Map<String, Value>> {
        self.values.as_ref()
    }

    pub(super) fn value(&self, key: &str) -> Option<&Value> {
        self.values.as_ref()?.get(key)
    }

    pub(super) fn saving(&self) -> bool {
        self.saving
    }

    pub(super) fn error(&self) -> Option<&'static str> {
        self.error
    }
}

pub(super) struct WorkspaceSettingsOwner {
    screen: WorkspaceSettingsScreen,
    settings: MachineSettings,
    pending: Option<MachineSettingEdit>,
    retry: Option<Instant>,
}

impl Default for WorkspaceSettingsOwner {
    fn default() -> Self {
        Self {
            screen: WorkspaceSettingsScreen::default(),
            settings: MachineSettings::new(SettingsTable::machine()),
            pending: None,
            retry: None,
        }
    }
}

impl WorkspaceSettingsOwner {
    pub(super) fn screen(&self) -> &WorkspaceSettingsScreen {
        &self.screen
    }

    pub(super) fn retry_deadline(&self) -> Option<Instant> {
        self.retry
    }

    pub(super) fn act(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        intent: WorkspaceSettingsIntent,
    ) {
        match intent {
            WorkspaceSettingsIntent::Show(viewer, shown) => {
                if self.screen.viewing(viewer) != shown {
                    self.act(client, WorkspaceSettingsIntent::Toggle(viewer));
                }
            }
            WorkspaceSettingsIntent::Toggle(viewer) => {
                if !self.screen.viewers.remove(&viewer) {
                    self.screen.viewers.insert(viewer);
                }
                self.screen.error = None;
                self.retry = None;
            }
            WorkspaceSettingsIntent::Set { key, value } => {
                let Some(client) = client.filter(|_| {
                    self.screen.open() && self.pending.is_none() && self.settings.is_ready()
                }) else {
                    return;
                };
                if self.settings.get(key).as_ref() == Some(&value) {
                    return;
                }
                let Ok(edit) = self.settings.edit(key, value) else {
                    return;
                };
                let change = MachineSettingChange {
                    key: edit.key.clone(),
                    value: edit.value.clone(),
                };
                if client.set_machine_setting(&change) {
                    self.pending = Some(edit);
                    self.screen.error = None;
                } else {
                    self.settings.settle(&edit);
                    self.screen.error = Some(SAVE_ERROR);
                }
                self.publish();
            }
        }
    }

    pub(super) fn reconcile(&mut self, client: Option<&mut LocalReconnectSession>) {
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            if self.pending.is_some() && self.screen.open() {
                self.screen.error = Some(CLOSED);
            }
            self.reset();
            return;
        };
        if let Some((reply, observed)) = client.take_machine_settings_reply() {
            self.receive(reply, observed);
        }
        if self.pending.is_none() && self.retry.is_none_or(|retry| retry <= Instant::now()) {
            self.retry = None;
            client.observe_machine_settings(self.settings.cursor());
        }
        self.publish();
    }

    /// The settings are the computer's and carry its epoch, not the
    /// workspace's; `MachineSettings` follows that epoch itself. Leaving a
    /// computer resets it, so a later change of that computer is not shown.
    fn receive(
        &mut self,
        reply: Result<MachineSettingsFeed, cate_protocol::RpcError>,
        observed: bool,
    ) {
        let edit = if observed { None } else { self.pending.take() };
        match reply {
            Ok(feed) => {
                if self.settings.apply(feed) == MachineSettingsUpdate::Resubscribe {
                    self.retry = None;
                }
                if self.screen.error == Some(READ_ERROR) {
                    self.screen.error = None;
                }
            }
            Err(error) if edit.is_some() => {
                self.screen.error = Some(match error.code {
                    RpcErrorCode::Conflict => CHANGED,
                    _ => SAVE_ERROR,
                });
            }
            Err(_) => {
                self.screen.error = Some(READ_ERROR);
                self.retry = Some(Instant::now() + RETRY_DELAY);
            }
        }
        if let Some(edit) = edit {
            self.settings.settle(&edit);
        }
    }

    fn reset(&mut self) {
        self.settings = MachineSettings::new(SettingsTable::machine());
        self.pending = None;
        self.retry = None;
        self.publish();
    }

    fn publish(&mut self) {
        self.screen.values = self.settings.is_ready().then(|| self.settings.values());
        self.screen.saving = self.pending.is_some();
    }
}

/// Text inputs survive renders until the runtime value they edit changes.
#[derive(Default)]
pub(super) struct WorkspaceSettingsInputs {
    shell: Option<(Entity<InputState>, String)>,
}

/// A text input showing `shown` until the runtime value changes.
fn text_input(
    slot: &mut Option<(Entity<InputState>, String)>,
    shown: &str,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> Entity<InputState> {
    if slot.as_ref().is_none_or(|(_, current)| current != shown) {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Automatic")
                .default_value(shown.to_owned())
        });
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        *slot = Some((state, shown.to_owned()));
    }
    slot.as_ref().expect("settings input").0.clone()
}

fn send(
    view: &mut WorkspacesView,
    folder: &DesktopWorkspace,
    intent: WorkspaceSettingsIntent,
    cx: &mut Context<WorkspacesView>,
) {
    view.request(
        Request::MachineSettings {
            folder: folder.clone(),
            intent,
        },
        cx,
    );
}

/// The search engine's row of the Tools page.
fn search_engine(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    cx: &mut Context<WorkspacesView>,
) -> gpui_kit::Div {
    let current = screen
        .value("browserSearchEngine")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let search = choice(
        screen,
        folder,
        "workspace-browser-search-engine",
        "Search engine",
        "browserSearchEngine",
        current,
        &[
            ("google", "Google"),
            ("duckDuckGo", "DuckDuckGo"),
            ("bing", "Bing"),
            ("brave", "Brave"),
        ],
        cx,
    );
    design::setting_row(
        "Search engine",
        Some("Used when you type a search into a browser's address bar.".into()),
        search,
        cx,
    )
}

/// The Tools page: the terminal shell and the search engine.
pub(super) fn render_tools(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    inputs: &mut WorkspaceSettingsInputs,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let Some(shell) = screen.value("defaultShellPath").and_then(Value::as_str) else {
        inputs.shell = None;
        return div()
            .text_sm()
            .child(screen.error.unwrap_or("Waiting for workspace settings…"))
            .into_any_element();
    };
    let shell = shell.to_owned();
    let shell_state = text_input(&mut inputs.shell, &shell, window, cx);
    let entered_shell_path = entered_shell(&shell_state.read(cx).value());
    let apply_shell = {
        let folder = folder.clone();
        let state = shell_state.clone();
        bind_button_action(
            Button::new("workspace-default-shell-apply")
                .small()
                .label("Apply")
                .disabled(
                    screen.saving
                        || entered_shell_path
                            .as_ref()
                            .is_none_or(|path| *path == shell),
                ),
            cx,
            move |view, _, cx| {
                if let Some(path) = entered_shell(&state.read(cx).value()) {
                    send(
                        view,
                        &folder,
                        WorkspaceSettingsIntent::Set {
                            key: "defaultShellPath",
                            value: json!(path),
                        },
                        cx,
                    );
                }
            },
        )
    };
    div()
        .flex()
        .flex_col()
        .child(design::setting_row(
            "Terminal shell",
            Some(
                "Path of the shell new terminals start. Blank uses the computer's default.".into(),
            ),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div().w(ui_px(220.)).child(
                        Input::new(&shell_state)
                            .id("workspace-default-shell")
                            .aria_label("Terminal shell"),
                    ),
                )
                .child(apply_shell),
            cx,
        ))
        .child(search_engine(screen, folder, cx))
        .when_some(screen.error, |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
}

/// The trimmed shell path the catalog accepts for `defaultShellPath`;
/// empty auto-detects.
fn entered_shell(value: &str) -> Option<String> {
    let value = value.trim();
    SettingsTable::machine()
        .validate("defaultShellPath", &json!(value))
        .then(|| value.to_owned())
}

#[allow(clippy::too_many_arguments)]
fn choice(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    id: &'static str,
    label: &'static str,
    key: &'static str,
    current: &str,
    choices: &'static [(&'static str, &'static str)],
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let shown = choices
        .iter()
        .find(|(value, _)| *value == current)
        .map_or(current.to_owned(), |(_, label)| (*label).to_owned());
    let entity = cx.entity().downgrade();
    let folder = folder.clone();
    design::select(
        id,
        label,
        shown,
        current.to_owned(),
        choices
            .iter()
            .map(|(value, label)| ((*value).to_owned(), (*label).into()))
            .collect(),
        move |value, _, cx| {
            let _ = entity.update(cx, |view, cx| {
                send(
                    view,
                    &folder,
                    WorkspaceSettingsIntent::Set {
                        key,
                        value: json!(value),
                    },
                    cx,
                );
            });
        },
    )
    .disabled(screen.saving)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;

    fn snapshot(epoch: &EpochId, revision: u64, shell: &str) -> MachineSettingsFeed {
        let mut values = SettingsTable::machine().defaults();
        values.insert("defaultShellPath".into(), json!(shell));
        MachineSettingsFeed::Snapshot {
            epoch: epoch.clone(),
            revision,
            values,
        }
    }

    fn edit(owner: &mut WorkspaceSettingsOwner, value: &str) {
        let edit = owner
            .settings
            .edit("defaultShellPath", json!(value))
            .unwrap();
        owner.pending = Some(edit);
        owner.publish();
    }

    #[test]
    fn a_confirmed_shell_edit_stays_and_a_refused_one_rolls_back() {
        let epoch = EpochId::new("workspace-settings").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.screen.viewers.insert(SettingsViewer::Browser);
        owner.receive(Ok(snapshot(&epoch, 2, "")), true);
        owner.publish();
        assert_eq!(owner.screen().value("defaultShellPath"), Some(&json!("")));

        edit(&mut owner, "/bin/home");
        assert!(owner.screen().saving);
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/home"))
        );
        let reply = MachineSettingsFeed::Change {
            epoch: epoch.clone(),
            revision: 3,
            patch: [("defaultShellPath".into(), json!("/bin/home"))]
                .into_iter()
                .collect(),
        };
        owner.receive(Ok(reply), false);
        owner.publish();
        assert!(!owner.screen().saving);
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/home"))
        );

        edit(&mut owner, "/bin/refused");
        owner.receive(
            Err(cate_protocol::RpcError {
                code: RpcErrorCode::Conflict,
                message: "changed".into(),
            }),
            false,
        );
        owner.publish();
        assert_eq!(owner.screen().error, Some(CHANGED));
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/home"))
        );
    }

    #[test]
    fn workspace_settings_project_the_attached_value_and_clear_on_detach() {
        let epoch = EpochId::new("workspace-settings").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.act(
            None,
            WorkspaceSettingsIntent::Toggle(SettingsViewer::Browser),
        );
        assert_eq!(owner.settings.get("cliEnabled"), Some(json!(true)));
        assert_eq!(owner.screen().value("cliEnabled"), None);

        let mut values = SettingsTable::machine().defaults();
        values.insert("cliEnabled".into(), json!(false));
        owner.receive(
            Ok(MachineSettingsFeed::Snapshot {
                epoch: epoch.clone(),
                revision: 1,
                values,
            }),
            true,
        );
        owner.publish();
        assert_eq!(owner.screen().value("cliEnabled"), Some(&json!(false)));

        owner.act(
            None,
            WorkspaceSettingsIntent::Set {
                key: "cliEnabled",
                value: json!(true),
            },
        );
        assert_eq!(owner.screen().value("cliEnabled"), Some(&json!(false)));
        assert!(!owner.screen().saving());

        owner.receive(
            Ok(MachineSettingsFeed::Change {
                epoch: epoch.clone(),
                revision: 2,
                patch: [("cliEnabled".into(), json!(true))].into_iter().collect(),
            }),
            true,
        );
        owner.publish();
        assert_eq!(owner.screen().value("cliEnabled"), Some(&json!(true)));

        owner.reconcile(None);
        assert_eq!(owner.screen().value("cliEnabled"), None);
        assert_eq!(owner.settings.get("cliEnabled"), Some(json!(true)));
    }

    #[test]
    fn the_default_shell_edit_targets_the_workspace_setting() {
        assert_eq!(entered_shell("  /bin/zsh "), Some("/bin/zsh".into()));
        assert_eq!(entered_shell("   "), Some(String::new()));
        let epoch = EpochId::new("workspace-shell").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.screen.viewers.insert(SettingsViewer::Terminal);
        owner.receive(Ok(snapshot(&epoch, 1, "")), true);
        owner.publish();
        assert_eq!(owner.screen().value("defaultShellPath"), Some(&json!("")));
        let edit = owner
            .settings
            .edit("defaultShellPath", json!("/bin/zsh"))
            .unwrap();
        owner.pending = Some(edit);
        owner.publish();
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/zsh"))
        );
        let reply = MachineSettingsFeed::Change {
            epoch: epoch.clone(),
            revision: 2,
            patch: [("defaultShellPath".into(), json!("/bin/zsh"))]
                .into_iter()
                .collect(),
        };
        owner.receive(Ok(reply), false);
        owner.publish();
        assert!(!owner.screen().saving);
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/zsh"))
        );
    }

    #[test]
    fn the_observation_lasts_while_any_viewer_is_open() {
        let mut owner = WorkspaceSettingsOwner::default();
        owner.act(
            None,
            WorkspaceSettingsIntent::Toggle(SettingsViewer::Browser),
        );
        owner.act(None, WorkspaceSettingsIntent::Toggle(SettingsViewer::Cli));
        assert!(owner.screen().viewing(SettingsViewer::Browser));
        owner.act(
            None,
            WorkspaceSettingsIntent::Toggle(SettingsViewer::Browser),
        );
        assert!(!owner.screen().viewing(SettingsViewer::Browser));
        assert!(owner.screen().viewing(SettingsViewer::Cli));
        assert!(owner.screen().open());
        owner.act(None, WorkspaceSettingsIntent::Toggle(SettingsViewer::Cli));
        assert!(!owner.screen().open());
    }

    #[test]
    fn a_reply_of_a_computer_no_longer_shown_is_not_shown() {
        let old = EpochId::new("old").unwrap();
        let current = EpochId::new("current").unwrap();
        let late = |revision| MachineSettingsFeed::Change {
            epoch: old.clone(),
            revision,
            patch: [("defaultShellPath".into(), json!("/bin/late"))]
                .into_iter()
                .collect(),
        };
        let mut owner = WorkspaceSettingsOwner::default();
        owner.receive(Ok(snapshot(&old, 1, "/bin/old")), true);
        owner.publish();
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/old"))
        );

        owner.reconcile(None);
        owner.receive(Ok(late(2)), true);
        owner.publish();
        assert_eq!(owner.screen().value("defaultShellPath"), None);

        owner.receive(Ok(snapshot(&current, 1, "/bin/current")), true);
        owner.receive(Ok(late(2)), true);
        owner.publish();
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/current"))
        );
        // The next request asks the shown computer for everything again.
        assert_eq!(owner.settings.cursor(), None);
    }
}
