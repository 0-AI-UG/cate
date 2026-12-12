//! Settings › GitHub (legacy `GitHubSettings`): the GitHub CLI account of the
//! computer the workspace runs on, and the sign-in the pull request list
//! shares. Only one of the two asks the runtime at a time: this page while it
//! shows, else the list.

use super::{
    WorkspacesView, bind_button_action,
    design::{self, ActiveCateTheme, Glyph, ui_px},
    pull_requests::GitHubClient,
    repository::RepositoryTab,
    worker::Request,
};
use cate_desktop::DesktopWorkspace;
use cate_protocol::{
    RpcErrorCode,
    github_rpc::{
        GitHubConnection, GitHubConnectionStatus, GitHubLoginOperation, GitHubLoginState,
        GitHubLoginStatus,
    },
};
use gpui_kit::{
    AnyElement, Context, IntoElement, Role,
    base::Disableable,
    component::{Sizable, button::ButtonVariants, spinner::Spinner},
    div,
    prelude::*,
    px,
};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

pub(super) const LOGIN_POLL: Duration = Duration::from_secs(1);
pub(super) const GITHUB_CLI_URL: &str = "https://cli.github.com/";
pub(super) const GITHUB_DEVICE_URL: &str = "https://github.com/login/device";

/// A device-code sign-in: asked to start or stop, then looked at every second.
#[derive(Default)]
pub(super) struct SignIn {
    state: GitHubLoginState,
    operation: Option<GitHubLoginOperation>,
    next_poll: Option<Instant>,
}

impl SignIn {
    pub fn state(&self) -> &GitHubLoginState {
        &self.state
    }

    /// When the running sign-in is looked at again.
    pub fn deadline(&self) -> Option<Instant> {
        self.next_poll
    }

    pub fn start(&mut self) {
        if self.state.status != GitHubLoginStatus::Pending {
            self.operation = Some(GitHubLoginOperation::Start);
            self.set(GitHubLoginState {
                status: GitHubLoginStatus::Pending,
                ..GitHubLoginState::default()
            });
        }
    }

    pub fn cancel(&mut self) {
        self.operation = Some(GitHubLoginOperation::Cancel);
        self.set(GitHubLoginState::default());
    }

    fn set(&mut self, state: GitHubLoginState) {
        self.next_poll = (state.status == GitHubLoginStatus::Pending && self.operation.is_none())
            .then(|| Instant::now() + LOGIN_POLL);
        self.state = state;
    }

