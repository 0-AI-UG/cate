//! "Open in Cate" for a pull request (legacy `openPullRequest` and
//! `pullRequestContext`): its worktree, made when there is none yet, and its
//! changes against the commit its target branch is at.

use super::{
    RepositoryRead, branches, comparison::commit_id, error, github::GitHubCli,
    pull_request::GitHubCredential, remotes, rpc, status, unverifiable, user_git,
    user_git::UserGit, user_remote::Transfer, worktrees,
};
use cate_model::{Document, WorktreeId};
use cate_protocol::{RpcError, RpcErrorCode, file_rpc::FilePath};
use serde::Deserialize;
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

const CONTEXT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CONTEXT_BYTES: usize = 64 * 1024;

/// What GitHub says of the pull request.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Context {
    head_ref_name: String,
    base_ref_oid: String,
}

impl Context {
    fn parse(printed: &[u8]) -> Option<Self> {
        serde_json::from_slice(printed).ok().filter(|found: &Self| {
            !found.head_ref_name.is_empty()
                && matches!(found.base_ref_oid.len(), 40 | 64)
                && found
                    .base_ref_oid
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
    }
}

pub(super) async fn open(
    trust: &crate::TrustHandle,
    document: &crate::DocumentHandle,
    git: user_git::HostedGit,
    github: Option<GitHubCli>,
    credential: Option<Arc<GitHubCredential>>,
    request: rpc::InspectPullRequestRequest,
) -> Result<rpc::OpenedPullRequest, RpcError> {
    let number = request.number;
    let interruption = status::Interruption::default();
    let cancelled = interruption.flag();
    let (user_git, gh) = (git.clone(), github.clone());
    let context = trust
        .read_repository(move |root| {
            let git = user_git
                .as_deref()
                .ok_or_else(worktrees::discard::needs_git)?;
            context(
                root,
                git,
                gh.as_ref(),
                credential.as_deref(),
                &request,
                &cancelled,
            )
        })
        .await?;

    let worktree = match existing(trust, document, number).await? {
        Some(worktree) => worktree,
        None => {
            let request = rpc::StartWorktreeRequest {
                name: context.head_ref_name,
                from: rpc::WorktreeBase::PullRequest(number),
            };
            trust
                .start_worktree(document, request, git, github)
                .await?
                .worktree
        }
    };
    let record = recorded(&snapshot(document).await?, &worktree).ok_or_else(gone)?;
    let selection = rpc::WorktreeRepositorySelection {
        registration: worktree.registration.clone(),
        observation: worktree.observation.clone().ok_or_else(gone)?,
    };
    let cancelled = interruption.flag();
    let changes = trust
        .read_worktree_repository(selection, move |read, _| {
            let target = read.repo.head_id().map_err(|_| unverifiable())?.to_string();
            let request = rpc::BranchComparisonRequest {
                base: context.base_ref_oid,
                target,
            };
            branches::compare_opened(read, request, &cancelled)
        })
        .await?;
    Ok(rpc::OpenedPullRequest {
        record,
        worktree,
        changes,
    })
}

/// Asks `gh` about the pull request and fetches the commit it is based on.
fn context(
    root: &Path,
    git: &UserGit,
    github: Option<&GitHubCli>,
    credential: Option<&GitHubCredential>,
    request: &rpc::InspectPullRequestRequest,
    cancelled: &AtomicBool,
) -> Result<Context, RpcError> {
    let (repository, number) = (&request.repository, request.number);
    let origin = remotes::read(root)?
        .into_iter()
        .find(|remote| matches!(&remote.name, FilePath::Utf8(name) if name == "origin"))
        .and_then(|remote| remote.github);
    if number == 0 || !origin.is_some_and(|origin| origin.eq_ignore_ascii_case(repository)) {
        return Err(error(
            RpcErrorCode::Conflict,
            "The workspace's origin remote does not point to this pull request's GitHub repository.",
        ));
    }
    let github = github.ok_or_else(worktrees::start::needs_gh)?;
    let deadline = Instant::now() + CONTEXT_TIMEOUT;
    let command = github.command_in(
        root,
        &[
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            repository,
            "--json",
            "headRefName,baseRefOid",
        ],
    );
    let refusal = format!("GitHub CLI could not read pull request #{number}.");
    let command = git.admitted(command);
    let printed = UserGit::output(command, MAX_CONTEXT_BYTES, deadline, cancelled, &refusal)?;
    let context = Context::parse(&printed).ok_or_else(|| {
        error(
            RpcErrorCode::Conflict,
            "GitHub returned invalid pull request details",
        )
    })?;
    Transfer {
        git,
        credential,
        patience: deadline.into(),
        cancelled,
    }
    .fetch_commit(root, "origin", &context.base_ref_oid)?;
    let read = RepositoryRead::open(root)?.ok_or_else(unverifiable)?;
    commit_id(&read.repo, &context.base_ref_oid)?;
    Ok(context)
}

/// The ready worktree that already checks the pull request out.
async fn existing(
    trust: &crate::TrustHandle,
    document: &crate::DocumentHandle,
    number: u32,
) -> Result<Option<rpc::LinkedWorktree>, RpcError> {
    let document = snapshot(document).await?;
    let inventory = trust.repository_worktrees().await?;
    Ok(inventory.linked.into_iter().find(|linked| {
        linked.observation.is_some()
            && recorded(&document, linked).and_then(|id| document.worktrees.get(&id)?.pr_number)
                == Some(number)
    }))
}

async fn snapshot(document: &crate::DocumentHandle) -> Result<Document, RpcError> {
    let snapshot = document.snapshot().await.map_err(|_| gone())?;
    Ok(snapshot.document.clone())
}

/// The document record of a ready checkout.
pub(super) fn recorded(document: &Document, linked: &rpc::LinkedWorktree) -> Option<WorktreeId> {
    let rpc::LinkedCheckout::Ready { path } = &linked.checkout else {
        return None;
    };
    let path = crate::workspace::native_path(path.clone()).ok()?;
    document
        .worktrees
        .iter()
        .find(|(_, record)| Path::new(&record.path) == path)
        .map(|(id, _)| id.clone())
}

pub(super) fn gone() -> RpcError {
    error(
        RpcErrorCode::Gone,
        "The new worktree is not in this workspace.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_pull_request_details_are_used() {
        let base = "a".repeat(40);
        let printed = |branch: &str, base: &str| {
            Context::parse(
                format!(r#"{{"headRefName":"{branch}","baseRefOid":"{base}"}}"#).as_bytes(),
            )
        };
        assert_eq!(printed("fix/it", &base).unwrap().base_ref_oid, base);
        assert_eq!(printed("", &base), None);
        assert_eq!(printed("fix/it", "main"), None);
        assert_eq!(printed("fix/it", &"-".repeat(40)), None);
        assert_eq!(Context::parse(b"{}"), None);
    }
}
