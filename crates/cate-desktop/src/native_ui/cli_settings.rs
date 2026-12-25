//! Settings → CLI: the `cate` command's master switch, its control switch,
//! the opt-ins a command declares and whether agents are told of it. They are
//! workspace settings and apply for everyone in the workspace.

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
    let mut rows = vec![
        Row {
            key: "cliEnabled",
            label: "Command-line control (cate CLI)",
            detail: "Lets agents and tools running in this workspace's terminals drive Cate through the `cate` command.",
            checked: policy.enabled,
            disabled: false,
        },
        Row {
            key: "cliControlEnabled",
            label: "Allow control",
            detail: "Lets the CLI act, not only read: create and close panels, type into terminals, open files, drive browsers and start and prompt agents.",
            checked: policy.control,
            disabled: !policy.enabled,
        },
    ];
    if passwords {
        rows.push(Row {
            key: "cliBrowserPasswordsEnabled",
            label: "Browser passwords",
            detail: "Lets agents sign in with and save this device's browser passwords. They never see a password.",
            checked: policy.passwords,
            disabled: !policy.enabled || !policy.control,
        });
    }
    rows.push(Row {
        key: "cliSkillEnabled",
        label: "Tell agents about the cate CLI",
        detail: "Every agent in this workspace gets the cate-cli skill with its first prompt, so it knows the `cate` command.",
        checked: policy.cli_skill(),
        disabled: !policy.enabled,
    });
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
    fn control_and_passwords_need_the_switches_above_them() {
        let state = |policy: &CliPolicy| -> Vec<_> {
            rows(policy, true)
                .into_iter()
                .map(|row| (row.key, row.checked, row.disabled))
                .collect()
        };
        let mut policy = CliPolicy::from_settings(&SettingsTable::workspace().defaults());
        assert_eq!(
            state(&policy),
            [
                ("cliEnabled", true, false),
                ("cliControlEnabled", true, false),
                ("cliBrowserPasswordsEnabled", false, false),
                ("cliSkillEnabled", true, false),
            ]
        );
        policy.control = false;
        assert!(state(&policy)[2].2);
        policy.enabled = false;
        policy.control = true;
        assert!(state(&policy)[1].2 && state(&policy)[2].2 && state(&policy)[3].2);
        assert!(!state(&policy)[3].1, "nobody is told of a CLI that is off");
        assert!(
            rows(&policy, false)
                .iter()
                .all(|row| row.key != "cliBrowserPasswordsEnabled"),
            "no command uses the opt-in"
        );
        for row in rows(&policy, true) {
            assert!(SettingsTable::workspace().has(row.key), "{}", row.key);
        }
    }
}
