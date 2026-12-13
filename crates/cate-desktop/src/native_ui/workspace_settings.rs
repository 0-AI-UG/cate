//! The shown workspace's shared settings from the runtime's generic workspace
//! settings service. Settings → Browser shows the browser keys under the
//! device rows, Settings → Worktrees whether discarding a worktree closes its
//! panels, Settings → Terminal the default shell and scrollback, Settings →
//! Canvas whether panels connect, which the canvas follows too. The service is
//! observed for as long as the workspace is shown. Edits show at once through the
//! optimistic client owner and roll back when the runtime refuses them.

use super::{
    WorkspacesView, bind_button_action,
    cli_settings::{SkillReinstall, SkillReinstallScreen},
    design,
    worker::Request,
};
use crate::native_ui::design::ui_px;
use cate_client::{
    ReconnectState, WorkspaceSettingEdit, WorkspaceSettings, WorkspaceSettingsUpdate,
};
use cate_desktop::{DesktopWorkspace, LocalReconnectSession};
use cate_model::settings::SettingsTable;
use cate_protocol::{
    RpcErrorCode,
    runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsFeed},
};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, Window,
    base::{Disableable, StyledExt},
    component::{
        Sizable,
        button::Button,
        input::{Input, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        switch::Switch,
    },
    div,
    prelude::*,
};
use serde_json::{Map, Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Notify, time::Instant};

const RELATIONS: &str = "panelRelationsEnabled";
const RETRY_DELAY: Duration = Duration::from_secs(1);

const READ_ERROR: &str = "Could not read workspace settings. Retrying…";
const CHANGED: &str = "Workspace settings changed outside Cate. Review them and try again.";
const SAVE_ERROR: &str = "The runtime did not confirm the workspace setting.";
const CLOSED: &str = "The connection closed before confirming the workspace setting.";

/// A view that shows workspace settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SettingsViewer {
    Browser,
    Canvas,
    Cli,
    Worktrees,
    Terminal,
}

