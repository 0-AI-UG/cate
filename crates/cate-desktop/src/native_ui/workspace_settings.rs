//! The shown workspace's shared settings from the runtime's generic workspace
//! settings service. Settings → Browser shows the browser keys under the
//! device rows. Edits show at once through the optimistic client owner and
//! roll back when the runtime refuses them.

use super::{WorkspacesView, bind_button_action, design, worker::Request};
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
const SAVE_ERROR: &str = "The runtime did not confirm the workspace setting.";
const CLOSED: &str = "The connection closed before confirming the workspace setting.";

#[derive(Clone)]
pub(super) enum WorkspaceSettingsIntent {
    Toggle,
    Set { key: &'static str, value: Value },
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct WorkspaceSettingsScreen {
    pub(super) open: bool,
    /// Runtime values with a pending edit on top; `None` before the first
    /// snapshot.
    values: Option<Map<String, Value>>,
    saving: bool,
    error: Option<&'static str>,
}

impl WorkspaceSettingsScreen {
    #[cfg(test)]
    pub(super) fn value(&self, key: &str) -> Option<&Value> {
        self.values.as_ref()?.get(key)
    }
}

pub(super) struct WorkspaceSettingsOwner {
    screen: WorkspaceSettingsScreen,
    settings: WorkspaceSettings,
    pending: Option<WorkspaceSettingEdit>,
    retry: Option<Instant>,
}

impl Default for WorkspaceSettingsOwner {
    fn default() -> Self {
        Self {
            screen: WorkspaceSettingsScreen::default(),
            settings: WorkspaceSettings::new(SettingsTable::workspace_service()),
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
            WorkspaceSettingsIntent::Toggle => {
                self.screen.open = !self.screen.open;
                self.screen.error = None;
                self.retry = None;
                if !self.screen.open
                    && let Some(client) = client
                {
                    client.cancel_workspace_settings_observation();
                }
            }
            WorkspaceSettingsIntent::Set { key, value } => {
                let Some(client) = client.filter(|_| {
                    self.screen.open && self.pending.is_none() && self.settings.is_ready()
                }) else {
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
        let Some(client) =
            client.filter(|client| matches!(client.state(), ReconnectState::Live { .. }))
        else {
            if self.pending.is_some() && self.screen.open {
                self.screen.error = Some(CLOSED);
            }
            self.reset();
            return;
        };
        if let Some((reply, observed)) = client.take_workspace_settings_reply() {
            self.receive(reply, observed, admitted_epoch(client));
        }
        if self.screen.open
            && self.pending.is_none()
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
    homepage: Option<(Entity<InputState>, String)>,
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

/// The workspace rows of Settings → Browser.
pub(super) fn render_browser(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    inputs: &mut WorkspaceSettingsInputs,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let Some(values) = screen.values.as_ref() else {
        inputs.homepage = None;
        return div()
            .text_sm()
            .child(screen.error.unwrap_or("Waiting for workspace settings…"))
            .into_any_element();
    };
    let text = |key: &str| values.get(key).and_then(Value::as_str).unwrap_or_default();
    let homepage = text("browserHomepage").to_owned();
    if inputs
        .homepage
        .as_ref()
        .is_none_or(|(_, shown)| *shown != homepage)
    {
        let state = cx.new(|cx| InputState::new(window, cx).default_value(homepage.clone()));
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        inputs.homepage = Some((state, homepage.clone()));
    }
    let (state, _) = inputs.homepage.clone().expect("homepage input");
    let entered = state.read(cx).value().trim().to_owned();
    let apply = {
        let folder = folder.clone();
        let state = state.clone();
        bind_button_action(
            Button::new("workspace-browser-homepage-apply")
                .small()
                .label("Apply")
                .disabled(screen.saving || entered == homepage),
            cx,
            move |view, _, cx| {
                let value = state.read(cx).value().trim().to_owned();
                send(
                    view,
                    &folder,
                    WorkspaceSettingsIntent::Set {
                        key: "browserHomepage",
                        value: json!(value),
                    },
                    cx,
                );
            },
        )
    };
    let homepage_row = design::setting_row(
        "Homepage",
        Some("Shared by everyone in this workspace. Leave empty for the start page.".into()),
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div().w(ui_px(240.)).child(
                    Input::new(&state)
                        .id("workspace-browser-homepage")
                        .aria_label("Homepage"),
                ),
            )
            .child(apply),
        cx,
    );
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
    let new_tab = choice(
        screen,
        folder,
        "workspace-browser-new-tab",
        "New tabs open",
        "browserNewTabBehavior",
        text("browserNewTabBehavior"),
        &[("startPage", "Start page"), ("homepage", "Homepage")],
        cx,
    );
    div()
        .flex()
        .flex_col()
        .child(div().pt_4().font_semibold().child("This workspace"))
        .child(homepage_row)
        .child(design::setting_row("Search engine", None, search, cx))
        .child(design::setting_row("New tabs open", None, new_tab, cx))
        .when_some(screen.error, |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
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

    fn snapshot(epoch: &EpochId, revision: u64, homepage: &str) -> WorkspaceSettingsFeed {
        let mut values = SettingsTable::workspace_service().defaults();
        values.insert("browserHomepage".into(), json!(homepage));
        WorkspaceSettingsFeed::Snapshot {
            epoch: epoch.clone(),
            revision,
            values,
        }
    }

    fn edit(owner: &mut WorkspaceSettingsOwner, value: &str) {
        let edit = owner
            .settings
            .edit("browserHomepage", json!(value))
            .unwrap();
        owner.pending = Some(edit);
        owner.publish();
    }

    #[test]
    fn a_confirmed_homepage_edit_stays_and_a_refused_one_rolls_back() {
        let epoch = EpochId::new("workspace-settings").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.screen.open = true;
        owner.receive(Ok(snapshot(&epoch, 2, "")), true, Some(&epoch));
        owner.publish();
        assert_eq!(owner.screen().value("browserHomepage"), Some(&json!("")));

        edit(&mut owner, "https://home.test/");
        assert!(owner.screen().saving);
        assert_eq!(
            owner.screen().value("browserHomepage"),
            Some(&json!("https://home.test/"))
        );
        let reply = WorkspaceSettingsFeed::Change {
            epoch: epoch.clone(),
            revision: 3,
            patch: [("browserHomepage".into(), json!("https://home.test/"))]
                .into_iter()
                .collect(),
        };
        owner.receive(Ok(reply), false, Some(&epoch));
        owner.publish();
        assert!(!owner.screen().saving);
        assert_eq!(
            owner.screen().value("browserHomepage"),
            Some(&json!("https://home.test/"))
        );

        edit(&mut owner, "https://refused.test/");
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
            owner.screen().value("browserHomepage"),
            Some(&json!("https://home.test/"))
        );
    }

    #[test]
    fn a_reply_from_another_runtime_epoch_is_not_shown() {
        let epoch = EpochId::new("current").unwrap();
        let old = EpochId::new("old").unwrap();
        let mut owner = WorkspaceSettingsOwner::default();
        owner.receive(
            Ok(snapshot(&old, 1, "https://old.test/")),
            true,
            Some(&epoch),
        );
        owner.publish();
        assert_eq!(owner.screen().value("browserHomepage"), None);
        assert_eq!(owner.screen().error, Some(READ_ERROR));
        assert!(owner.retry_deadline().is_some());
    }
}
