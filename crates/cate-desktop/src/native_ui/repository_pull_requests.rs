//! The pull request list of the Repository overlay (legacy
//! `PullRequestsOverview`).

use super::{
    super::{
        github_account::{GITHUB_CLI_URL, GITHUB_DEVICE_URL, sign_in_text},
        pull_requests::{
            PullRequestFilter, PullRequestShow, PullRequestSort, PullRequestsIntent,
            PullRequestsScreen, repositories,
        },
    },
    RepositoryAction, RepositoryPane, RepositorySources, bind_button_action,
    design::{self, Glyph, MenuButton, MenuRow},
    remote::github_settings_button,
};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use cate_protocol::{
    file_rpc::FilePath,
    github_rpc::{GitHubLoginStatus, PullRequestInvolvement, PullRequestItem, PullRequestsResult},
    repository_rpc::InspectPullRequestRequest,
};
use gpui_kit::{
    AnyElement, Context, Div, Entity, IntoElement, Role, SharedString, WeakEntity, Window,
    base::{Disableable, Selectable},
    component::{
        Sizable,
        button::ButtonVariants,
        input::{Input, InputEvent, InputState},
        spinner::Spinner,
    },
    div,
    prelude::*,
    px,
};
use jiff::Timestamp;

#[derive(Default)]
pub(super) struct PullRequestListView {
    search: Option<Entity<InputState>>,
    filter: PullRequestFilter,
    /// The repository the filter last started on.
    preselected: Option<String>,
}

/// Follows the workspace's own repository until a person picks another.
fn preselect(
    view: &mut PullRequestListView,
    screen: &PullRequestsScreen,
    remote: Option<&FilePath>,
) {
    if matches!(screen.remotes, Some(Ok(_))) {
        let repository = screen.workspace_repository(remote).map(str::to_owned);
        if view.preselected != repository {
            view.preselected.clone_from(&repository);
            view.filter.repository = repository;
        }
    }
}

/// The exact request "Open in Cate" makes for a row.
fn checkout_request(item: &PullRequestItem) -> Option<InspectPullRequestRequest> {
    Some(InspectPullRequestRequest {
        repository: item.repository.to_ascii_lowercase(),
        number: u32::try_from(item.number)
            .ok()
            .filter(|number| *number != 0)?,
    })
}

/// Legacy `relativeDate`.
fn updated(value: &str, now: Timestamp) -> String {
    let Ok(then) = value.parse::<Timestamp>() else {
        return String::new();
    };
    match (now.as_second() - then.as_second()).max(0) / 86_400 {
        0 => "Today".into(),
        days => format!("{days}d ago"),
    }
}

/// An empty list's explanation.
fn empty_text(listed: usize) -> &'static str {
    if listed == 0 {
        "No open pull requests authored by you or awaiting your review."
    } else {
        "No pull requests match your filters."
    }
}

