//! What the worktree menu shows of every ready checkout, and starting over:
//! records without a checkout, and a folder without a repository.

use super::{
    super::user_git::{HostedGit, UserGit},
    discard, error, inventory, list, read_selected,
};
use crate::repository::{RepositoryRead, branch_mutation::read_head, common_git_dir, upstream};
use cate_model::{Document, WorktreeId, WorktreeStatus};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        LinkedCheckout, WorktreePullRequestReport, WorktreeReport, WorktreeReports,
        WorktreeRepositorySelection,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const CHANGE_TIMEOUT: Duration = Duration::from_secs(25);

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

/// The Ready records whose checkout Git does not list. None are named while one
/// registration cannot be verified, since it may belong to any of them.
pub(crate) fn missing(root: &Path, document: &Document) -> Result<BTreeSet<WorktreeId>, RpcError> {
    let inventory = inventory(root)?;
    let mut listed = vec![root.to_owned()];
    // The main checkout of a workspace that is itself a linked one.
    if let Ok(Some(common)) = common_git_dir(root) {
        listed.extend(common.parent().map(Path::to_owned));
    }
    for linked in inventory.linked {
        let (LinkedCheckout::Ready { path } | LinkedCheckout::Missing { path }) = linked.checkout
        else {
            return Ok(BTreeSet::new());
        };
        listed.extend(crate::workspace::native_path(path).ok());
    }
    if !inventory.repository_present {
        return Ok(BTreeSet::new());
    }
    let unlisted = |path: &str| {
        let path = PathBuf::from(path);
        !listed.contains(&path)
            && path
                .canonicalize()
                .map_or(true, |actual| !listed.contains(&actual))
    };
    Ok(document
        .worktrees
        .iter()
        .filter(|(_, record)| record.status == WorktreeStatus::Ready && unlisted(&record.path))
        .map(|(id, _)| id.clone())
        .collect())
}

/// `git worktree prune`.
pub(crate) fn prune(root: &Path, git: &HostedGit) -> Result<(), RpcError> {
    let hosted = git.as_deref().ok_or_else(discard::needs_git)?;
    let read = RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    let mut command = hosted.command(&read);
    command.args(["worktree", "prune"]);
    UserGit::mutate(
        command,
        Instant::now() + CHANGE_TIMEOUT,
        &AtomicBool::new(false),
    )?
    .map_err(|failed| failed.everything("Git could not clean up its worktrees."))
}

/// `git init` in a folder without a repository of its own.
pub(crate) fn initialize(root: &Path, git: &HostedGit) -> Result<(), RpcError> {
    let hosted = git.as_deref().ok_or_else(discard::needs_git)?;
    if inventory(root)?.repository_present {
        return Ok(());
    }
    let mut command = hosted.command_in(root);
    command.arg("init");
    UserGit::mutate(
        command,
        Instant::now() + CHANGE_TIMEOUT,
        &AtomicBool::new(false),
    )?
    .map_err(|failed| failed.everything("Git could not create a repository here."))
}

/// The status of the primary and every linked checkout. One that Git cannot
/// read is left out.
pub(crate) fn summaries(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    cancelled: &AtomicBool,
) -> Result<WorktreeReports, RpcError> {
    if git.is_none() {
        return Err(discard::needs_git());
    }
    let Some(read) = RepositoryRead::open_with(root, git.clone())? else {
        return Ok(WorktreeReports {
            repository_present: false,
            checkouts: Vec::new(),
        });
    };
    let mut reports = Vec::new();
    if let Ok(summary) = discard::summary(&read, &[], cancelled) {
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
            discard::summary(read, &[], cancelled)
        });
        if let Ok(summary) = summary {
            reports.push(WorktreeReport {
                path: Some(path),
                summary,
            });
        }
    }
    Ok(WorktreeReports {
        repository_present: true,
        checkouts: reports,
    })
}

/// A checkout, its short branch and its commit.
pub(crate) struct Displayed {
    pub(crate) path: FilePath,
    pub(crate) branch: Option<String>,
    head: String,
}

impl Displayed {
    fn read(path: FilePath, read: &RepositoryRead<'_>) -> Result<Self, RpcError> {
        let (head, branch) = read_head(read)?;
        let branch = match branch {
            Some(FilePath::Utf8(name)) => name.strip_prefix("refs/heads/").map(str::to_owned),
            _ => None,
        };
        Ok(Self {
            path,
            branch,
            head: head.map_or_else(String::new, |head| head.to_string()),
        })
    }
}

/// The checkouts whose work can have a pull request: every linked one, and the
/// primary while it is not on the branch new work starts from.
pub(crate) fn branches(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
) -> Result<Vec<Displayed>, RpcError> {
    let linked = ready(root, storage)?
        .into_iter()
        .filter_map(|(path, selection)| {
            read_selected(root, storage, &selection, |read, _| {
                Displayed::read(path, read)
            })
            .ok()
        });
    Ok(primary_off_base(root, git)
        .into_iter()
        .chain(linked)
        .collect())
}

fn primary_off_base(root: &Path, git: &HostedGit) -> Option<Displayed> {
    let hosted = git.as_deref()?;
    let read = RepositoryRead::open_with(root, git.clone()).ok()??;
    let patience = (Instant::now() + CHANGE_TIMEOUT).into();
    let base = upstream::default_base(hosted, &read, &patience, &AtomicBool::new(false)).ok()??;
    let base = base.to_str()?;
    let base = base
        .strip_prefix("refs/remotes/origin/")
        .or_else(|| base.strip_prefix("refs/heads/"))?;
    let shown = Displayed::read(FilePath::Utf8(root.to_str()?.to_owned()), &read).ok()?;
    (shown.branch.as_deref()? != base).then_some(shown)
}

/// Adds how many commits each checkout has past the last one of its pull
/// request in `heads`. Git counts none past a commit it does not have.
pub(crate) fn count_past(
    root: &Path,
    git: HostedGit,
    checkouts: &[Displayed],
    heads: &BTreeMap<FilePath, String>,
    report: &mut WorktreePullRequestReport,
    cancelled: &AtomicBool,
) {
    let Some(hosted) = git.as_deref() else {
        return;
    };
    let Ok(Some(read)) = RepositoryRead::open_with(root, git.clone()) else {
        return;
    };
    let deadline = Instant::now() + CHANGE_TIMEOUT;
    let object = |name: &str| {
        matches!(name.len(), 40 | 64) && name.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    for pull in &mut report.found {
        let checkout = checkouts.iter().find(|checkout| checkout.path == pull.path);
        let (Some(head), Some(checkout)) = (heads.get(&pull.path), checkout) else {
            continue;
        };
        if !object(head) || !object(&checkout.head) {
            continue;
        }
        let mut command = hosted.command(&read);
        command
            .args(["rev-list", "--count"])
            .arg(format!("{head}..{}", checkout.head));
        pull.ahead = UserGit::output(command, 64, deadline, cancelled, "")
            .ok()
            .and_then(|count| std::str::from_utf8(&count).ok()?.trim().parse().ok());
    }
}
