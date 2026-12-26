//! Settings → Agents, the cate CLI rows: whether agents can control Cate, and the opt-ins a command
//! declares. They are workspace settings and apply for everyone in the
//! workspace.

use super::{
    WorkspacesView, design,
    worker::Request,
    workspace_settings::{WorkspaceSettingsIntent, WorkspaceSettingsScreen},
};
use cate_desktop::DesktopWorkspace;
use cate_protocol::{
    cli_rpc::{ApiOptIn, CliPolicy},
    external_api::COMMANDS,
};
use gpui_kit::{
    AnyElement, Context, IntoElement,
    component::{Disableable, switch::Switch},
    div,
    prelude::*,
};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Row {
    key: &'static str,
    label: &'static str,
    detail: &'static str,
    checked: bool,
    disabled: bool,
}

/// The page's switches under `policy`. `passwords` says whether a command
/// asks for the browser password opt-in.
fn rows(policy: &CliPolicy, passwords: bool) -> Vec<Row> {
    let mut rows = vec![Row {
        key: "cliEnabled",
        label: "Agents can control Cate",
        detail: "Agents know the `cate` command and can use it to open panels, type in terminals, drive browsers and start other agents.",
        checked: policy.enabled,
        disabled: false,
    }];
    if passwords {
        rows.push(Row {
            key: "cliBrowserPasswordsEnabled",
            label: "Agents can use saved passwords",
            detail: "Agents can sign in and sign up on websites with the passwords saved in the browser. They never see a password.",
            checked: policy.passwords,
            disabled: !policy.enabled,
        });
    }
    rows
}

pub(super) fn render(
    screen: &WorkspaceSettingsScreen,
    folder: &DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let Some(values) = screen.values() else {
        return div()
            .text_sm()
            .child(screen.error().unwrap_or("Waiting for workspace settings…"))
            .into_any_element();
    };
    let passwords = COMMANDS
        .iter()
        .any(|command| command.opt_in == Some(ApiOptIn::BrowserPasswords));
    div()
        .flex()
        .flex_col()
        .children(
            rows(&CliPolicy::from_settings(values), passwords)
                .into_iter()
                .map(|row| {
                    let entity = cx.entity().downgrade();
                    let folder = folder.clone();
                    let switch = Switch::new(row.key)
                        .checked(row.checked)
                        .disabled(row.disabled || screen.saving())
                        .accessibility_label(row.label)
                        .on_click(move |checked, _, cx| {
                            let request = Request::WorkspaceSettings {
                                folder: folder.clone(),
                                intent: WorkspaceSettingsIntent::Set {
                                    key: row.key,
                                    value: json!(checked),
                                },
                            };
                            let _ = entity.update(cx, |view, cx| view.request(request, cx));
                        });
                    design::setting_row(row.label, Some(row.detail.into()), switch, cx)
                }),
        )
        .when_some(screen.error(), |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    use cate_model::settings::SettingsTable;

    #[test]
    fn saved_passwords_need_the_switch_above_them() {
        let state = |policy: &CliPolicy| -> Vec<_> {
            rows(policy, true)
                .into_iter()
                .map(|row| (row.label, row.checked, row.disabled))
                .collect()
        };
        let mut policy = CliPolicy::from_settings(&SettingsTable::workspace().defaults());
        assert_eq!(
            state(&policy),
            [
                ("Agents can control Cate", true, false),
                ("Agents can use saved passwords", false, false),
            ]
        );
        policy.enabled = false;
        assert!(state(&policy)[1].2);
        assert_eq!(rows(&policy, false).len(), 1, "no command uses the opt-in");
        for row in rows(&policy, true) {
            assert!(SettingsTable::workspace().has(row.key), "{}", row.key);
        }
    }
}
