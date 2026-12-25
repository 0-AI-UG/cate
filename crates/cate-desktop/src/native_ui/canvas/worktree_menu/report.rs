//! A row's second line (legacy `worktreeStatuses`): how the checkout stands,
//! its pull request and what is open in it; and the menu's items for both.

use super::{super::WorkspaceCanvas, MenuRow, launch::launch_icon};
use crate::native_ui::{
    design::{self, ActiveCateTheme, Glyph, ui_px},
    repository::file_path_label,
    worktree_lifecycle::WorktreeIntent,
};
use cate_model::{Document, WorktreeId};
use cate_protocol::repository_rpc::{
    BaseStanding, CheckoutSummary, PullRequestState, WorktreePullRequest,
    WorktreePullRequestsRequest,
};
use gpui_kit::{AnyElement, App, Context, Hsla, Role, component::Icon, div, prelude::*};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Changed,
    Ahead,
    Behind,
    Quiet,
}

/// A checkout's state in a few words (legacy `humanStatus`).
pub(super) fn status_line(summary: &CheckoutSummary, primary: &str) -> (String, Tone) {
    let files = summary.staged + summary.unstaged + summary.untracked;
    let (ahead, behind) = (summary.ahead, summary.behind);
    match (files, ahead, behind) {
        (1, ..) => ("1 unsaved change".into(), Tone::Changed),
        (2.., ..) => (format!("{files} unsaved changes"), Tone::Changed),
        (_, 1.., 1..) => (
            format!("{ahead} to publish · {behind} behind"),
            Tone::Behind,
        ),
        (_, 1.., _) => (format!("{ahead} to publish"), Tone::Ahead),
        (_, _, 1..) => (format!("{behind} behind {primary}"), Tone::Behind),
        _ => ("in sync".into(), Tone::Quiet),
    }
}

/// "Update from origin/main · 12 behind" and "Merge into main".
fn base_labels(base: Option<&BaseStanding>, primary: &str) -> (String, String) {
    let Some(base) = base else {
        return (
            format!("Update from {primary}"),
            format!("Merge into {primary}"),
        );
    };
    let full = file_path_label(&base.name);
    let from = full
        .strip_prefix("refs/heads/")
        .or_else(|| full.strip_prefix("refs/remotes/"))
        .unwrap_or(&full);
    let behind = match base.behind {
        0 => String::new(),
        behind => format!(" · {behind} behind"),
    };
    let into = from.strip_prefix("origin/").unwrap_or(from);
    (
        format!("Update from {from}{behind}"),
        format!("Merge into {into}"),
    )
}

/// `#7 draft`, or the pull request's state.
pub(super) fn pull_request_label(pull: &WorktreePullRequest) -> String {
    let state = match (pull.draft, pull.state) {
        (true, _) => "draft",
        (_, PullRequestState::Open) => "open",
        (_, PullRequestState::Closed) => "closed",
        (_, PullRequestState::Merged) => "merged",
    };
    format!("#{} {state}", pull.number)
}

/// What a row's pull request item does.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PullRequestItem {
    Create(Option<WorktreeId>),
    Open(String),
    /// The checkout belongs to this one, but its page is not known.
    Unknown(u32),
}

impl PullRequestItem {
    pub(super) fn of(
        row: &MenuRow,
        document: &Document,
        pull: Option<&WorktreePullRequest>,
    ) -> Self {
        let number = row
            .record
            .as_ref()
            .and_then(|id| document.worktrees.get(id)?.pr_number);
        match (pull, number) {
            (Some(pull), _) => Self::Open(pull.url.clone()),
            (None, Some(number)) => Self::Unknown(number),
            (None, None) => Self::Create(row.key.clone()),
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Create(_) => "Create pull request",
            _ => "Open pull request",
        }
    }
}