    /// True when the account was just signed in.
    pub fn reconcile(&mut self, client: &mut impl GitHubClient) -> bool {
        let mut complete = false;
        if let Some(answer) = client.take_login()
            && self.operation.is_none()
            && self.state.status == GitHubLoginStatus::Pending
        {
            let state = answer.unwrap_or_else(|_| GitHubLoginState {
                status: GitHubLoginStatus::Error,
                code: None,
                message: Some("Could not check GitHub sign-in. Try again.".into()),
            });
            complete = state.status == GitHubLoginStatus::Complete;
            self.set(state);
        }
        if let Some(operation) = self.operation
            && client.request_login(operation)
        {
            self.operation = None;
            self.set(self.state.clone());
        } else if self.next_poll.is_some_and(|poll| poll <= Instant::now())
            && client.request_login(GitHubLoginOperation::State)
        {
            self.next_poll = Some(Instant::now() + LOGIN_POLL);
        }
        complete
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct GitHubAccountScreen {
    /// The page shows.
    pub watched: bool,
    pub connection: Option<GitHubConnection>,
    pub checking: bool,
    pub login: GitHubLoginState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GitHubAccountIntent {
    Watch(bool),
    Recheck,
    SignIn,
    CancelSignIn,
}

#[derive(Default)]
pub(super) struct GitHubAccount {
    screen: Arc<GitHubAccountScreen>,
    /// The connection is still to be asked for.
    wanted: bool,
    sign_in: SignIn,
}

impl GitHubAccount {
    pub fn screen(&self) -> &Arc<GitHubAccountScreen> {
        &self.screen
    }

    pub fn watched(&self) -> bool {
        self.screen.watched
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.sign_in.deadline()
    }

    pub fn act(&mut self, intent: GitHubAccountIntent) {
        match intent {
            GitHubAccountIntent::Watch(watched) if watched == self.watched() => {}
            GitHubAccountIntent::Watch(watched) => {
                *self = Self::default();
                Arc::make_mut(&mut self.screen).watched = watched;
                if watched {
                    self.check();
                }
            }
            GitHubAccountIntent::Recheck => self.check(),
            GitHubAccountIntent::SignIn => self.sign_in.start(),
            GitHubAccountIntent::CancelSignIn => self.sign_in.cancel(),
        }
        self.show_login();
    }

    fn check(&mut self) {
        self.wanted = true;
        Arc::make_mut(&mut self.screen).checking = true;
    }

    fn show_login(&mut self) {
        if self.screen.login != *self.sign_in.state() {
            Arc::make_mut(&mut self.screen).login = self.sign_in.state().clone();
        }
    }

    /// Asks and collects while the page shows. True when the account was
    /// just signed in.
    pub fn reconcile(&mut self, client: &mut impl GitHubClient) -> bool {
        if !self.watched() {
            return false;
        }
        if let Some(answer) = client.take_connection()
            && !self.wanted
        {
            let screen = Arc::make_mut(&mut self.screen);
            screen.checking = false;
            screen.connection = Some(answer.unwrap_or_else(unchecked));
        }
        let complete = self.sign_in.reconcile(client);
        if complete {
            self.check();
        }
        // A disconnect takes the question with it: ask again.
        if (self.wanted || self.screen.checking && !client.connection_requested())
            && client.request_connection()
        {
            self.wanted = false;
        }
        self.show_login();
        complete
    }
}

fn unchecked(code: RpcErrorCode) -> GitHubConnection {
    GitHubConnection {
        status: GitHubConnectionStatus::Error,
        account: None,
        version: None,
        message: Some(
            match code {
                RpcErrorCode::Unauthorized => "Trust this workspace to check GitHub.",
                _ => "Could not check GitHub. Try again.",
            }
            .into(),
        ),
    }
}

/// What the page says about the account.
fn status_text(connection: &GitHubConnection) -> String {
    match (&connection.status, &connection.account) {
        (GitHubConnectionStatus::Connected, Some(account)) => {
            format!("Authenticated as {account}")
        }
        (GitHubConnectionStatus::Connected, None) => "Connected".into(),
        _ => connection.message.clone().unwrap_or_default(),
    }
}

pub(super) fn sign_in_text(login: &GitHubLoginState) -> String {
    login.code.as_ref().map_or_else(
        || "Starting GitHub sign-in".to_owned(),
        |code| format!("Enter {code} on GitHub to finish signing in."),
    )
}

/// Tells the worker whether the page shows. Repeats are ignored there.
pub(super) fn watch(
    view: &WorkspacesView,
    screen: &GitHubAccountScreen,
    shown: bool,
    folder: &DesktopWorkspace,
) {
    if screen.watched != shown {
        let _ = view.requests.try_send(Request::GitHubAccount {
            folder: folder.clone(),
            intent: GitHubAccountIntent::Watch(shown),
        });
    }
}

pub(super) fn render(
    screen: &GitHubAccountScreen,
    folder: &DesktopWorkspace,
    cx: &Context<WorkspacesView>,
) -> AnyElement {
    let theme = &cx.cate().app;
    let (text, muted, danger) = (theme.text_primary, theme.text_muted, theme.git_deleted);
    let intent = |intent: GitHubAccountIntent| {
        let folder = folder.clone();
        move |view: &mut WorkspacesView,
              _: &mut gpui_kit::Window,
              cx: &mut Context<WorkspacesView>| {
            view.request(
                Request::GitHubAccount {
                    folder: folder.clone(),
                    intent,
                },
                cx,
            );
        }
    };
    let pending = screen.login.status == GitHubLoginStatus::Pending;
    let connected = screen
        .connection
        .as_ref()
        .is_some_and(|connection| connection.status == GitHubConnectionStatus::Connected);
    let action = screen
        .connection
        .as_ref()
        .map(|connection| match connection.status {
            GitHubConnectionStatus::Connected => {
                let folder = folder.clone();
                bind_button_action(
                    design::button("github-account-pull-requests", "Pull requests"),
                    cx,
                    move |view, _, cx| {
                        view.show_settings(&folder, None, cx);
                        view.open_repository(&folder, RepositoryTab::PullRequests, cx);
                    },
                )
            }
            GitHubConnectionStatus::MissingCli => bind_button_action(
                design::button("github-account-install", "Install GitHub CLI"),
                cx,
                |_, _, cx| cx.open_url(GITHUB_CLI_URL),
            ),
            GitHubConnectionStatus::SignedOut | GitHubConnectionStatus::Error => {
                bind_button_action(
                    design::button("github-account-sign-in", "Sign in to GitHub").disabled(pending),
                    cx,
                    intent(GitHubAccountIntent::SignIn),
                )
            }
        });
    let status = match &screen.connection {
        None => div()
            .flex()
            .items_center()
            .gap_2()
            .child(Spinner::new().with_size(px(13.0)))
            .child("Checking GitHub")
            .into_any_element(),
        Some(connection) => {
            let status = status_text(connection);
            div()
                .id("github-account-status")
                .role(Role::Label)
                .aria_value(status.clone())
                .child(status)
                .into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .py_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(design::icon(Glyph::GitPullRequest).size(ui_px(20.0)))
                                .child(div().text_sm().text_color(text).child("GitHub"))
                                .children(
                                    screen
                                        .connection
                                        .as_ref()
                                        .and_then(|connection| connection.version.clone())
                                        .map(|version| {
                                            div().text_xs().text_color(muted).child(version)
                                        }),
                                )
                                .when(connected, |name| {
                                    name.child(
                                        design::icon(Glyph::Check)
                                            .size(ui_px(13.0))
                                            .text_color(theme.git_added),
                                    )
                                }),
                        )
                        .child(div().mt_2().text_xs().text_color(muted).child(status)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(action)
                        .child(bind_button_action(
                            design::button("github-account-recheck", "Recheck")
                                .icon(design::icon(Glyph::RefreshCw))
                                .accessibility_label("Recheck GitHub connection")
                                .loading(screen.checking)
                                .disabled(screen.checking),
                            cx,
                            intent(GitHubAccountIntent::Recheck),
                        )),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child("Uses the GitHub CLI account on the computer this workspace runs on."),
        )
        .when(pending, |page| {
            let progress = sign_in_text(&screen.login);
            page.child(
                div()
                    .mt_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .id("github-account-sign-in-status")
                            .role(Role::Label)
                            .aria_value(progress.clone())
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Spinner::new().with_size(px(14.0)))
                            .child(progress),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .children(screen.login.code.clone().map(|code| {
                                bind_button_action(
                                    design::button("github-account-copy-code", "Copy code"),
                                    cx,
                                    move |_, _, cx| {
                                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                            code.clone(),
                                        ));
                                    },
                                )
                            }))
                            .child(bind_button_action(
                                design::button("github-account-open-device", "Open GitHub"),
                                cx,
                                |_, _, cx| cx.open_url(GITHUB_DEVICE_URL),
                            ))
                            .child(bind_button_action(
                                design::button("github-account-cancel", "Cancel").ghost(),
                                cx,
                                intent(GitHubAccountIntent::CancelSignIn),
                            )),
                    ),
            )
        })
        .when(screen.login.status == GitHubLoginStatus::Error, |page| {
            page.child(
                div()
                    .id("github-account-sign-in-error")
                    .role(Role::Alert)
                    .mt_2()
                    .text_xs()
                    .text_color(danger)
                    .child(
                        screen
                            .login
                            .message
                            .clone()
                            .unwrap_or_else(|| "GitHub sign-in failed. Try again.".into()),
                    ),
            )
        })
        .into_any_element()
}

#[cfg(test)]
#[path = "github_account_tests.rs"]
mod tests;
