//! The agent content of Settings › Providers: which agent CLIs this
//! workspace's runtime can start, whether Cate installs its hooks for each,
//! and their install and sign-in terminals. The App Shell owns the page;
//! this module renders its body.

use super::{
    WorkspacesView,
    agent_spawn::{AgentSpawnScreen, SetupRun, agent_logo},
    bind_button_action,
    computer_settings::ComputerIntent,
    design::{self, ActiveCateTheme, Tipped, metrics},
    worker::Request,
    workspace_settings::WorkspaceSettingsIntent,
};
use crate::native_ui::design::ui_px;
use cate_desktop::DesktopWorkspace;
use cate_model::{AgentApprovalMode, AgentHookMode, AgentProvider, PanelId, with_agent_hook_mode};
use cate_protocol::terminal_rpc::{
    AgentApproval, AgentInstallation, AgentSetup, AgentSetupAction, AgentSignIn,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, SharedString, Window, base::Disableable,
    component::switch::Switch, div, img, prelude::*,
};

/// The hook line of one agent row (legacy `agentHookStatus`, reduced to
/// what the runtime reports).
pub(super) fn status(installed: Option<bool>, mode: Option<AgentHookMode>) -> &'static str {
    match (installed, mode) {
        (None, _) | (_, None) => "Checking…",
        (Some(false), _) => "Not found on this computer's terminal PATH",
        (Some(true), Some(AgentHookMode::Off)) => "Off for new terminals",
        (Some(true), Some(AgentHookMode::On)) => "Installs when a terminal opens",
    }
}

/// The installation and account line of one agent row (legacy Agents
/// settings' Version and Account rows), once the runtime probed the CLI.
pub(super) fn setup_line(setup: &AgentSetup) -> Option<String> {
    let version = match &setup.installation {
        AgentInstallation::Missing => return None,
        AgentInstallation::Failed => return Some("The CLI version check failed".into()),
        AgentInstallation::Outdated { version, minimum } => {
            return Some(format!(
                "{version} · Update to {minimum} or newer for Cate support"
            ));
        }
        AgentInstallation::Installed { version } => version,
    };
    let account = match &setup.sign_in {
        // Electron names the account by its email or name, then the plan.
        AgentSignIn::SignedIn {
            plan,
            account: Some(account),
            ..
        } => match plan {
            Some(plan) => format!("{} · {plan}", account.as_str()),
            None => account.as_str().to_owned(),
        },
        AgentSignIn::SignedIn { plan, method, .. } => {
            let detail = plan.as_deref().or(method.as_deref());
            detail.map_or_else(
                || "Signed in".to_owned(),
                |detail| format!("Signed in ({detail})"),
            )
        }
        AgentSignIn::SignedOut => "Signed out · sign in from its terminal".to_owned(),
        // Legacy `accountLine`.
        AgentSignIn::Unknown => "Account unavailable".to_owned(),
    };
    Some(format!("{version} · {account}"))
}

/// The setup a row offers (legacy Install, Sign in and Switch account): an
/// installer for a CLI that is missing, too old or broken, else its sign-in.
pub(super) fn setup_action(
    installed: Option<bool>,
    setup: Option<&AgentSetup>,
) -> Option<(AgentSetupAction, &'static str)> {
    if installed == Some(false) {
        return Some((AgentSetupAction::Install, "Install"));
    }
    match &setup?.installation {
        AgentInstallation::Missing
        | AgentInstallation::Outdated { .. }
        | AgentInstallation::Failed => Some((AgentSetupAction::Install, "Install")),
        AgentInstallation::Installed { .. } => Some(match setup?.sign_in {
            AgentSignIn::SignedIn { .. } => (AgentSetupAction::SignIn, "Switch account"),
            _ => (AgentSetupAction::SignIn, "Sign in"),
        }),
    }
}