/// Which pull request each checkout was made for.
pub(super) fn report_request(document: &Document) -> WorktreePullRequestsRequest {
    WorktreePullRequestsRequest {
        numbers: document
            .worktrees
            .values()
            .filter_map(|worktree| Some((worktree.path.clone(), worktree.pr_number?)))
            .collect(),
        only: None,
    }
}

impl WorkspaceCanvas {
    pub(super) fn load_worktree_reports(&mut self) {
        let request = report_request(&self.document);
        self.send_worktree_intent(WorktreeIntent::LoadReports(request));
    }

    /// The path of a linked row's checkout; the primary has none here.
    fn row_path(&self, row: &MenuRow) -> Option<String> {
        let worktree = self.document.worktrees.get(row.key.as_ref()?)?;
        Some(worktree.path.clone())
    }

    /// What Update and Merge of a linked row act on, once its status is known.
    pub(super) fn base_labels(&self, row: &MenuRow, primary: &str) -> (String, String) {
        let reports = &self.dock_state.worktree_menu.lifecycle.reports;
        let summary = reports.summaries.get(&self.row_path(row));
        base_labels(summary.and_then(|summary| summary.base.as_ref()), primary)
    }

    pub(super) fn row_pull_request(&self, row: &MenuRow) -> Option<&WorktreePullRequest> {
        let reports = &self.dock_state.worktree_menu.lifecycle.reports;
        reports.pull_requests.get(&self.row_path(row)?)
    }

    pub(super) fn run_pull_request_item(&mut self, item: &PullRequestItem, cx: &mut Context<Self>) {
        match item {
            PullRequestItem::Open(page) => cx.open_url(page),
            PullRequestItem::Create(id) => {
                self.send_worktree_intent(WorktreeIntent::CreatePullRequest(id.clone()));
            }
            PullRequestItem::Unknown(number) => {
                self.send_worktree_intent(WorktreeIntent::ShowError(format!(
                    "Couldn’t load PR #{number}. Check your GitHub connection and try again."
                )));
            }
        }
    }

    fn tone(&self, tone: Tone, cx: &App) -> Hsla {
        let theme = &cx.cate().app;
        match tone {
            Tone::Changed => theme.git_modified,
            Tone::Ahead => theme.git_added,
            Tone::Behind => theme.accent,
            Tone::Quiet => theme.text_muted,
        }
    }

