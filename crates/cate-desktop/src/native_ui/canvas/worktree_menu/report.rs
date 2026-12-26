//! What a row says about its checkout (Electron `worktreeStatuses`): the one
//! fact that matters about where its work stands.

use super::{super::WorkspaceCanvas, MenuRow};
use crate::native_ui::{
    design::ActiveCateTheme,
    worktree_lifecycle::{Fetch, WorktreeIntent},
};
use cate_client::{KnownPullRequest, WorktreeStage, WorktreeWork};
use cate_model::Document;
use cate_protocol::repository_rpc::{
    CheckoutSummary, PullRequestChecks, PullRequestState, WorktreePullRequest,
    WorktreePullRequestsRequest,
};
use gpui_kit::{App, Hsla};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Changed,
    Good,
    Bad,
    Merged,
    Behind,
    Quiet,
}

impl Tone {
    pub(super) fn color(self, cx: &App) -> Hsla {
        let theme = &cx.cate().app;
        match self {
            Self::Changed => theme.git_modified,
            Self::Good => theme.git_added,
            Self::Bad => theme.git_deleted,
            Self::Merged => theme.git_renamed,
            Self::Behind => theme.accent,
            Self::Quiet => theme.text_muted,
        }
    }
}

/// The state of a pull request and of its checks in words.
fn pull_request_words(pull: &WorktreePullRequest) -> (&'static str, Option<&'static str>) {
    match pull.state {
        PullRequestState::Merged => ("merged", None),
        PullRequestState::Closed => ("closed", None),
        PullRequestState::Open => (
            if pull.draft { "draft" } else { "open" },
            pull.checks.map(|checks| match checks {
                PullRequestChecks::Passing => "checks pass",
                PullRequestChecks::Pending => "checks running",
                PullRequestChecks::Failing => "checks failing",
            }),
        ),
    }
}

/// `#9 · open · checks failing`, over a row's menu.
pub(super) fn pull_request_heading(pull: &WorktreePullRequest) -> String {
    let (state, checks) = pull_request_words(pull);
    let checks = checks.map_or_else(String::new, |checks| format!(" · {checks}"));
    format!("#{} · {state}{checks}", pull.number)
}