/// The official download page of each agent CLI (legacy `downloadUrl`).
pub(super) fn download_url(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::ClaudeCode => "https://code.claude.com/docs/en/setup",
        AgentProvider::Codex => "https://developers.openai.com/codex/cli/",
        AgentProvider::OpenCode => "https://opencode.ai/docs/",
        AgentProvider::Pi => "https://pi.dev",
    }
}

/// How Cate tells a person's approval from an automatic one for each CLI
/// (legacy `AGENT_APPROVAL_DETECTION`): the short label a row shows and the
/// detail behind it. Codex's mode is Unknown until the workspace's
/// configuration read answers (`approval_summary`).
pub(super) fn approval_detection(provider: AgentProvider) -> (&'static str, &'static str) {
    match provider {
        AgentProvider::Codex => ("Unknown", "Configuration has not been read."),
        AgentProvider::ClaudeCode => (
            "Unknown",
            "Uses the CLI's human permission-prompt notification.",
        ),
        AgentProvider::OpenCode => (
            "Unknown",
            "Uses the CLI's permission request and response events.",
        ),
        AgentProvider::Pi => (
            "Automatic",
            "Pi runs tools without built-in approvals; extension UI prompt events report human waits.",
        ),
    }
}

/// The approval line of a provider row: Codex's mode once the workspace's
/// configuration was read (legacy inspection with approvals), with where it
/// came from as the detail; otherwise the provider's fixed detection.
pub(super) fn approval_summary(
    provider: AgentProvider,
    approval: Option<&AgentApproval>,
) -> (&'static str, SharedString) {
    match approval.filter(|_| provider == AgentProvider::Codex) {
        Some(approval) => (
            match approval.mode {
                AgentApprovalMode::Automatic => "Automatic",
                AgentApprovalMode::Manual => "Manual",
                AgentApprovalMode::Unknown => "Unknown",
            },
            approval.detail.clone().into(),
        ),
        None => {
            let (label, detail) = approval_detection(provider);
            (label, detail.into())
        }
    }
}

/// A setup whose command exited without completing (legacy wording).
pub(super) const SETUP_FAILED: &str =
    "The setup command exited without completing. Open its terminal for details.";

/// What a running setup terminal is doing, shown beside a spinner (legacy
/// `AgentSetupSettings`; loading has no trailing ellipsis).
pub(super) fn setup_progress(run: &SetupRun) -> &'static str {
    match run.action {
        AgentSetupAction::Install => "Installing",
        AgentSetupAction::SignIn => "Signing in",
    }
}

/// Tell the worker whether Providers settings are on screen, so it keeps
/// the probes current only then. Repeats are ignored by the worker.
pub(super) fn watch(view: &WorkspacesView, shown: bool, folder: &DesktopWorkspace) {
    if view.snapshot.agents.setup_watched != shown {
        let _ = view.requests.try_send(Request::WatchAgentSetup {
            folder: folder.clone(),
            watched: shown,
        });
    }
}

impl WorkspacesView {
    /// Open a terminal on the canvas that runs the agent CLI's installer or
    /// sign-in; Settings stay open and show its progress.
    fn start_agent_setup(
        &mut self,
        folder: &DesktopWorkspace,
        provider: AgentProvider,
        action: AgentSetupAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = match &self.canvas {
            Some((shown, canvas)) if shown == folder => canvas.update(cx, |canvas, cx| {
                canvas.start_agent_setup(provider, action, window, cx)
            }),
            _ => false,
        };
        if !started {
            let name = provider.definition().display_name;
            self.show_error(
                format!("A setup terminal for {name} could not be opened."),
                cx,
            );
        }
        cx.notify();
    }

    /// Close Settings and show the setup terminal.
    fn open_setup_terminal(
        &mut self,
        folder: &DesktopWorkspace,
        panel: &PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_page = None;
        self.reveal_panel(folder, panel, window, cx);
    }
}