    pub(super) fn render_row_report(
        &self,
        index: usize,
        row: &MenuRow,
        primary: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let theme = &cx.cate().app;
        let reports = &self.dock_state.worktree_menu.lifecycle.reports;
        let path = self.row_path(row);
        // A linked row whose record is gone has no report.
        let summary = (row.primary || path.is_some())
            .then(|| reports.summaries.get(&path))
            .flatten();
        let status = summary.map(|summary| {
            let (text, tone) = status_line(summary, primary);
            div().text_color(self.tone(tone, cx)).child(text)
        });
        let pull = self.row_pull_request(row).map(|pull| {
            let color = match pull.state {
                PullRequestState::Merged => theme.git_renamed,
                PullRequestState::Closed => theme.git_deleted,
                PullRequestState::Open => theme.git_added,
            };
            let (label, page) = (pull_request_label(pull), pull.url.clone());
            div()
                .id(format!("canvas-worktree-pull-request-{index}"))
                .role(Role::Link)
                .aria_label(label.clone())
                .map(|pill| super::reachable(pill, theme.border_focus))
                .flex()
                .items_center()
                .gap(ui_px(3.0))
                .text_color(color)
                .cursor_pointer()
                .hover(|pill| pill.underline())
                .child(design::icon(Glyph::GitPullRequest).size(ui_px(10.0)))
                .child(label)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&page);
                }))
        });
        let open = row.open.iter().map(|(kind, count)| {
            div()
                .flex()
                .items_center()
                .gap(ui_px(2.0))
                .text_color(theme.text_muted)
                .child(Icon::default().path(launch_icon(*kind)).size(ui_px(10.0)))
                .child(count.to_string())
        });
        if status.is_none() && pull.is_none() && row.open.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pl(ui_px(20.0))
                .children(status)
                .children(pull)
                .child(div().flex_1())
                .children(open)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::file_rpc::FilePath;
    use cate_protocol::repository_rpc::Checkouts;

    /// Legacy `worktreeStatuses.test.ts`.
    #[test]
    fn update_and_merge_name_the_base_and_not_what_the_primary_shows() {
        let base = |name: &str, behind| BaseStanding {
            name: FilePath::Utf8(name.into()),
            ahead: 1,
            behind,
        };
        let labels = |update: &str, merge: &str| (update.to_owned(), merge.to_owned());
        assert_eq!(
            base_labels(Some(&base("refs/remotes/origin/main", 12)), "rootwork"),
            labels("Update from origin/main · 12 behind", "Merge into main")
        );
        assert_eq!(
            base_labels(Some(&base("refs/heads/master", 0)), "rootwork"),
            labels("Update from master", "Merge into master")
        );
        assert_eq!(
            base_labels(None, "main"),
            labels("Update from main", "Merge into main")
        );
    }

    #[test]
    fn a_status_names_the_most_pressing_thing_first() {
        let line = |files: [u32; 3], ahead, behind| {
            let [staged, unstaged, untracked] = files;
            let summary = CheckoutSummary {
                staged,
                unstaged,
                untracked,
                ahead,
                behind,
                ..CheckoutSummary::default()
            };
            status_line(&summary, "main")
        };
        let says = |text: &str, tone| (text.to_owned(), tone);
        assert_eq!(
            line([0, 1, 0], 4, 4),
            says("1 unsaved change", Tone::Changed)
        );
        assert_eq!(
            line([1, 1, 1], 0, 0),
            says("3 unsaved changes", Tone::Changed)
        );
        assert_eq!(
            line([0; 3], 2, 1),
            says("2 to publish · 1 behind", Tone::Behind)
        );
        assert_eq!(line([0; 3], 2, 0), says("2 to publish", Tone::Ahead));
        assert_eq!(line([0; 3], 0, 3), says("3 behind main", Tone::Behind));
        assert_eq!(line([0; 3], 0, 0), says("in sync", Tone::Quiet));
    }

    #[test]
    fn a_checkout_of_a_pull_request_never_creates_another() {
        let id = WorktreeId::new("review").unwrap();
        let mut document = Document::default();
        document.worktrees.insert(
            id.clone(),
            cate_model::Worktree {
                path: "/w/review".into(),
                color: "cyan".into(),
                label: None,
                pr_number: None,
                status: cate_model::WorktreeStatus::Ready,
            },
        );
        let rows = super::super::menu_rows(&document, Some("/w"), &Checkouts::default());
        let row = rows.iter().find(|row| !row.primary).unwrap();
        let item = |document: &Document, pull| PullRequestItem::of(row, document, pull);
        let create = item(&document, None);
        assert_eq!(create, PullRequestItem::Create(Some(id.clone())));
        assert_eq!(create.label(), "Create pull request");
        assert!(report_request(&document).numbers.is_empty());

        document.worktrees.get_mut(&id).unwrap().pr_number = Some(7);
        let unknown = item(&document, None);
        assert_eq!(unknown, PullRequestItem::Unknown(7));
        assert_eq!(unknown.label(), "Open pull request");
        assert_eq!(report_request(&document).numbers["/w/review"], 7);

        let mut pull = WorktreePullRequest {
            path: FilePath::Utf8("/w/review".into()),
            number: 7,
            state: PullRequestState::Merged,
            draft: false,
            url: "https://github.com/o/r/pull/7".into(),
            checks: None,
            ahead: None,
        };
        assert_eq!(pull_request_label(&pull), "#7 merged");
        assert_eq!(
            item(&document, Some(&pull)),
            PullRequestItem::Open(pull.url.clone())
        );
        pull.draft = true;
        assert_eq!(pull_request_label(&pull), "#7 draft");
    }
}
