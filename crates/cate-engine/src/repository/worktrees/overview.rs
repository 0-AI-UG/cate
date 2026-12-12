//! What the worktree menu shows of every ready checkout.

use super::{super::user_git::HostedGit, discard, list, read_selected};
use crate::repository::{RepositoryRead, branch_mutation::read_head};
use cate_protocol::{
    RpcError,
    file_rpc::FilePath,
    repository_rpc::{LinkedCheckout, WorktreeReport, WorktreeRepositorySelection},
};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// The linked checkouts that are there, by path.
fn ready(
    root: &Path,
    storage: &Path,
) -> Result<Vec<(FilePath, WorktreeRepositorySelection)>, RpcError> {
    let linked = list(root, storage)?.linked.into_iter();
    Ok(linked
        .filter_map(|linked| match linked.checkout {
            LinkedCheckout::Ready { path } => Some((
                path,
                WorktreeRepositorySelection {
                    registration: linked.registration,
                    observation: linked.observation?,
                },
            )),
            _ => None,
        })
        .collect())
}

/// The status of the primary and every linked checkout. One that Git cannot
/// read is left out.
pub(crate) fn summaries(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    cancelled: &AtomicBool,
) -> Result<Vec<WorktreeReport>, RpcError> {
    if git.is_none() {
        return Err(discard::needs_git());
    }
    let mut reports = Vec::new();
    if let Some(read) = RepositoryRead::open_with(root, git.clone())?
        && let Ok(summary) = discard::summary(&read, cancelled)
    {
        reports.push(WorktreeReport {
            path: None,
            summary,
        });
    }
    for (path, selection) in ready(root, storage)? {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let summary = read_selected(root, storage, &selection, |read, _| {
            read.git = git.clone();
            discard::summary(read, cancelled)
        });
        if let Ok(summary) = summary {
            reports.push(WorktreeReport {
                path: Some(path),
                summary,
            });
        }
    }
    Ok(reports)
}

/// The linked checkouts and the branches they are on.
pub(crate) fn branches(
    root: &Path,
    storage: &Path,
) -> Result<Vec<(FilePath, Option<String>)>, RpcError> {
    Ok(ready(root, storage)?
        .into_iter()
        .filter_map(|(path, selection)| {
            let branch =
                read_selected(root, storage, &selection, |read, _| Ok(read_head(read)?.1)).ok()?;
            let branch = match branch {
                Some(FilePath::Utf8(name)) => name.strip_prefix("refs/heads/").map(str::to_owned),
                _ => None,
            };
            Some((path, branch))
        })
        .collect())
}
