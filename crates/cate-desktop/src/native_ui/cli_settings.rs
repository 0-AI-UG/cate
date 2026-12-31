//! Settings → Agents, the cate CLI rows: whether agents can control Cate, and the opt-ins a command
//! declares. They are the computer's settings.

use super::{
    WorkspacesView,
    computer_settings::ComputerIntent,
    design,
    worker::Request,
    workspace_settings::{WorkspaceSettingsIntent, WorkspaceSettingsScreen},
};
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

/// The page's switches under `policy`. `asked` are the opt-ins that commands
/// declare.
fn rows(policy: &CliPolicy, asked: &[ApiOptIn]) -> Vec<Row> {
    let mut rows = vec![Row {
        key: "cliEnabled",
        label: "Agents can control Cate",
        detail: "Agents know the `cate` command and can use it to open panels, type in terminals, drive browsers and start other agents.",
        checked: policy.enabled,
        disabled: false,
    }];
    if asked.contains(&ApiOptIn::BrowserPasswords) {
        rows.push(Row {
            key: "cliBrowserPasswordsEnabled",
            label: "Agents can use saved passwords",
            detail: "Agents can sign in and sign up on websites with the passwords saved in the browser. They never see a password.",
            checked: policy.passwords,
            disabled: !policy.enabled,
        });
    }
    if asked.contains(&ApiOptIn::Notify) {
        rows.push(Row {
            key: "cliNotifyEnabled",
            label: "Agents can send notifications",
            detail: "Agents can send you a message with `cate notify`. It shows like Cate's other notifications.",
            checked: policy.notify,
            disabled: !policy.enabled,
        });
    }
    rows
}

pub(super) fn render(screen: &WorkspaceSettingsScreen, cx: &Context<WorkspacesView>) -> AnyElement {
    let Some(values) = screen.values() else {
        return div()
            .text_sm()
            .child(screen.error().unwrap_or("Loading…"))
            .into_any_element();
    };
    let asked: Vec<_> = COMMANDS
        .iter()
        .filter_map(|command| command.opt_in)
        .collect();
    div()
        .flex()
        .flex_col()
        .children(
            rows(&CliPolicy::from_settings(values), &asked)
                .into_iter()
                .map(|row| {
                    let entity = cx.entity().downgrade();
                    let switch = Switch::new(row.key)
                        .checked(row.checked)
                        .disabled(row.disabled || screen.saving())
                        .accessibility_label(row.label)
                        .on_click(move |checked, _, cx| {
                            let request = Request::Computer(ComputerIntent::Settings(
                                WorkspaceSettingsIntent::Set {
                                    key: row.key,
                                    value: json!(checked),
                                },
                            ));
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
    fn each_opt_in_needs_the_switch_above_it() {
        let state = |policy: &CliPolicy| -> Vec<_> {
            rows(policy, &[ApiOptIn::BrowserPasswords, ApiOptIn::Notify])
                .into_iter()
                .map(|row| (row.label, row.checked, row.disabled))
                .collect()
        };
        let mut policy = CliPolicy::from_settings(&SettingsTable::machine().defaults());
        assert_eq!(
            state(&policy),
            [
                ("Agents can control Cate", true, false),
                ("Agents can use saved passwords", false, false),
                ("Agents can send notifications", false, false),
            ]
        );
        policy.enabled = false;
        assert!(state(&policy)[1].2);
        assert_eq!(rows(&policy, &[]).len(), 1, "no command uses an opt-in");
        for row in rows(&policy, &[ApiOptIn::BrowserPasswords, ApiOptIn::Notify]) {
            assert!(SettingsTable::machine().has(row.key), "{}", row.key);
        }
    }
}
