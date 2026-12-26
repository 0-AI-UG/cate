//! The Repository overlay's remote row (legacy `RepositoryOverview` header):
//! the checkout's remote, its pages on GitHub and the GitHub settings. The
//! picked remote also chooses the repository the pull request list starts on.

use super::{
    super::shell::{OpenSettingsPage, SettingsPage},
    RepositoryPane, bind_button_action,
    design::{self, Glyph, MenuButton, MenuRow},
    file_path_label,
};
use crate::native_ui::design::{ActiveCateTheme, ui_px};
use cate_protocol::{file_rpc::FilePath, repository_rpc::RepositoryRemote};
use gpui_kit::{
    AnyElement, Context, IntoElement, Role,
    component::{Sizable, button::ButtonVariants, spinner::Spinner},
    div,
    prelude::*,
    px,
};

/// The links beside a GitHub remote: label and page.
const LINKS: [(&str, &str); 4] = [
    ("GitHub", ""),
    ("Issues", "/issues"),
    ("Actions", "/actions"),
    ("New pull request", "/compare?expand=1"),
];

fn name(remote: &RepositoryRemote) -> String {
    file_path_label(&remote.name)
}

fn page(repository: &str, suffix: &str) -> String {
    format!("https://github.com/{repository}{suffix}")
}

/// What the row says when it cannot link to GitHub.
fn plain_text(remote: Option<&RepositoryRemote>) -> String {
    remote.map_or_else(
        || "No remote connected".into(),
        |remote| format!("Remote: {} · not hosted on GitHub", name(remote)),
    )
}

pub(super) fn github_settings_button(
    id: &'static str,
    cx: &Context<RepositoryPane>,
) -> impl IntoElement {
    bind_button_action(
        design::icon_button(id, Glyph::Settings2, "GitHub settings"),
        cx,
        |_, window, cx| {
            window.dispatch_action(Box::new(OpenSettingsPage(SettingsPage::SourceControl)), cx);
            cx.stop_propagation();
        },
    )
}

impl RepositoryPane {
    pub(super) fn remote_row(&self, cx: &Context<Self>) -> AnyElement {
        let theme = &cx.cate().app;
        let screen = &self.snapshot.pull_requests;
        let shown = screen.remote(self.remote.as_ref());
        let repository = shown.and_then(|remote| remote.github.clone());
        let state = match &screen.remotes {
            None => div()
                .flex()
                .items_center()
                .gap_2()
                .child(Spinner::new().with_size(px(14.0)))
                .child("Loading remote")
                .into_any_element(),
            Some(Err(_)) => div()
                .id("repository-remote-error")
                .role(Role::Alert)
                .text_color(theme.git_deleted)
                .child("Could not read this checkout's remotes.")
                .into_any_element(),
            Some(Ok(_)) => repository.clone().map_or_else(
                || plain_text(shown).into_any_element(),
                |repository| repository.into_any_element(),
            ),
        };
        div()
            .id("repository-remote")
            .role(Role::Group)
            .aria_label("Repository remote")
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .pb_2()
            .text_size(ui_px(12.0))
            .text_color(theme.text_secondary)
            .children(self.remote_select(shown, cx))
            .child(div().min_w_0().truncate().child(state))
            .child(div().flex_1())
            .children(repository.into_iter().flat_map(|repository| {
                LINKS.map(|(label, suffix)| {
                    let url = page(&repository, suffix);
                    bind_button_action(
                        design::button(format!("repository-link-{label}"), label)
                            .ghost()
                            .xsmall(),
                        cx,
                        move |_, _, cx| {
                            cx.open_url(&url);
                            cx.stop_propagation();
                        },
                    )
                })
            }))
            .child(github_settings_button("repository-github-settings", cx))
            .into_any_element()
    }

    /// The choice between several remotes.
    fn remote_select(
        &self,
        shown: Option<&RepositoryRemote>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let shown = shown?.name.clone();
        let names: Vec<FilePath> = match &self.snapshot.pull_requests.remotes {
            Some(Ok(remotes)) if remotes.len() > 1 => {
                remotes.iter().map(|remote| remote.name.clone()).collect()
            }
            _ => return None,
        };
        let pane = cx.weak_entity();
        let label = file_path_label(&shown);
        Some(
            MenuButton::new(
                design::button("repository-remote-select", label)
                    .xsmall()
                    .icon(design::icon(Glyph::ChevronsUpDown))
                    .accessibility_label("Git remote"),
                "repository-remote-menu",
                "Git remote",
                move |_, _| {
                    let rows = names.iter().map(|name| {
                        let (pane, picked) = (pane.clone(), name.clone());
                        let label = file_path_label(name);
                        MenuRow::new(label.clone(), label, move |_, _, cx| {
                            let _ = pane.update(cx, |view, cx| {
                                view.remote = Some(picked.clone());
                                cx.notify();
                            });
                        })
                        .checked(*name == shown)
                    });
                    vec![rows.collect()]
                },
            )
            .start()
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::pull_requests::PullRequestsScreen;

    fn screen(remotes: &[(&str, Option<&str>)]) -> PullRequestsScreen {
        PullRequestsScreen {
            remotes: Some(Ok(remotes
                .iter()
                .map(|(name, github)| RepositoryRemote {
                    name: FilePath::Utf8((*name).into()),
                    github: github.map(Into::into),
                })
                .collect())),
            ..PullRequestsScreen::default()
        }
    }

    #[test]
    fn the_row_shows_the_picked_remote_else_origin_else_the_first() {
        let both = screen(&[("fork", Some("me/repo")), ("origin", Some("org/repo"))]);
        let shown = |screen: &PullRequestsScreen, picked: Option<&str>| {
            let picked = picked.map(|name| FilePath::Utf8(name.into()));
            screen.remote(picked.as_ref()).map(name)
        };
        assert_eq!(shown(&both, None).as_deref(), Some("origin"));
        assert_eq!(shown(&both, Some("fork")).as_deref(), Some("fork"));
        // A picked remote that is gone gives way to origin.
        assert_eq!(shown(&both, Some("gone")).as_deref(), Some("origin"));
        let other = screen(&[("mirror", None)]);
        assert_eq!(shown(&other, None).as_deref(), Some("mirror"));
        assert_eq!(
            plain_text(other.remote(None)),
            "Remote: mirror · not hosted on GitHub"
        );
        assert_eq!(plain_text(None), "No remote connected");
        assert_eq!(shown(&PullRequestsScreen::default(), None), None);
    }

    #[test]
    fn the_links_open_the_repositorys_own_pages() {
        let pages = LINKS.map(|(_, suffix)| page("org/repo", suffix));
        assert_eq!(
            pages,
            [
                "https://github.com/org/repo",
                "https://github.com/org/repo/issues",
                "https://github.com/org/repo/actions",
                "https://github.com/org/repo/compare?expand=1",
            ]
        );
    }
}