impl RepositoryPane {
    fn change_filter(
        pane: &WeakEntity<Self>,
        change: impl Fn(&mut PullRequestFilter) + 'static,
    ) -> impl Fn(&design::Picked, &mut Window, &mut gpui_kit::App) + 'static {
        let pane = pane.clone();
        move |_, _, cx| {
            let _ = pane.update(cx, |view, cx| {
                change(&mut view.pull_requests.filter);
                cx.notify();
            });
        }
    }

    pub(super) fn pull_request_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let screen = std::sync::Arc::clone(&self.snapshot.pull_requests);
        preselect(&mut self.pull_requests, &screen, self.remote.as_ref());
        let search = self
            .pull_requests
            .search
            .get_or_insert_with(|| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Search pull requests, repository, or author")
                });
                cx.subscribe(&input, |view: &mut Self, input, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        view.pull_requests.filter.query = input.read(cx).value().to_string();
                        cx.notify();
                    }
                })
                .detach();
                input
            })
            .clone();
        div()
            .id("repository-pull-request-list")
            .role(Role::Group)
            .aria_label("Pull requests")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .pt_3()
            .child(self.pull_request_toolbar(&screen, &search, cx))
            .children(self.sign_in_progress(&screen, cx))
            .child(match &screen.result {
                None => div()
                    .py_8()
                    .flex()
                    .justify_center()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(cx.cate().app.text_muted)
                    .child(Spinner::new().with_size(px(14.0)))
                    .child("Loading pull requests")
                    .into_any_element(),
                Some(PullRequestsResult::Ready {
                    items, truncated, ..
                }) => self.pull_request_rows(items, *truncated, cx),
                Some(other) => Self::pull_requests_unavailable(other, &screen, cx),
            })
            .into_any_element()
    }

    fn pull_request_toolbar(
        &self,
        screen: &PullRequestsScreen,
        search: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> Div {
        let items = match &screen.result {
            Some(PullRequestsResult::Ready { items, .. }) => items.as_slice(),
            _ => &[],
        };
        let filter = self.pull_requests.filter.clone();
        let names = repositories(items, screen.workspace_repository(self.remote.as_ref()));
        let (sort_pane, filter_pane) = (cx.weak_entity(), cx.weak_entity());
        let sort = filter.sort;
        let active = filter.active();
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .pb_3()
            .child(
                div()
                    .flex_1()
                    .min_w(ui_px(180.0))
                    .child(super::chrome::field(
                        Input::new(search)
                            .id("repository-pull-request-search")
                            .aria_label("Search pull requests"),
                        cx,
                    )),
            )
            .child(
                MenuButton::new(
                    design::button("repository-pull-request-sort", "Sort")
                        .h(ui_px(32.0))
                        .icon(design::icon(Glyph::ArrowUpDown))
                        .accessibility_label("Sort pull requests"),
                    "repository-pull-request-sort-menu",
                    "Sort pull requests",
                    move |_, _| {
                        let rows = PullRequestSort::ALL.into_iter().map(|(value, label)| {
                            let sort_by = move |filter: &mut PullRequestFilter| filter.sort = value;
                            MenuRow::new(label, label, Self::change_filter(&sort_pane, sort_by))
                                .checked(value == sort)
                        });
                        vec![rows.collect()]
                    },
                )
                .start(),
            )
            .child(
                MenuButton::new(
                    design::button("repository-pull-request-filters", "Filters")
                        .h(ui_px(32.0))
                        .icon(design::icon(Glyph::ListFilter))
                        .selected(active)
                        .accessibility_label(if active { "Filters, active" } else { "Filters" }),
                    "repository-pull-request-filter-menu",
                    "Filters",
                    move |_, _| Self::filter_menu(&filter, &names, &filter_pane),
                )
                .start(),
            )
            .child(bind_button_action(
                design::icon_button(
                    "repository-pull-request-refresh",
                    Glyph::RefreshCw,
                    "Refresh pull requests",
                )
                .loading(screen.loading),
                cx,
                |view, _, cx| {
                    (view.on_action)(RepositoryAction::PullRequests(PullRequestsIntent::Refresh));
                    cx.stop_propagation();
                },
            ))
            .child(github_settings_button(
                "repository-pull-request-settings",
                cx,
            ))
    }

    fn filter_menu(
        filter: &PullRequestFilter,
        names: &[String],
        pane: &WeakEntity<Self>,
    ) -> Vec<Vec<MenuRow>> {
        let mut show = vec![MenuRow::note("Show")];
        show.extend(PullRequestShow::ALL.into_iter().map(|(value, label)| {
            let pick = Self::change_filter(pane, move |filter| filter.show = value);
            MenuRow::new(label, label, pick).checked(value == filter.show)
        }));
        let all = Self::change_filter(pane, |filter| filter.repository = None);
        let mut repositories = vec![
            MenuRow::note("Repository"),
            MenuRow::new("all", "All repositories", all).checked(filter.repository.is_none()),
        ];
        repositories.extend(names.iter().map(|name| {
            let picked = name.clone();
            let pick = Self::change_filter(pane, move |filter| {
                filter.repository = Some(picked.clone());
            });
            let shown = filter.repository.as_ref();
            MenuRow::new(format!("repository-{name}"), name.clone(), pick)
                .checked(shown.is_some_and(|shown| shown.eq_ignore_ascii_case(name)))
        }));
        let mut groups = vec![show, repositories];
        if filter.active() {
            let reset = Self::change_filter(pane, |filter| {
                filter.show = PullRequestShow::All;
                filter.repository = None;
            });
            groups.push(vec![MenuRow::new("reset", "Reset filters", reset)]);
        }
        groups
    }

    fn sign_in_progress(
        &self,
        screen: &PullRequestsScreen,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let login = &screen.login;
        match login.status {
            GitHubLoginStatus::Pending => {}
            GitHubLoginStatus::Error => {
                let message = login
                    .message
                    .clone()
                    .unwrap_or_else(|| "GitHub sign-in failed. Try again.".into());
                return Some(alert(message, cx).into_any_element());
            }
            GitHubLoginStatus::Idle | GitHubLoginStatus::Complete => return None,
        }
        let text = sign_in_text(login);
        Some(
            design::card(cx)
                .flex_none()
                .mb_3()
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .id("github-sign-in-status")
                        .role(Role::Label)
                        .aria_value(text.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Spinner::new().with_size(px(14.0)))
                        .child(text),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .when_some(login.code.clone(), |row, code| {
                            row.child(bind_button_action(
                                design::button("github-copy-code", "Copy code"),
                                cx,
                                move |_, _, cx| {
                                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                        code.clone(),
                                    ));
                                    cx.stop_propagation();
                                },
                            ))
                        })
                        .child(bind_button_action(
                            design::button("github-open-device", "Open GitHub"),
                            cx,
                            |_, _, cx| {
                                cx.open_url(GITHUB_DEVICE_URL);
                                cx.stop_propagation();
                            },
                        ))
                        .child(bind_button_action(
                            design::button("github-cancel-sign-in", "Cancel").ghost(),
                            cx,
                            |view, _, cx| {
                                (view.on_action)(RepositoryAction::PullRequests(
                                    PullRequestsIntent::CancelSignIn,
                                ));
                                cx.stop_propagation();
                            },
                        )),
                )
                .into_any_element(),
        )
    }

    fn pull_requests_unavailable(
        result: &PullRequestsResult,
        screen: &PullRequestsScreen,
        cx: &Context<Self>,
    ) -> AnyElement {
        let muted = cx.cate().app.text_muted;
        let (message, action) = match result {
            PullRequestsResult::MissingCli { message } => (
                message,
                bind_button_action(
                    design::button("github-get-cli", "Get GitHub CLI"),
                    cx,
                    |_, _, cx| {
                        cx.open_url(GITHUB_CLI_URL);
                        cx.stop_propagation();
                    },
                ),
            ),
            PullRequestsResult::SignedOut { message } => (
                message,
                bind_button_action(
                    design::button("github-sign-in", "Sign in to GitHub")
                        .disabled(screen.login.status == GitHubLoginStatus::Pending),
                    cx,
                    |view, _, cx| {
                        (view.on_action)(RepositoryAction::PullRequests(
                            PullRequestsIntent::SignIn,
                        ));
                        cx.stop_propagation();
                    },
                ),
            ),
            PullRequestsResult::Error { message } => (
                message,
                bind_button_action(
                    design::button("github-retry", "Retry").disabled(screen.loading),
                    cx,
                    |view, _, cx| {
                        (view.on_action)(RepositoryAction::PullRequests(
                            PullRequestsIntent::Refresh,
                        ));
                        cx.stop_propagation();
                    },
                ),
            ),
            PullRequestsResult::Ready { .. } => return div().into_any_element(),
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_center()
            .text_color(muted)
            .child(design::icon(Glyph::GitPullRequest).with_size(px(28.0)))
            .child(
                div()
                    .id("github-unavailable")
                    .role(Role::Label)
                    .aria_value(message.clone())
                    .max_w(ui_px(448.0))
                    .text_sm()
                    .child(message.clone()),
            )
            .child(action)
            .child(div().max_w(ui_px(448.0)).text_xs().child(
                "Cate uses your GitHub CLI account. Signing in also makes that account \
                 available to gh in your terminals.",
            ))
            .into_any_element()
    }

    fn pull_request_rows(
        &self,
        items: &[PullRequestItem],
        truncated: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let muted = cx.cate().app.text_muted;
        let shown = self.pull_requests.filter.apply(items);
        let now = Timestamp::now();
        let mut list = div()
            .id("repository-pull-request-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (group, title) in [
            (PullRequestInvolvement::Authored, "Authored"),
            (PullRequestInvolvement::Review, "Review requested"),
        ] {
            let mut rows = shown
                .iter()
                .filter(|item| item.involvement == group)
                .peekable();
            if rows.peek().is_some() {
                list = list
                    .child(design::section_label(title, cx))
                    .children(rows.map(|item| self.pull_request_row(item, now, cx)));
            }
        }
        list.when(shown.is_empty(), |list| {
            let text = empty_text(items.len());
            list.child(
                div()
                    .id("repository-no-pull-requests")
                    .role(Role::Label)
                    .aria_value(text)
                    .py_8()
                    .text_center()
                    .text_sm()
                    .text_color(muted)
                    .child(text),
            )
        })
        .when(truncated, |list| {
            list.child(div().py_3().text_xs().text_color(muted).child(
                "Showing up to 100 recently updated pull requests per group. Open GitHub for \
                 the full list.",
            ))
        })
        .into_any_element()
    }

    fn pull_request_row(
        &self,
        item: &PullRequestItem,
        now: Timestamp,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = &cx.cate().app;
        let (muted, added, deleted) = (theme.text_muted, theme.git_added, theme.git_deleted);
        let key = |part: &str| SharedString::from(format!("pull-request-{part}-{}", item.id));
        let request = checkout_request(item);
        let opening = self.snapshot.opening_pull_request.as_ref();
        let this_opens = request.is_some() && opening == request.as_ref();
        let ready = opening.is_none()
            && request.is_some()
            && matches!(&self.snapshot.sources, Some(RepositorySources::Worktrees(worktrees))
                if !worktrees.busy && worktrees.inventory.is_some());
        let checks = match item.checks.as_deref() {
            Some("SUCCESS") => Some((Glyph::CircleCheck, added, "Checks passed")),
            Some("FAILURE" | "ERROR") => Some((Glyph::CircleX, deleted, "Checks failed")),
            _ => None,
        };
        let url = format!(
            "https://github.com/{}/pull/{}",
            item.repository, item.number
        );
        div()
            .id(key("row"))
            .role(Role::Group)
            .aria_label(format!("{} #{}", item.title, item.number))
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .py_2()
            .rounded(ui_px(6.0))
            .hover(|row| row.bg(theme.hover))
            .child(design::icon(Glyph::GitPullRequest).text_color(muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm().child(item.title.clone()))
                    .child(div().truncate().text_xs().text_color(muted).child(format!(
                        "#{} · {} · {}{}",
                        item.number,
                        item.repository,
                        item.author,
                        if item.draft { " · Draft" } else { "" }
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .when_some(checks, |row, (glyph, color, label)| {
                        row.child(
                            div()
                                .id(key("checks"))
                                .role(Role::Image)
                                .aria_label(label)
                                .child(design::icon(glyph).text_color(color)),
                        )
                    })
                    .child(
                        div()
                            .text_color(added)
                            .child(format!("+{}", item.additions)),
                    )
                    .child(
                        div()
                            .text_color(deleted)
                            .child(format!("−{}", item.deletions)),
                    )
                    .child(
                        div()
                            .min_w(ui_px(54.0))
                            .text_right()
                            .text_color(muted)
                            .child(updated(&item.updated_at, now)),
                    ),
            )
            .child(bind_button_action(
                design::button(
                    key("open"),
                    if this_opens {
                        "Opening"
                    } else {
                        "Open in Cate"
                    },
                )
                .loading(this_opens)
                .disabled(!ready),
                cx,
                move |view, _, cx| {
                    if let Some(request) = request.clone() {
                        (view.on_action)(RepositoryAction::OpenPullRequest(request));
                    }
                    cx.stop_propagation();
                },
            ))
            .child(bind_button_action(
                design::icon_button(
                    key("github"),
                    Glyph::ExternalLink,
                    format!("Open pull request #{} on GitHub", item.number),
                ),
                cx,
                move |_, _, cx| {
                    cx.open_url(&url);
                    cx.stop_propagation();
                },
            ))
            .into_any_element()
    }
}

fn alert(message: impl Into<SharedString>, cx: &Context<RepositoryPane>) -> impl IntoElement {
    let message = message.into();
    div()
        .id("repository-pull-request-alert")
        .role(Role::Alert)
        .aria_label(message.clone())
        .flex_none()
        .mb_3()
        .text_sm()
        .text_color(cx.cate().app.git_deleted)
        .child(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::repository_rpc::RepositoryRemote;

    #[test]
    fn update_times_count_whole_days() {
        let now: Timestamp = "2026-09-09T12:00:00Z".parse().unwrap();
        for (value, expected) in [
            ("2026-09-09T11:00:00Z", "Today"),
            ("2026-09-08T12:00:01Z", "Today"),
            ("2026-09-08T12:00:00Z", "1d ago"),
            ("2026-09-19T12:00:00Z", "Today"),
            ("2026-08-30T00:00:00Z", "10d ago"),
            ("soon", ""),
        ] {
            assert_eq!(updated(value, now), expected, "{value}");
        }
    }

    #[test]
    fn the_filter_starts_on_the_workspace_repository_and_keeps_a_later_choice() {
        let screen = |github: &str| PullRequestsScreen {
            remotes: Some(Ok(vec![RepositoryRemote {
                name: FilePath::Utf8("origin".into()),
                github: Some(github.into()),
            }])),
            ..PullRequestsScreen::default()
        };
        let mut view = PullRequestListView::default();
        for unread in [
            PullRequestsScreen::default(),
            PullRequestsScreen {
                remotes: Some(Err(cate_protocol::RpcErrorCode::ResourceExhausted)),
                ..PullRequestsScreen::default()
            },
        ] {
            preselect(&mut view, &unread, None);
            assert_eq!(view.filter, PullRequestFilter::default());
        }
        preselect(&mut view, &screen("org/repo"), None);
        assert_eq!(view.filter.repository.as_deref(), Some("org/repo"));
        view.filter.repository = None;
        preselect(&mut view, &screen("org/repo"), None);
        assert_eq!(view.filter.repository, None);
        preselect(&mut view, &screen("org/other"), None);
        assert_eq!(view.filter.repository.as_deref(), Some("org/other"));

        // Another remote moves the list to its repository.
        let mut two = screen("org/other");
        if let Some(Ok(remotes)) = &mut two.remotes {
            remotes.push(RepositoryRemote {
                name: FilePath::Utf8("fork".into()),
                github: Some("me/other".into()),
            });
        }
        preselect(&mut view, &two, Some(&FilePath::Utf8("fork".into())));
        assert_eq!(view.filter.repository.as_deref(), Some("me/other"));
    }
}