/// The Agents section of the Providers settings page.
/// `folder` is the shown workspace when it is on the computer: installing,
/// signing in and Codex's approvals need one there.
pub(super) fn render(
    screen: &AgentSpawnScreen,
    folder: Option<&DesktopWorkspace>,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let rows = AgentProvider::ALL.map(|provider| {
        let installed = screen
            .agents
            .as_ref()
            .map(|agents| agents.contains(&provider));
        let mode = screen.hook_mode(provider);
        let name = provider.definition().display_name;
        let setup = screen
            .setups
            .as_ref()
            .and_then(|setups| setups.iter().find(|setup| setup.provider == provider));
        let attention = setup.is_some_and(|setup| {
            matches!(setup.sign_in, AgentSignIn::SignedOut)
                || matches!(
                    setup.installation,
                    AgentInstallation::Outdated { .. } | AgentInstallation::Failed
                )
        });
        let running = screen.setup.as_ref().filter(|run| run.provider == provider);
        let failed = screen
            .setup_failed
            .as_ref()
            .filter(|run| run.provider == provider && running.is_none());
        let setup_line = match (running, failed) {
            (Some(run), _) => Some(setup_progress(run).to_owned()),
            (None, Some(_)) => Some(SETUP_FAILED.to_owned()),
            (None, None) => setup.and_then(setup_line),
        };
        let mut actions = Vec::new();
        if let Some(run) = running.or(failed) {
            let (folder, panel) = (folder.cloned(), run.panel.clone());
            actions.push(bind_button_action(
                design::button(
                    SharedString::from(format!("agent-setup-open-{}", provider.as_str())),
                    "Open setup terminal",
                ),
                cx,
                move |view, window, cx| {
                    if let Some(folder) = &folder {
                        view.open_setup_terminal(folder, &panel, window, cx)
                    }
                },
            ));
        }
        if let (true, Some(folder)) = (running.is_some(), folder) {
            let folder = folder.clone();
            actions.push(bind_button_action(
                design::button(
                    SharedString::from(format!("agent-setup-cancel-{}", provider.as_str())),
                    "Cancel",
                ),
                cx,
                move |view, _, cx| {
                    view.request(
                        Request::CancelAgentSetup {
                            folder: folder.clone(),
                        },
                        cx,
                    )
                },
            ));
        } else if let Some((action, label)) = setup_action(installed, setup) {
            let folder = folder.cloned();
            actions.push(bind_button_action(
                design::button(
                    SharedString::from(format!("agent-setup-{}", provider.as_str())),
                    label,
                )
                .disabled(folder.is_none() || screen.setup.is_some() || screen.starting.is_some()),
                cx,
                move |view, window, cx| {
                    if let Some(folder) = &folder {
                        view.start_agent_setup(folder, provider, action, window, cx)
                    }
                },
            ));
        }
        actions.push(bind_button_action(
            design::button(
                SharedString::from(format!("agent-download-{}", provider.as_str())),
                "Download",
            )
            .tip(format!("Official {name} download")),
            cx,
            move |_, _, cx| cx.open_url(download_url(provider)),
        ));
        let integration = {
            let folder = folder.cloned();
            let hooks = screen.hooks.clone();
            let entity = cx.entity().downgrade();
            Switch::new(SharedString::from(format!(
                "agent-hooks-{}",
                provider.as_str()
            )))
            .checked(mode == Some(AgentHookMode::On))
            .disabled(mode.is_none() || screen.hooks_changing)
            .accessibility_label(format!("{name} Cate integration"))
            .on_click(move |on, _, cx| {
                let mode = if *on {
                    AgentHookMode::On
                } else {
                    AgentHookMode::Off
                };
                // A shown workspace of the computer offers the agent at once.
                let request = match (&folder, &hooks) {
                    (Some(folder), _) => Request::AgentHookMode {
                        folder: folder.clone(),
                        provider,
                        mode,
                    },
                    (None, Some(hooks)) => {
                        Request::Computer(ComputerIntent::Settings(WorkspaceSettingsIntent::Set {
                            key: "agentHookInjection",
                            value: with_agent_hook_mode(hooks, provider, mode),
                        }))
                    }
                    (None, None) => return,
                };
                let _ = entity.update(cx, |view, cx| view.request(request, cx));
            })
        };
        div()
            .min_h(ui_px(56.0))
            .flex()
            .items_center()
            .gap_3()
            .py_2()
            .when(provider != AgentProvider::ALL[0], |row| {
                row.border_t_1().border_color(theme.border_subtle)
            })
            .child(img(agent_logo(provider)).size(ui_px(20.0)).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        design::read_text(format!("agent-name-{}", provider.as_str()), name)
                            .text_size(ui_px(metrics::TEXT_MD))
                            .text_color(theme.text_primary),
                    )
                    .child(
                        design::read_text(
                            format!("agent-status-{}", provider.as_str()),
                            status(installed, mode),
                        )
                        .mt_0p5()
                        .text_size(ui_px(metrics::TEXT_XS))
                        .text_color(if installed == Some(false) {
                            theme.text_muted
                        } else {
                            theme.text_secondary
                        }),
                    )
                    .child({
                        let (label, detail) = approval_summary(provider, screen.approval.as_ref());
                        div()
                            .id(SharedString::from(format!(
                                "agent-approvals-{}",
                                provider.as_str()
                            )))
                            .text_size(ui_px(metrics::TEXT_XS))
                            .text_color(theme.text_muted)
                            .child(format!("Approvals: {label}"))
                            .tip(detail)
                    })
                    .when_some(setup_line, |column, line| {
                        column.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .children(running.is_some().then(|| {
                                    use gpui_kit::component::Sizable;
                                    gpui_kit::component::spinner::Spinner::new()
                                        .with_size(gpui_kit::px(12.0))
                                }))
                                .text_size(ui_px(metrics::TEXT_XS))
                                .text_color(
                                    if (attention || failed.is_some()) && running.is_none() {
                                        theme.activity_orange
                                    } else {
                                        theme.text_muted
                                    },
                                )
                                .child(line),
                        )
                    }),
            )
            .children(actions)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(ui_px(metrics::TEXT_XS))
                    .text_color(theme.text_muted)
                    .child("Cate integration")
                    .child(integration),
            )
    });
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .py_2()
                .text_size(ui_px(metrics::TEXT_XS))
                .text_color(theme.text_muted)
                .child("Cate integration lets an agent report its status, changes and prompts."),
        )
        .when(screen.agents.as_ref().is_some_and(Vec::is_empty), |page| {
            page.child(
                design::inline_notice(
                    "agent-settings-none",
                    "No agent CLI was found on this computer's terminal PATH.",
                    cx,
                )
                .mx_0(),
            )
        })
        .children(rows)
        .when(folder.is_none() && screen.agents.is_some(), |page| {
            page.child(
                design::read_text(
                    "agent-settings-no-workspace",
                    "Open a workspace on the computer to install an agent or sign in: both run in a terminal there.",
                )
                .py_2()
                .text_size(ui_px(metrics::TEXT_XS))
                .text_color(theme.text_muted),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_line_reports_version_and_account_without_identity() {
        let setup = |installation, sign_in| AgentSetup {
            provider: AgentProvider::ClaudeCode,
            installation,
            sign_in,
        };
        let installed = || AgentInstallation::Installed {
            version: "2.1.3 (Claude Code)".into(),
        };
        assert_eq!(
            setup_line(&setup(AgentInstallation::Missing, AgentSignIn::Unknown)),
            None
        );
        assert_eq!(
            setup_line(&setup(
                installed(),
                AgentSignIn::SignedIn {
                    plan: Some("max".into()),
                    method: None,
                    account: None
                }
            ))
            .unwrap(),
            "2.1.3 (Claude Code) · Signed in (max)"
        );
        assert_eq!(
            setup_line(&setup(installed(), AgentSignIn::Unknown)).unwrap(),
            "2.1.3 (Claude Code) · Account unavailable"
        );
        assert!(
            setup_line(&setup(installed(), AgentSignIn::SignedOut))
                .unwrap()
                .contains("Signed out")
        );
        assert!(
            setup_line(&setup(
                AgentInstallation::Outdated {
                    version: "1.3.9".into(),
                    minimum: "1.4.0".into()
                },
                AgentSignIn::Unknown
            ))
            .unwrap()
            .contains("Update to 1.4.0")
        );
    }

    #[test]
    fn rows_offer_install_for_missing_cli_and_sign_in_once_installed() {
        let setup = |installation, sign_in| AgentSetup {
            provider: AgentProvider::Codex,
            installation,
            sign_in,
        };
        let installed = || AgentInstallation::Installed {
            version: "0.50.0".into(),
        };
        assert_eq!(setup_action(None, None), None);
        assert_eq!(
            setup_action(Some(false), None),
            Some((AgentSetupAction::Install, "Install"))
        );
        assert_eq!(
            setup_action(
                Some(true),
                Some(&setup(
                    AgentInstallation::Outdated {
                        version: "1.3.0".into(),
                        minimum: "1.4.0".into()
                    },
                    AgentSignIn::Unknown
                ))
            ),
            Some((AgentSetupAction::Install, "Install"))
        );
        assert_eq!(
            setup_action(
                Some(true),
                Some(&setup(installed(), AgentSignIn::SignedOut))
            ),
            Some((AgentSetupAction::SignIn, "Sign in"))
        );
        assert_eq!(
            setup_action(
                Some(true),
                Some(&setup(
                    installed(),
                    AgentSignIn::SignedIn {
                        plan: None,
                        method: None,
                        account: None
                    }
                ))
            ),
            Some((AgentSetupAction::SignIn, "Switch account"))
        );
    }

    #[test]
    fn approval_rows_show_a_short_label_and_keep_the_detail_aside() {
        for provider in AgentProvider::ALL {
            let (label, detail) = approval_detection(provider);
            assert!(["Automatic", "Manual", "Unknown"].contains(&label));
            assert!(!detail.is_empty() && !label.contains(detail));
        }
        assert_eq!(approval_detection(AgentProvider::Pi).0, "Automatic");
        assert_eq!(approval_detection(AgentProvider::Codex).0, "Unknown");
    }

    #[test]
    fn a_read_codex_approval_replaces_the_unknown_summary_with_its_source() {
        let read = AgentApproval {
            mode: AgentApprovalMode::Manual,
            detail: "Codex default: approvals_reviewer = user".into(),
        };
        assert_eq!(
            approval_summary(AgentProvider::Codex, Some(&read)),
            ("Manual", "Codex default: approvals_reviewer = user".into())
        );
        let (label, detail) = approval_summary(AgentProvider::Codex, None);
        assert_eq!(
            (label, detail.as_ref()),
            approval_detection(AgentProvider::Codex)
        );
        // The read describes Codex only.
        let (label, _) = approval_summary(AgentProvider::Pi, Some(&read));
        assert_eq!(label, "Automatic");
    }

    #[test]
    fn every_agent_offers_its_official_https_download() {
        for provider in AgentProvider::ALL {
            assert!(
                download_url(provider).starts_with("https://"),
                "{provider:?}"
            );
        }
    }

    #[test]
    fn status_explains_installation_and_hook_mode() {
        assert_eq!(status(None, Some(AgentHookMode::On)), "Checking…");
        assert!(status(Some(false), Some(AgentHookMode::On)).contains("Not found"));
        assert_eq!(
            status(Some(true), Some(AgentHookMode::On)),
            "Installs when a terminal opens"
        );
        assert!(status(Some(true), Some(AgentHookMode::Off)).contains("Off"));
        let screen = AgentSpawnScreen {
            hooks: Some(serde_json::json!({"pi": "off"})),
            ..AgentSpawnScreen::default()
        };
        assert_eq!(
            screen.hook_mode(AgentProvider::Pi),
            Some(AgentHookMode::Off)
        );
        assert_eq!(
            screen.hook_mode(AgentProvider::Codex),
            Some(AgentHookMode::On)
        );
    }
}
