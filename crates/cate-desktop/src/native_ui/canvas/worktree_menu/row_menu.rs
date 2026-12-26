//! A row's menu (Electron `worktreeMenuItems`): what does something for where
//! its work stands, its next step first, then its name, path and color, and
//! discarding it.

use super::{
    super::WorkspaceCanvas, MenuRow, RowKey, lifecycle, recolor, report::pull_request_heading,
};
use crate::native_ui::{
    design::{self, ActiveCateTheme, Picked, Tipped, close_menu, ui_px},
    worktree_lifecycle::{Fetch, WorktreeIntent},
};
use cate_client::{WorktreeStage, WorktreeWork, local_branch};
use cate_model::WORKTREE_COLORS;
use cate_protocol::{file_rpc::FilePath, repository_rpc::CheckoutSummary};
use gpui_kit::{ClipboardItem, Context, Hsla, Role, Toggled, div, prelude::*};

/// The hues a person can choose; the bright shades look like them in many
/// themes.
const HUES: usize = 6;

/// What a row's menu does with Git or GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Pull,
    Push,
    PullRequest,
    Update,
    CheckoutBase,
    Merge,
    CheckAgain,
    Review,
    Open,
    Remove,
}

impl Action {
    const fn id(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Push => "publish",
            Self::PullRequest => "pull-request",
            Self::Update => "update",
            Self::CheckoutBase => "checkout-base",
            Self::Merge => "merge",
            Self::CheckAgain => "check-again",
            Self::Review => "review",
            Self::Open => "open",
            Self::Remove => "remove",
        }
    }
}

/// `origin/main` or `main`.
pub(super) fn base_name(name: &FilePath) -> Option<&str> {
    let FilePath::Utf8(name) = name else {
        return None;
    };
    name.strip_prefix("refs/remotes/")
        .or_else(|| name.strip_prefix("refs/heads/"))
}

/// What is offered for `work`. Once a pull request exists the work lands
/// through it, so the local merge leaves the menu.
pub(super) fn actions(
    primary: bool,
    from_pull_request: bool,
    summary: Option<&CheckoutSummary>,
    work: &WorktreeWork<'_>,
) -> Vec<(Action, String)> {
    let base = summary.and_then(|summary| summary.base.as_ref());
    // The runtime merges linked worktrees only.
    let linked = base.filter(|_| !primary);
    let update = base.and_then(|base| {
        let behind = match base.behind {
            0 => String::new(),
            behind => format!(" · {behind} behind"),
        };
        let from = base_name(&base.name)?;
        Some((Action::Update, format!("Update from {from}{behind}")))
    });
    let merge = linked.and_then(|base| {
        let into = local_branch(&base.name)?;
        Some((Action::Merge, format!("Merge into {into} locally…")))
    });
    let push = (work.to_push > 0).then(|| {
        let commits = if work.to_push == 1 {
            "commit"
        } else {
            "commits"
        };
        (Action::Push, format!("Push {} {commits}", work.to_push))
    });
    let create = |label: &str| (!from_pull_request).then(|| (Action::PullRequest, label.into()));
    let open = work
        .pull_request
        .map(|pull| (Action::Open, format!("Open #{} on GitHub", pull.number)));
    let offered = match work.stage {
        WorktreeStage::Base => {
            let upstream = summary.and_then(|summary| summary.upstream.as_deref());
            let from = upstream.or_else(|| base_name(&base?.name));
            let label = from.map_or_else(|| "Pull".into(), |from| format!("Pull {from}"));
            vec![Some((Action::Pull, label))]
        }
        WorktreeStage::Unpublished => vec![
            Some((Action::Push, "Publish branch".into())),
            create("Publish and create pull request"),
            update,
            merge,
        ],
        WorktreeStage::Published => vec![create("Create pull request"), push, update, merge],
        // GitHub may never answer here: landing the work stays possible.
        WorktreeStage::Unknown => vec![
            create("Create pull request"),
            push,
            Some((Action::CheckAgain, "Check pull request again".into())),
            update,
            merge,
        ],
        WorktreeStage::Open => vec![
            push,
            Some((Action::Review, "Review changes in Cate".into())),
            open,
            update,
        ],
        WorktreeStage::Merged => vec![
            (!primary).then(|| (Action::Remove, "Remove worktree and branch…".into())),
            open,
        ],
        WorktreeStage::Closed => vec![open, create("Create a new pull request")],
    };
    let checkout = base
        .filter(|_| primary && work.stage != WorktreeStage::Base)
        .and_then(|base| base_name(&base.name))
        .map(|from| (Action::CheckoutBase, format!("Check out {from}")));
    let offered = [checkout].into_iter().chain(offered);
    offered.flatten().collect()
}

/// The hues whose colors differ in the theme, in palette order.
pub(super) fn palette(resolve: impl Fn(&str) -> Option<Hsla>) -> Vec<(&'static str, Hsla)> {
    let mut seen: Vec<(&str, Hsla)> = Vec::new();
    for key in &WORKTREE_COLORS[..HUES] {
        if let Some(color) = resolve(key)
            && seen.iter().all(|(_, known)| *known != color)
        {
            seen.push((key, color));
        }
    }
    seen
}

