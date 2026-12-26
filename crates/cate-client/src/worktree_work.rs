//! Where the work in a checkout stands (Electron `worktreeState`): what of it
//! is published, and its pull request.

use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{CheckoutSummary, PullRequestState, WorktreePullRequest},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeStage {
    /// The primary checkout on the branch new work starts from, which has
    /// nothing to land.
    Base,
    Unpublished,
    Published,
    Open,
    Merged,
    Closed,
    /// GitHub could not be asked for its pull request.
    Unknown,
}

/// What GitHub said of a checkout's pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownPullRequest<'a> {
    /// It has none, or that is not known yet.
    None,
    Unknown,
    Found(&'a WorktreePullRequest),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorktreeWork<'a> {
    pub stage: WorktreeStage,
    /// Commits a push would send.
    pub to_push: u32,
    /// The pull request of this work.
    pub pull_request: Option<&'a WorktreePullRequest>,
}

/// The short local name of a full branch name, also of one of `origin`.
pub fn local_branch(name: &FilePath) -> Option<&str> {
    let FilePath::Utf8(name) = name else {
        return None;
    };
    name.strip_prefix("refs/remotes/origin/")
        .or_else(|| name.strip_prefix("refs/heads/"))
}

/// Also for a checkout that was not read yet, or without a base.
fn on_base(summary: Option<&CheckoutSummary>) -> bool {
    let Some(base) = summary.and_then(|summary| summary.base.as_ref()) else {
        return true;
    };
    let branch = summary.and_then(|summary| summary.branch.as_ref());
    branch.and_then(local_branch) == local_branch(&base.name)
}

impl<'a> WorktreeWork<'a> {
    /// `made_from_pull_request` is for a checkout made from one, whose branch
    /// follows nothing here.
    pub fn of(
        primary: bool,
        made_from_pull_request: bool,
        summary: Option<&CheckoutSummary>,
        known: KnownPullRequest<'a>,
    ) -> Self {
        // Commits made after the merge, or a new branch under an old one's
        // name, are not in the merged pull request.
        let pull = match known {
            KnownPullRequest::Found(pull)
                if pull.state != PullRequestState::Merged || pull.ahead == Some(0) =>
            {
                Some(pull)
            }
            _ => None,
        };
        let to_push = summary.map_or(0, |summary| match (&summary.upstream, pull) {
            (Some(_), _) => summary.ahead,
            (None, Some(pull)) if pull.state == PullRequestState::Open => {
                pull.ahead.unwrap_or(summary.unpublished)
            }
            _ => summary.unpublished,
        });
        let stage = if primary && on_base(summary) {
            WorktreeStage::Base
        } else if let Some(pull) = pull {
            match pull.state {
                PullRequestState::Open => WorktreeStage::Open,
                PullRequestState::Merged => WorktreeStage::Merged,
                PullRequestState::Closed => WorktreeStage::Closed,
            }
        } else if !made_from_pull_request
            && summary.is_some_and(|summary| summary.upstream.is_none())
        {
            WorktreeStage::Unpublished
        } else if known == KnownPullRequest::Unknown {
            WorktreeStage::Unknown
        } else {
            WorktreeStage::Published
        };
        Self {
            stage,
            to_push,
            pull_request: pull,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_protocol::repository_rpc::BaseStanding;

    fn name(name: &str) -> FilePath {
        FilePath::Utf8(name.into())
    }

    fn published(branch: &str) -> CheckoutSummary {
        CheckoutSummary {
            branch: Some(name(&format!("refs/heads/{branch}"))),
            upstream: Some(format!("origin/{branch}")),
            base: Some(BaseStanding {
                name: name("refs/remotes/origin/main"),
                ahead: 0,
                behind: 0,
            }),
            ..CheckoutSummary::default()
        }
    }

    fn pull(state: PullRequestState, ahead: Option<u32>) -> WorktreePullRequest {
        WorktreePullRequest {
            path: name("/w"),
            number: 4,
            state,
            draft: false,
            url: "u".into(),
            checks: None,
            ahead,
        }
    }

    #[test]
    fn the_primary_checkout_is_work_only_off_the_base_branch() {
        let none = KnownPullRequest::None;
        let stage = |primary, branch: &str| {
            WorktreeWork::of(primary, false, Some(&published(branch)), none).stage
        };
        assert_eq!(stage(true, "main"), WorktreeStage::Base);
        assert_eq!(stage(true, "camera"), WorktreeStage::Published);
        assert_eq!(stage(false, "main"), WorktreeStage::Published);
        assert_eq!(
            WorktreeWork::of(true, false, None, none).stage,
            WorktreeStage::Base,
            "until it was read"
        );
    }

    /// Electron: "does not take work past a merged PR for merged".
    #[test]
    fn work_past_a_merged_pull_request_is_not_merged() {
        let summary = CheckoutSummary {
            upstream: None,
            unpublished: 2,
            ..published("topic")
        };
        let of = |ahead| {
            let pull = pull(PullRequestState::Merged, ahead);
            let work =
                WorktreeWork::of(false, false, Some(&summary), KnownPullRequest::Found(&pull));
            (work.stage, work.pull_request.is_some())
        };
        assert_eq!(of(Some(0)), (WorktreeStage::Merged, true));
        assert_eq!(of(Some(2)), (WorktreeStage::Unpublished, false));
        assert_eq!(of(None), (WorktreeStage::Unpublished, false));
    }

    #[test]
    fn a_push_sends_what_the_own_upstream_or_the_pull_request_lacks() {
        let followed = CheckoutSummary {
            ahead: 1,
            unpublished: 5,
            ..published("topic")
        };
        let fork = CheckoutSummary {
            upstream: None,
            unpublished: 8,
            ..published("cate-pr-4")
        };
        let open = pull(PullRequestState::Open, Some(1));
        let of = |summary: &CheckoutSummary, known| {
            WorktreeWork::of(false, true, Some(summary), known).to_push
        };
        assert_eq!(of(&followed, KnownPullRequest::None), 1);
        assert_eq!(of(&fork, KnownPullRequest::Found(&open)), 1);
        assert_eq!(of(&fork, KnownPullRequest::None), 8);
    }

    #[test]
    fn github_that_could_not_be_asked_is_not_no_pull_request() {
        let stage = |summary: &CheckoutSummary, made| {
            WorktreeWork::of(false, made, Some(summary), KnownPullRequest::Unknown).stage
        };
        let unpublished = CheckoutSummary {
            upstream: None,
            ..published("topic")
        };
        assert_eq!(stage(&published("topic"), false), WorktreeStage::Unknown);
        assert_eq!(stage(&unpublished, false), WorktreeStage::Unpublished);
        // One made from a pull request follows nothing here.
        assert_eq!(stage(&unpublished, true), WorktreeStage::Unknown);
    }
}