/// Its pull request when there is one, else uncommitted files, else commits
/// to pull, push or publish. The rest is in the row's menu.
pub(super) fn fact(
    summary: Option<&CheckoutSummary>,
    work: &WorktreeWork<'_>,
) -> Option<(String, Tone)> {
    if let Some(pull) = work.pull_request {
        let (state, checks) = pull_request_words(pull);
        let checks = checks.filter(|_| pull.checks != Some(PullRequestChecks::Passing));
        let tone = match pull.state {
            PullRequestState::Merged => Tone::Merged,
            PullRequestState::Closed => Tone::Bad,
            PullRequestState::Open if pull.checks == Some(PullRequestChecks::Failing) => Tone::Bad,
            PullRequestState::Open => Tone::Good,
        };
        return Some((
            format!("#{} {}", pull.number, checks.unwrap_or(state)),
            tone,
        ));
    }
    let (files, behind) = summary.map_or((0, 0), |summary| {
        let files = summary.staged + summary.unstaged + summary.untracked;
        (files, summary.behind)
    });
    Some(if files > 0 {
        (format!("{files} uncommitted"), Tone::Changed)
    } else if behind > 0 {
        (format!("{behind} to pull"), Tone::Behind)
    } else if work.stage == WorktreeStage::Unpublished {
        ("not published".into(), Tone::Quiet)
    } else if work.to_push > 0 {
        (format!("{} to push", work.to_push), Tone::Good)
    } else if work.stage == WorktreeStage::Unknown {
        ("PR unknown".into(), Tone::Quiet)
    } else {
        return None;
    })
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
    pub(super) fn load_worktree_reports(&mut self, fetch: Fetch) {
        let request = report_request(&self.document);
        self.send_worktree_intent(WorktreeIntent::LoadReports(request, fetch));
    }

    pub(super) fn row_summary(&self, row: &MenuRow) -> Option<&CheckoutSummary> {
        let path = match &row.key {
            Some(id) => Some(self.document.worktrees.get(id)?.path.clone()),
            None => None,
        };
        let reports = &self.dock_state.worktree_menu.lifecycle.reports;
        reports.summaries.get(&path)
    }

    /// Where the work in the row's checkout stands, as far as it is known.
    pub(super) fn row_work(&self, row: &MenuRow) -> WorktreeWork<'_> {
        let reports = &self.dock_state.worktree_menu.lifecycle.reports;
        let known = if let Some(found) = reports.pull_requests.get(&row.path) {
            KnownPullRequest::Found(found)
        } else if reports.unknown.contains(&row.path) {
            KnownPullRequest::Unknown
        } else {
            KnownPullRequest::None
        };
        WorktreeWork::of(
            row.primary,
            row.from_pull_request,
            self.row_summary(row),
            known,
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use cate_protocol::file_rpc::FilePath;

    pub(in crate::native_ui::canvas::worktree_menu) fn pull(
        state: PullRequestState,
        checks: Option<PullRequestChecks>,
    ) -> WorktreePullRequest {
        WorktreePullRequest {
            path: FilePath::Utf8("/w/topic".into()),
            number: 9,
            state,
            draft: false,
            url: "https://github.com/o/r/pull/9".into(),
            checks,
            ahead: Some(0),
        }
    }

    pub(in crate::native_ui::canvas::worktree_menu) fn summary() -> CheckoutSummary {
        let name = |name: &str| Some(FilePath::Utf8(name.into()));
        CheckoutSummary {
            head: Some("1".repeat(40)),
            branch: name("refs/heads/topic"),
            upstream: Some("origin/topic".into()),
            ahead: 0,
            behind: 0,
            staged: 0,
            unstaged: 0,
            untracked: 0,
            unpublished: 0,
            unshared: 0,
            base: Some(cate_protocol::repository_rpc::BaseStanding {
                name: name("refs/remotes/origin/main").unwrap(),
                ahead: 0,
                behind: 0,
            }),
        }
    }

    fn said(summary: &CheckoutSummary, known: KnownPullRequest<'_>) -> Option<(String, Tone)> {
        let work = WorktreeWork::of(false, false, Some(summary), known);
        fact(Some(summary), &work)
    }

    /// Electron `worktreeStatuses.test.ts`.
    #[test]
    fn a_row_says_the_one_thing_that_matters_about_its_work() {
        let say = |text: &str, tone| Some((text.to_owned(), tone));
        let clean = summary();
        assert_eq!(said(&clean, KnownPullRequest::None), None);
        let unknown = said(&clean, KnownPullRequest::Unknown);
        assert_eq!(unknown, say("PR unknown", Tone::Quiet));
        let push = CheckoutSummary {
            ahead: 2,
            ..clean.clone()
        };
        let quiet = said(&push, KnownPullRequest::Unknown);
        assert_eq!(quiet, say("2 to push", Tone::Good));
        let unpublished = CheckoutSummary {
            upstream: None,
            unpublished: 3,
            ..clean.clone()
        };
        let quiet = said(&unpublished, KnownPullRequest::None);
        assert_eq!(quiet, say("not published", Tone::Quiet));
        let behind = CheckoutSummary {
            behind: 4,
            ..push.clone()
        };
        let quiet = said(&behind, KnownPullRequest::None);
        assert_eq!(quiet, say("4 to pull", Tone::Behind));
        let dirty = CheckoutSummary {
            staged: 1,
            unstaged: 1,
            untracked: 1,
            ..behind
        };
        let quiet = said(&dirty, KnownPullRequest::None);
        assert_eq!(quiet, say("3 uncommitted", Tone::Changed));

        for (state, checks, text, tone) in [
            (PullRequestState::Open, None, "#9 open", Tone::Good),
            (
                PullRequestState::Open,
                Some(PullRequestChecks::Passing),
                "#9 open",
                Tone::Good,
            ),
            (
                PullRequestState::Open,
                Some(PullRequestChecks::Pending),
                "#9 checks running",
                Tone::Good,
            ),
            (
                PullRequestState::Open,
                Some(PullRequestChecks::Failing),
                "#9 checks failing",
                Tone::Bad,
            ),
            (PullRequestState::Merged, None, "#9 merged", Tone::Merged),
            (PullRequestState::Closed, None, "#9 closed", Tone::Bad),
        ] {
            let pull = pull(state, checks);
            let told = said(&dirty, KnownPullRequest::Found(&pull));
            assert_eq!(told, say(text, tone));
        }
        let draft = WorktreePullRequest {
            draft: true,
            ..pull(PullRequestState::Open, None)
        };
        let told = said(&clean, KnownPullRequest::Found(&draft));
        assert_eq!(told, say("#9 draft", Tone::Good));
    }
}