#[derive(Clone)]
pub(super) enum WorkspaceSettingsIntent {
    Toggle(SettingsViewer),
    Set { key: &'static str, value: Value },
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct WorkspaceSettingsScreen {
    viewers: std::collections::BTreeSet<SettingsViewer>,
    /// Runtime values with a pending edit on top; `None` before the first
    /// snapshot.
    values: Option<Map<String, Value>>,
    saving: bool,
    error: Option<&'static str>,
    pub(super) reinstall: SkillReinstallScreen,
}

impl WorkspaceSettingsScreen {
    pub(super) fn viewing(&self, viewer: SettingsViewer) -> bool {
        self.viewers.contains(&viewer)
    }

    pub(super) fn values(&self) -> Option<&Map<String, Value>> {
        self.values.as_ref()
    }

    pub(super) fn value(&self, key: &str) -> Option<&Value> {
        self.values.as_ref()?.get(key)
    }

    /// Whether panels connect and give agents context; on until the runtime
    /// says otherwise.
    pub(super) fn relations_enabled(&self) -> bool {
        self.value(RELATIONS).and_then(Value::as_bool).unwrap_or(true)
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
    settings: WorkspaceSettings,
    pending: Option<WorkspaceSettingEdit>,
    retry: Option<Instant>,
    reinstall: SkillReinstall,
}

impl Default for WorkspaceSettingsOwner {
    fn default() -> Self {
        Self {
            screen: WorkspaceSettingsScreen::default(),
            settings: WorkspaceSettings::new(SettingsTable::workspace_service()),
            pending: None,
            retry: None,
            reinstall: SkillReinstall::default(),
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

    /// Reinstall skill on Settings → CLI.
    pub(super) fn reinstall_skill(
        &mut self,
        client: Option<&LocalReconnectSession>,
        ended: &Arc<Notify>,
    ) {
        if let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        {
            self.reinstall.start(client, ended);
            self.publish();
        }
    }

    pub(super) fn act(
        &mut self,
        client: Option<&mut LocalReconnectSession>,
        intent: WorkspaceSettingsIntent,
    ) {
        match intent {
            WorkspaceSettingsIntent::Toggle(viewer) => {
                if !self.screen.viewers.remove(&viewer) {
                    self.screen.viewers.insert(viewer);
                }
                if viewer == SettingsViewer::Cli {
                    self.reinstall.clear_outcome();
                }
                self.screen.error = None;
                self.retry = None;
            }
            WorkspaceSettingsIntent::Set { key, value } => {
                let Some(client) =
                    client.filter(|_| self.pending.is_none() && self.settings.is_ready())
                else {
                    return;
                };
                if self.settings.get(key).as_ref() == Some(&value) {
                    return;
                }
                let Ok(edit) = self.settings.edit(key, value) else {
                    return;
                };
                let change = WorkspaceSettingChange {
                    key: edit.key.clone(),
                    value: edit.value.clone(),
                };
                if client.set_workspace_setting(&change) {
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
        self.reinstall.update();
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            if self.pending.is_some() {
                self.screen.error = Some(CLOSED);
            }
            self.reset();
            return;
        };
        if let Some((reply, observed)) = client.take_workspace_settings_reply() {
            self.receive(reply, observed, admitted_epoch(client));
        }
        if self.pending.is_none()
            && self.retry.is_none_or(|retry| retry <= Instant::now())
        {
            self.retry = None;
            client.observe_workspace_settings(self.settings.cursor());
        }
        self.publish();
    }

    fn receive(
        &mut self,
        reply: Result<WorkspaceSettingsFeed, cate_protocol::RpcError>,
        observed: bool,
        epoch: Option<&cate_model::EpochId>,
    ) {
        let edit = if observed { None } else { self.pending.take() };
        match reply {
            Ok(feed) if epoch == Some(&feed.cursor().epoch) => {
                if self.settings.apply(feed) == WorkspaceSettingsUpdate::Resubscribe {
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
            _ if edit.is_some() => self.screen.error = Some(SAVE_ERROR),
            _ => {
                self.screen.error = Some(READ_ERROR);
                self.retry = Some(Instant::now() + RETRY_DELAY);
            }
        }
        if let Some(edit) = edit {
            self.settings.settle(&edit);
        }
    }

    fn reset(&mut self) {
        self.settings = WorkspaceSettings::new(SettingsTable::workspace_service());
        self.pending = None;
        self.retry = None;
        self.publish();
    }

    fn publish(&mut self) {
        self.screen.values = self.settings.is_ready().then(|| self.settings.values());
        self.screen.saving = self.pending.is_some();
        self.screen.reinstall = self.reinstall.screen();
    }
}

fn admitted_epoch(client: &LocalReconnectSession) -> Option<&cate_model::EpochId> {
    client
        .session()
        .core()
        .projection()
        .map(|projection| &projection.confirmed().epoch)
}

/// Text inputs survive renders until the runtime value they edit changes.
#[derive(Default)]
pub(super) struct WorkspaceSettingsInputs {
    scrollback: Option<(Entity<InputState>, String)>,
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
        let state = cx.new(|cx| InputState::new(window, cx).default_value(shown.to_owned()));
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
        Request::WorkspaceSettings {
            folder: folder.clone(),
            intent,
        },
        cx,
    );
}

/// Settings → Worktrees.
pub(super) fn worktrees(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    switch_row(
        screen,
        folder,
        "closeWorktreePanelsOnDelete",
        "Close panels when discarding a worktree",
        "Discarding a worktree also closes its terminals, agents, files, documents, and reviews.",
        cx,
    )
}

/// The workspace rows of Settings → Canvas.
pub(super) fn render_canvas(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .child(div().pt_4().font_semibold().child("This workspace"))
        .child(switch_row(
            screen,
            folder,
            "panelRelationsEnabled",
            "Panel relations",
            "Connect panels and include their context in agent prompts. Existing relations are kept while off.",
            cx,
        ))
        .into_any_element()
}

/// A switch for the workspace setting `key`, with the last error below it.
fn switch_row(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    key: &'static str,
    label: &'static str,
    detail: &'static str,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let Some(on) = screen.value(key).and_then(Value::as_bool) else {
        return div()
            .text_sm()
            .child(screen.error.unwrap_or("Waiting for workspace settings…"))
            .into_any_element();
    };
    let entity = cx.entity().downgrade();
    let folder = folder.clone();
    let switch = Switch::new(key)
        .checked(on)
        .disabled(screen.saving)
        .accessibility_label(label)
        .on_click(move |checked, _, cx| {
            let intent = WorkspaceSettingsIntent::Set {
                key,
                value: json!(checked),
            };
            let _ = entity.update(cx, |view, cx| send(view, &folder, intent, cx));
        });
    div()
        .flex()
        .flex_col()
        .child(design::setting_row(label, Some(detail.into()), switch, cx))
        .when_some(screen.error, |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
}

/// The workspace rows of Settings → Browser.
pub(super) fn render_browser(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    _inputs: &mut WorkspaceSettingsInputs,
    _window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let Some(values) = screen.values.as_ref() else {
        return div()
            .text_sm()
            .child(screen.error.unwrap_or("Waiting for workspace settings…"))
            .into_any_element();
    };
    let text = |key: &str| values.get(key).and_then(Value::as_str).unwrap_or_default();
    let search = choice(
        screen,
        folder,
        "workspace-browser-search-engine",
        "Search engine",
        "browserSearchEngine",
        text("browserSearchEngine"),
        &[
            ("google", "Google"),
            ("duckDuckGo", "DuckDuckGo"),
            ("bing", "Bing"),
            ("brave", "Brave"),
        ],
        cx,
    );
    div()
        .flex()
        .flex_col()
        .child(div().pt_4().font_semibold().child("This workspace"))
        .child(design::setting_row("Search engine", None, search, cx))
        .child(design::setting_row(
            "Clear browsing history",
            Some("The history the browser panels share.".into()),
            bind_button_action(
                design::button("workspace-clear-history", "Clear…")
                    .accessibility_label("Clear browsing history"),
                cx,
                |view, window, cx| {
                    if let Some((_, canvas)) = &view.canvas {
                        canvas.update(cx, |canvas, cx| canvas.clear_history(window, cx));
                    }
                },
            ),
            cx,
        ))
        .when_some(screen.error, |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
}

/// The workspace rows of Settings → Terminal.
pub(super) fn render_terminal(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    inputs: &mut WorkspaceSettingsInputs,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let (Some(lines), Some(shell)) = (
        screen.value("terminalScrollback").and_then(Value::as_u64),
        screen.value("defaultShellPath").and_then(Value::as_str),
    ) else {
        inputs.scrollback = None;
        inputs.shell = None;
        return div()
            .text_sm()
            .child(screen.error.unwrap_or("Waiting for workspace settings…"))
            .into_any_element();
    };
    let state = text_input(&mut inputs.scrollback, &lines.to_string(), window, cx);
    let entered = entered_scrollback(&state.read(cx).value());
    let apply = {
        let folder = folder.clone();
        let state = state.clone();
        bind_button_action(
            Button::new("workspace-scrollback-apply")
                .small()
                .label("Apply")
                .disabled(screen.saving || entered.is_none_or(|entered| entered == lines)),
            cx,
            move |view, _, cx| {
                if let Some(lines) = entered_scrollback(&state.read(cx).value()) {
                    send(
                        view,
                        &folder,
                        WorkspaceSettingsIntent::Set {
                            key: "terminalScrollback",
                            value: json!(lines),
                        },
                        cx,
                    );
                }
            },
        )
    };
    let invalid = entered.is_none() && !state.read(cx).value().trim().is_empty();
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
        .child(div().pt_4().font_semibold().child("This workspace"))
        .child(design::setting_row(
            "Default shell path",
            Some(
                "Shared by everyone in this workspace. Leave blank to auto-detect ($SHELL, then a platform default)."
                    .into(),
            ),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div().w(ui_px(220.)).child(
                        Input::new(&shell_state)
                            .id("workspace-default-shell")
                            .aria_label("Default shell path"),
                    ),
                )
                .child(apply_shell),
            cx,
        ))
        .child(design::setting_row(
            "Scrollback lines",
            Some("History every terminal in this workspace keeps, 100 to 10,000 lines.".into()),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div().w(ui_px(120.)).child(
                        Input::new(&state)
                            .id("workspace-scrollback-lines")
                            .aria_label("Scrollback lines"),
                    ),
                )
                .child(apply),
            cx,
        ))
        .when(invalid, |page| {
            page.child(div().text_sm().child("Enter 100 to 10,000 lines."))
        })
        .when_some(screen.error, |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
}

/// Whole lines the catalog accepts for `terminalScrollback`.
fn entered_scrollback(value: &str) -> Option<u64> {
    let value = value.trim();
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let lines = value.parse::<u64>().ok()?;
    SettingsTable::workspace_service()
        .validate("terminalScrollback", &json!(lines))
        .then_some(lines)
}

/// The trimmed shell path the catalog accepts for `defaultShellPath`;
/// empty auto-detects.
fn entered_shell(value: &str) -> Option<String> {
    let value = value.trim();
    SettingsTable::workspace_service()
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
    let current = current.to_owned();
    Button::new(id)
        .outline()
        .small()
        .label(shown)
        .accessibility_label(label)
        .disabled(screen.saving)
        .icon(design::icon(design::Glyph::ChevronDown))
        .dropdown_menu(move |mut menu, _, _| {
            for (value, label) in choices {
                let entity = entity.clone();
                let folder = folder.clone();
                menu = menu.item(
                    PopupMenuItem::new(*label)
                        .checked(*value == current)
                        .on_click(move |_, _, cx| {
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
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_model::EpochId;

    fn snapshot(epoch: &EpochId, revision: u64, shell: &str) -> WorkspaceSettingsFeed {
        let mut values = SettingsTable::workspace_service().defaults();
        values.insert("defaultShellPath".into(), json!(shell));
        WorkspaceSettingsFeed::Snapshot {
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
        owner.receive(Ok(snapshot(&epoch, 2, "")), true, Some(&epoch));
        owner.publish();
        assert_eq!(owner.screen().value("defaultShellPath"), Some(&json!("")));

        edit(&mut owner, "/bin/home");
        assert!(owner.screen().saving);
        assert_eq!(
            owner.screen().value("defaultShellPath"),
            Some(&json!("/bin/home"))
        );
        let reply = WorkspaceSettingsFeed::Change {
            epoch: epoch.clone(),
            revision: 3,
            patch: [("defaultShellPath".into(), json!("/bin/home"))]
                .into_iter()
                .collect(),
        };
        owner.receive(Ok(reply), false, Some(&epoch));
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
            Some(&epoch),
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

        let mut values = SettingsTable::workspace_service().defaults();
        values.insert("cliEnabled".into(), json!(false));
        owner.receive(
            Ok(WorkspaceSettingsFeed::Snapshot {
                epoch: epoch.clone(),
                revision: 1,
                values,
            }),
            true,
            Some(&epoch),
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
            Ok(WorkspaceSettingsFeed::Change {
                epoch: epoch.clone(),
                revision: 2,
                patch: [("cliEnabled".into(), json!(true))].into_iter().collect(),
            }),
            true,
            Some(&epoch),
        );
        owner.publish();
        assert_eq!(owner.screen().value("cliEnabled"), Some(&json!(true)));

        owner.reconcile(None);
        assert_eq!(owner.screen().value("cliEnabled"), None);
        assert_eq!(owner.settings.get("cliEnabled"), Some(json!(true)));
    }

    #[test]
    fn scrollback_input_accepts_only_whole_lines_in_the_catalog_bounds() {
        assert_eq!(entered_scrollback(" 100 "), Some(100));
        assert_eq!(entered_scrollback("10000"), Some(10_000));
        for invalid in ["", "0", "99", "10001", "100.5", "-100", "+100", "65536"] {
            assert_eq!(entered_scrollback(invalid), None, "accepted {invalid}");
        }
    }

    #[test]
    fn the_default_shell_edit_targets_the_workspace_setting() {
        assert_eq!(entered_shell("  /bin/zsh "), Some("/bin/zsh".into()));
        assert_eq!(entered_shell("   "), Some(String::new()));
        let epoch = EpochId::new("workspace-shell").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.screen.viewers.insert(SettingsViewer::Terminal);
        owner.receive(Ok(snapshot(&epoch, 1, "")), true, Some(&epoch));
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
        let reply = WorkspaceSettingsFeed::Change {
            epoch: epoch.clone(),
            revision: 2,
            patch: [("defaultShellPath".into(), json!("/bin/zsh"))]
                .into_iter()
                .collect(),
        };
        owner.receive(Ok(reply), false, Some(&epoch));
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
    fn a_reply_from_another_runtime_epoch_is_not_shown() {
        let epoch = EpochId::new("current").unwrap();
        let old = EpochId::new("old").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.receive(Ok(snapshot(&old, 1, "/bin/old")), true, Some(&epoch));
        owner.publish();
        assert_eq!(owner.screen().value("defaultShellPath"), None);
        assert_eq!(owner.screen().error, Some(READ_ERROR));
        assert!(owner.retry_deadline().is_some());
    }
}
