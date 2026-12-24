//! Settings → CLI: the `cate` command's master switch, its control switch,
//! the opt-ins a command declares and the bundled cate-cli skill. They are
//! workspace settings and apply for everyone in the workspace.

use super::{
    WorkspacesView,
    background::Background,
    bind_button_action,
    design::{self, Tipped},
    worker::Request,
    workspace_settings::{WorkspaceSettingsIntent, WorkspaceSettingsScreen},
};
use cate_client::DocumentConnectionIssue;
use cate_desktop::{DesktopWorkspace, DocumentTransportError, LocalReconnectSession};
use cate_protocol::{
    cli_rpc::{ApiOptIn, CliPolicy},
    external_api::COMMANDS,
    skill_rpc::{
        BUNDLED_SKILL_ID_PREFIX, ReinstallBundled, ReinstallBundledSkill, ReinstalledBundledSkill,
    },
};
use gpui_kit::{
    AnyElement, Context, IntoElement, Role,
    component::{ActiveTheme, Disableable, Sizable, button::Button, switch::Switch},
    div,
    prelude::*,
};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Notify;

const SKILL_ROW: &str = "cliSkillInstallEnabled";

/// What the Reinstall skill button shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SkillReinstallScreen {
    pub running: bool,
    /// How the last reinstall ended, until the page closes.
    pub outcome: Option<Result<String, String>>,
}

/// Reinstall skill: replaces the workspace's installed copies of the cate-cli
/// skill, edited ones too, while the page goes on.
#[derive(Default)]
pub(super) struct SkillReinstall {
    asking: Background<Result<ReinstalledBundledSkill, DocumentTransportError>>,
    outcome: Option<Result<String, String>>,
}

impl SkillReinstall {
    pub(super) fn start(&mut self, client: &LocalReconnectSession, ended: &Arc<Notify>) {
        if self.asking.running() {
            return;
        }
        self.outcome = None;
        let requests = client.repository_requests();
        self.asking.start(ended, async move {
            let skill = ReinstallBundledSkill {
                id: format!("{BUNDLED_SKILL_ID_PREFIX}cate-cli"),
            };
            requests.call::<ReinstallBundled>(&skill).await
        });
    }

    pub(super) fn update(&mut self) {
        if let Some(result) = self.asking.take() {
            self.outcome = Some(reinstall_outcome(result));
        }
    }

    pub(super) fn clear_outcome(&mut self) {
        self.outcome = None;
    }

    pub(super) fn screen(&self) -> SkillReinstallScreen {
        SkillReinstallScreen {
            running: self.asking.running(),
            outcome: self.outcome.clone(),
        }
    }
}

fn reinstall_outcome(
    result: Result<ReinstalledBundledSkill, DocumentTransportError>,
) -> Result<String, String> {
    match result {
        Ok(ReinstalledBundledSkill {
            installed_targets: 1,
        }) => Ok("Reinstalled for 1 agent target.".into()),
        Ok(ReinstalledBundledSkill { installed_targets }) => Ok(format!(
            "Reinstalled for {installed_targets} agent targets."
        )),
        Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error))) => {
            Err(format!("Could not reinstall the skill: {}.", error.message))
        }
        Err(_) => Err("Could not reinstall the skill.".into()),
    }
}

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
        key: SKILL_ROW,
        label: "Install cate CLI skill",
        detail: "Install the cate-cli skill into this workspace so agents learn the `cate` command. Installs once, never overwrites edits; uninstalls stick.",
        checked: policy.skills,
        disabled: false,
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
                    let reinstall = (row.key == SKILL_ROW)
                        .then(|| reinstall_button(&screen.reinstall, folder, cx));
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
                    let controls = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(reinstall)
                        .child(switch);
                    design::setting_row(row.label, Some(row.detail.into()), controls, cx)
                }),
        )
        .when_some(screen.reinstall.outcome.clone(), |page, outcome| {
            let theme = cx.theme();
            let (text, color) = match outcome {
                Ok(text) => (text, theme.success),
                Err(text) => (text, theme.danger),
            };
            page.child(
                div()
                    .id("cli-skill-reinstall-outcome")
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .py_2()
                    .text_size(design::ui_px(design::metrics::TEXT_XS))
                    .text_color(color)
                    .child(text),
            )
        })
        .when_some(screen.error(), |page, error| {
            page.child(div().text_sm().child(error))
        })
        .into_any_element()
}

fn reinstall_button(
    reinstall: &SkillReinstallScreen,
    folder: &DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> Button {
    let folder = folder.clone();
    let button = Button::new("cli-skill-reinstall")
        .outline()
        .small()
        .label(if reinstall.running {
            "Reinstalling"
        } else {
            "Reinstall skill"
        })
        .tip("Replace installed copies with the bundled skill")
        .loading(reinstall.running)
        .disabled(reinstall.running);
    bind_button_action(button, cx, move |view, _, cx| {
        view.request(Request::ReinstallSkill(folder.clone()), cx);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::{RpcError, RpcErrorCode};

    #[test]
    fn a_reinstall_says_how_many_agents_have_the_skill_or_why_not() {
        let done = |installed_targets| Ok(ReinstalledBundledSkill { installed_targets });
        let text = |text: &str| text.to_owned();
        assert_eq!(
            reinstall_outcome(done(1)),
            Ok(text("Reinstalled for 1 agent target."))
        );
        assert_eq!(
            reinstall_outcome(done(0)),
            Ok(text("Reinstalled for 0 agent targets."))
        );
        let refused = RpcError {
            code: RpcErrorCode::Conflict,
            message: "aliased skill destination".into(),
        };
        assert_eq!(
            reinstall_outcome(Err(DocumentConnectionIssue::Remote(refused).into())),
            Err(text(
                "Could not reinstall the skill: aliased skill destination."
            ))
        );
        // A lost connection says nothing about Git here.
        let lost = std::io::Error::from(std::io::ErrorKind::NotConnected);
        assert_eq!(
            reinstall_outcome(Err(lost.into())),
            Err(text("Could not reinstall the skill."))
        );
    }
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
                ("cliSkillInstallEnabled", true, false),
            ]
        );
        policy.control = false;
        assert!(state(&policy)[2].2);
        policy.enabled = false;
        policy.control = true;
        assert!(state(&policy)[1].2 && state(&policy)[2].2 && !state(&policy)[3].2);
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