impl WorkspaceCanvas {
    pub(super) fn worktree_actions(
        &self,
        row: &MenuRow,
        targets: Vec<cate_model::WorktreeId>,
        cx: &Context<Self>,
    ) -> Vec<Vec<design::MenuRow>> {
        let work = self.row_work(row);
        let idle = self.worktrees_idle();
        let heading = work
            .pull_request
            .map(|pull| design::MenuRow::note(pull_request_heading(pull)));
        let summary = self.row_summary(row);
        let page = work.pull_request.map(|pull| pull.url.clone());
        let git = actions(row.primary, row.from_pull_request, summary, &work);
        let git = git.into_iter().map(|(action, label)| {
            let (row, page) = (row.clone(), page.clone());
            // The session does one thing at a time.
            let works = idle || matches!(action, Action::Open | Action::CheckAgain);
            design::MenuRow::new(
                action.id(),
                label,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.run_worktree_action(action, &row, page.as_deref(), window, cx);
                }),
            )
            .enabled(works)
        });
        let git = heading.into_iter().chain(git).collect();

        let mut own = Vec::new();
        if work.stage != WorktreeStage::Base
            && let Some(branch) = row.branch.clone()
        {
            own.push(design::MenuRow::new(
                "branch",
                "New worktree from this branch…",
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.begin_worktree_create(Some(branch.clone()), window, cx);
                }),
            ));
        }
        let renamed = row.clone();
        own.push(design::MenuRow::new(
            "rename",
            "Rename…",
            cx.listener(move |view, _: &Picked, window, cx| {
                view.begin_worktree_rename(&renamed, window, cx);
            }),
        ));
        let path = row.path.clone();
        own.push(design::MenuRow::new(
            "copy-path",
            "Copy path",
            move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())),
        ));

        let discard = (work.stage != WorktreeStage::Merged && !targets.is_empty()).then(|| {
            let label = lifecycle::discard_label(targets.len());
            design::MenuRow::new(
                "discard",
                label,
                cx.listener(move |view, _: &Picked, window, cx| {
                    view.discard_worktrees(targets.clone(), window, cx);
                }),
            )
            .enabled(idle)
        });
        vec![
            git,
            own,
            vec![self.worktree_colors(row, cx)],
            discard.into_iter().collect(),
        ]
    }

    /// The colors side by side; picking one closes the menu.
    fn worktree_colors(&self, row: &MenuRow, cx: &Context<Self>) -> design::MenuRow {
        let view = cx.weak_entity();
        let row = row.clone();
        design::MenuRow::control("colors", move |_, cx| {
            let ring = cx.cate().app.text_primary;
            let swatches = palette(|key| cx.cate().worktree_color(key));
            let swatches = swatches.into_iter().map(|(key, color)| {
                let (view, row) = (view.clone(), row.clone());
                div()
                    .id(format!("canvas-worktree-swatch-{key}"))
                    // One of them is the color, which a checkbox reports.
                    .role(Role::CheckBox)
                    .aria_label(key)
                    .aria_toggled(Toggled::from(key == row.color))
                    .tip(key)
                    .size(ui_px(14.0))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(color)
                    .when(key == row.color, |dot| dot.border_2().border_color(ring))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let (view, row) = (view.clone(), row.clone());
                        window.defer(cx, move |window, cx| {
                            close_menu(window, cx);
                            let _ = view.update(cx, |view, cx| {
                                view.recolor_worktree(&row, key);
                                cx.notify();
                            });
                        });
                    })
            });
            div()
                .flex()
                .gap(ui_px(8.0))
                .children(swatches)
                .into_any_element()
        })
    }

    fn recolor_worktree(&mut self, row: &MenuRow, color: &str) {
        match &row.record {
            None => self.worktree_not_recorded(),
            Some(record) => {
                if let Some(operation) = recolor(&self.document, record, color) {
                    self.send_worktree_edit(operation);
                }
            }
        }
    }

    /// The runtime adds a checkout it finds, and gives it its record.
    pub(super) fn worktree_not_recorded(&mut self) {
        self.send_worktree_intent(WorktreeIntent::ShowError(
            "Cate is still adding this worktree. Try again in a moment.".into(),
        ));
    }

    fn run_worktree_action(
        &mut self,
        action: Action,
        row: &MenuRow,
        page: Option<&str>,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        let key: RowKey = row.key.clone();
        let intent = match (action, key.clone()) {
            (Action::Open, _) => {
                if let Some(page) = page {
                    cx.open_url(page);
                }
                return;
            }
            (Action::CheckAgain, _) => return self.load_worktree_reports(Fetch::No),
            (Action::Pull, _) => WorktreeIntent::Pull(key),
            (Action::Push, _) => WorktreeIntent::Publish(key),
            (Action::PullRequest, _) => WorktreeIntent::CreatePullRequest(key),
            (Action::Review, _) => WorktreeIntent::Review(key, row.label.clone()),
            (Action::Update, _) => WorktreeIntent::Update(key),
            (Action::CheckoutBase, _) => WorktreeIntent::CheckoutBase,
            (Action::Merge, Some(id)) => {
                self.expect_worktree_question(window);
                WorktreeIntent::PrepareMerge(id)
            }
            (Action::Remove, Some(id)) => return self.discard_worktrees(vec![id], window, cx),
            (Action::Merge | Action::Remove, None) => return,
        };
        self.send_worktree_intent(intent);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{super::report::tests::*, *};
    use cate_client::KnownPullRequest;
    use cate_protocol::repository_rpc::{BaseStanding, PullRequestChecks, PullRequestState};

    fn labels(
        primary: bool,
        from_pull_request: bool,
        summary: &CheckoutSummary,
        known: KnownPullRequest<'_>,
    ) -> Vec<String> {
        let work = WorktreeWork::of(primary, from_pull_request, Some(summary), known);
        let offered = actions(primary, from_pull_request, Some(summary), &work);
        offered.into_iter().map(|(_, label)| label).collect()
    }

    fn behind(count: u32) -> CheckoutSummary {
        let summary = summary();
        CheckoutSummary {
            base: summary.base.map(|base| BaseStanding {
                behind: count,
                ..base
            }),
            ..self::summary()
        }
    }

    /// Electron `worktreeMenuItems`.
    #[test]
    fn a_row_offers_what_helps_where_its_work_stands() {
        const UPDATE: &str = "Update from origin/main";
        const MERGE: &str = "Merge into main locally…";
        let none = KnownPullRequest::None;
        let unpublished = CheckoutSummary {
            upstream: None,
            unpublished: 1,
            ..behind(12)
        };
        assert_eq!(
            labels(false, false, &unpublished, none),
            [
                "Publish branch",
                "Publish and create pull request",
                "Update from origin/main · 12 behind",
                MERGE,
            ]
        );
        let ahead = |ahead| CheckoutSummary { ahead, ..summary() };
        assert_eq!(
            labels(false, false, &ahead(1), none),
            ["Create pull request", "Push 1 commit", UPDATE, MERGE]
        );
        assert_eq!(
            labels(false, false, &ahead(2), KnownPullRequest::Unknown),
            [
                "Create pull request",
                "Push 2 commits",
                "Check pull request again",
                UPDATE,
                MERGE,
            ]
        );
        // One made from a pull request has it already.
        assert_eq!(labels(false, true, &ahead(0), none), [UPDATE, MERGE]);

        let open = pull(PullRequestState::Open, Some(PullRequestChecks::Failing));
        assert_eq!(pull_request_heading(&open), "#9 · open · checks failing");
        let found = |pull| KnownPullRequest::Found(pull);
        assert_eq!(
            labels(false, false, &ahead(0), found(&open)),
            ["Review changes in Cate", "Open #9 on GitHub", UPDATE]
        );
        let merged = pull(PullRequestState::Merged, None);
        assert_eq!(
            labels(false, false, &ahead(0), found(&merged)),
            ["Remove worktree and branch…", "Open #9 on GitHub"]
        );
        let closed = pull(PullRequestState::Closed, None);
        assert_eq!(
            labels(false, false, &ahead(0), found(&closed)),
            ["Open #9 on GitHub", "Create a new pull request"]
        );
        assert_eq!(
            labels(false, true, &ahead(0), found(&closed)),
            ["Open #9 on GitHub"]
        );
    }

    #[test]
    fn the_primary_pulls_on_the_base_branch_and_is_never_merged_or_removed() {
        let main = CheckoutSummary {
            branch: Some(FilePath::Utf8("refs/heads/main".into())),
            upstream: Some("origin/main".into()),
            ..summary()
        };
        let none = KnownPullRequest::None;
        assert_eq!(labels(true, false, &main, none), ["Pull origin/main"]);
        let local = CheckoutSummary {
            upstream: None,
            base: None,
            ..main
        };
        assert_eq!(labels(true, false, &local, none), ["Pull"]);
        // On another branch it can go back to the base, and takes from it.
        const CHECKOUT: &str = "Check out origin/main";
        assert_eq!(
            labels(true, false, &summary(), none),
            [CHECKOUT, "Create pull request", "Update from origin/main"]
        );
        let merged = pull(PullRequestState::Merged, None);
        assert_eq!(
            labels(true, false, &summary(), KnownPullRequest::Found(&merged)),
            [CHECKOUT, "Open #9 on GitHub"]
        );
    }

    #[test]
    fn the_palette_drops_hues_that_look_like_one_already_shown() {
        let red = gpui_kit::rgb(0xff0000).into();
        let blue = gpui_kit::rgb(0x0000ff).into();
        let options = palette(|key| match key {
            "green" | "red" => Some(red),
            "blue" | "brightGreen" => Some(blue),
            _ => None,
        });
        assert_eq!(options, [("green", red), ("blue", blue)]);
    }
}
