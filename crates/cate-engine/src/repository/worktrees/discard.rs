//! Discarding a worktree: the user's Git removes the checkout and deletes its
//! branch (legacy `removeWorktree`). What the person saw before they agreed
//! comes with the request; a checkout that has more to lose since is kept.

use super::*;
use crate::repository::{
    MAX_GIT_METADATA_BYTES,
    upstream::{self, Upstream},
    user_git::{HostedGit, UserGit, ahead_behind},
};
use cate_model::{Discard, Document, Operation, PanelId, PanelKind, WorktreeId};
use cate_protocol::repository_rpc::{
    BaseStanding, CheckoutSummary, DiscardWorktreeRequest, DiscardedWorktree,
};
use std::{
    ffi::{OsStr, OsString},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const SUMMARY_TIMEOUT: Duration = Duration::from_secs(10);
const REMOVAL_TIMEOUT: Duration = Duration::from_secs(100);
const BRANCHES: &[u8] = b"refs/heads/";

fn changed() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "This worktree has changed since you were asked. Nothing was removed.",
    )
}

pub(crate) fn needs_git() -> RpcError {
    error(
        RpcErrorCode::Gone,
        "This needs Git on your login shell's PATH.",
    )
}

/// The summary of `read`'s checkout by its own Git. The branches `discarding`
/// go together with it.
pub(crate) fn summary(
    read: &RepositoryRead<'_>,
    discarding: &[FilePath],
    cancelled: &AtomicBool,
) -> Result<CheckoutSummary, RpcError> {
    let git = read.git.as_deref().ok_or_else(needs_git)?;
    let deadline = Instant::now() + SUMMARY_TIMEOUT;
    let output = |arguments: &[&OsStr]| {
        let mut command = git.command(read);
        command.args(arguments);
        UserGit::output(
            command,
            MAX_GIT_METADATA_BYTES as usize,
            deadline,
            cancelled,
            "Git could not read the status of this checkout.",
        )
    };
    let status = output(
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ]
        .map(OsStr::new),
    )?;
    let mut summary = read_status(&status).ok_or_else(unverifiable)?;
    let branch = short_branch(&summary)?;
    let patience = deadline.into();
    let upstream = match &branch {
        Some(name) => Upstream::of(git, read, name, &patience, cancelled)?,
        None => None,
    };
    summary.upstream = upstream.and_then(|upstream| upstream.tracking);
    if summary.upstream.is_none() {
        // Git also counts against a branch this one only started from.
        (summary.ahead, summary.behind) = (0, 0);
    }
    if summary.head.is_none() {
        return Ok(summary);
    }
    let count = |arguments: &[&OsStr]| -> Result<Vec<u32>, RpcError> {
        std::str::from_utf8(&output(arguments)?)
            .ok()
            .and_then(|counts| {
                counts
                    .split_whitespace()
                    .map(|count| count.parse().ok())
                    .collect()
            })
            .ok_or_else(unverifiable)
    };
    let one = |arguments: &[&OsStr]| match count(arguments)?.as_slice() {
        [count] => Ok(*count),
        _ => Err(unverifiable()),
    };
    summary.unpublished =
        one(&["rev-list", "--count", "HEAD", "--not", "--remotes"].map(OsStr::new))?;
    let mut arguments: Vec<OsString> = ["rev-list", "--count", "HEAD", "--not"]
        .map(OsString::from)
        .into();
    let together = discarding
        .iter()
        .map(short_name)
        .collect::<Result<Vec<_>, _>>()?;
    arguments.extend(branch.into_iter().chain(together).map(|name| {
        let mut exclude = OsString::from("--exclude=");
        exclude.push(name);
        exclude
    }));
    arguments.extend(["--branches", "--remotes", "--tags"].map(OsString::from));
    let arguments: Vec<_> = arguments.iter().map(OsString::as_os_str).collect();
    summary.unshared = one(&arguments)?;
    if let Some(base) = upstream::default_base(git, read, &patience, cancelled)? {
        let mut range = base.clone();
        range.push("...HEAD");
        let arguments = ["rev-list", "--left-right", "--count"].map(OsStr::new);
        let counts = count(&[arguments.as_slice(), &[range.as_os_str()]].concat())?;
        let [behind, ahead] = counts[..] else {
            return Err(unverifiable());
        };
        summary.base = Some(BaseStanding {
            name: native(&base).ok_or_else(unverifiable)?,
            ahead,
            behind,
        });
    }
    Ok(summary)
}

/// Reads `git status --porcelain=v2 --branch -z --no-renames`.
fn read_status(status: &[u8]) -> Option<CheckoutSummary> {
    let mut summary = CheckoutSummary::default();
    for row in status
        .split(|byte| *byte == 0)
        .filter(|row| !row.is_empty())
    {
        if let Some(oid) = row.strip_prefix(b"# branch.oid ") {
            summary.head = match oid {
                b"(initial)" => None,
                oid => Some(std::str::from_utf8(oid).ok()?.to_owned()),
            };
        } else if let Some(name) = row.strip_prefix(b"# branch.head ") {
            summary.branch = match name {
                b"(detached)" => None,
                name => Some(native(OsStr::from_bytes(&[BRANCHES, name].concat()))?),
            };
        } else if row.starts_with(b"# branch.ab ") {
            (summary.ahead, summary.behind) = ahead_behind(row)?;
        } else {
            match row {
                [b'1', b' ', index, working, ..] => {
                    summary.staged += u32::from(*index != b'.');
                    summary.unstaged += u32::from(*working != b'.');
                }
                [b'u', ..] => summary.unstaged += 1,
                [b'?', ..] => summary.untracked += 1,
                _ => {}
            }
        }
    }
    Some(summary)
}

/// The branch `git branch` would name.
fn short_branch(summary: &CheckoutSummary) -> Result<Option<OsString>, RpcError> {
    summary.branch.as_ref().map(short_name).transpose()
}

fn short_name(branch: &FilePath) -> Result<OsString, RpcError> {
    let path = crate::workspace::native_path(branch.clone()).map_err(|_| unverifiable())?;
    path.as_os_str()
        .as_bytes()
        .strip_prefix(BRANCHES)
        .map(|name| OsStr::from_bytes(name).to_owned())
        .ok_or_else(unverifiable)
}

/// A removal carries what the person was asked about, never a permission to
/// lose whatever is there.
pub(crate) fn answers_only(discard: &BTreeMap<PanelId, Discard>) -> Result<(), RpcError> {
    if discard.values().any(|answer| *answer == Discard::Anything) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "Removing a worktree needs the answer given for each panel",
        ));
    }
    Ok(())
}

/// The edits that take every panel but `kept` off worktree `id`: closed with
/// `close`, else moved to the primary checkout. A terminal's session and an editor's unsaved
/// edits belong to the checkout, so those panels start again.
pub(crate) fn panel_operations(
    document: &Document,
    id: &WorktreeId,
    close: bool,
    kept: &BTreeSet<PanelId>,
) -> (Vec<Operation>, BTreeSet<PanelId>) {
    let bound = || {
        document
            .panels
            .iter()
            .filter(|(name, panel)| panel.worktree.as_ref() == Some(id) && !kept.contains(*name))
    };
    let starts_again = |kind| matches!(kind, PanelKind::Terminal | PanelKind::Editor);
    let operations = bound()
        .map(|(panel, record)| match record.kind {
            _ if close => Operation::RemovePanel { id: panel.clone() },
            kind if starts_again(kind) => Operation::ReplacePanel {
                id: panel.clone(),
                panel: cate_model::Panel {
                    worktree: None,
                    ..record.clone()
                },
            },
            _ => Operation::SetPanelWorktree {
                id: panel.clone(),
                worktree: None,
            },
        })
        .collect();
    let retired = bound()
        .filter(|(_, record)| close || starts_again(record.kind))
        .map(|(panel, _)| panel.clone())
        .collect();
    (operations, retired)
}

/// Where Git lists the checkout at `path`.
pub(super) fn listed(root: &Path, path: &Path) -> Result<Option<LinkedWorktree>, RpcError> {
    let expected = native(path.as_os_str());
    Ok(inventory(root)?
        .linked
        .into_iter()
        .find(|entry| match &entry.checkout {
            LinkedCheckout::Ready { path } | LinkedCheckout::Missing { path } => {
                Some(path) == expected.as_ref()
            }
            LinkedCheckout::Unverified => false,
        }))
}

/// Whether the lock is the one the runtime sets on a checkout it created, and
/// not the person's own.
fn locked_by_cate(primary: &RepositoryRead<'_>, linked: &LinkedWorktree, id: &WorktreeId) -> bool {
    let Some(token) = id.as_str().strip_prefix("managed-") else {
        return false;
    };
    let Ok(name) = crate::workspace::native_path(linked.registration.clone()) else {
        return false;
    };
    let admin = primary.layout.common.join("worktrees").join(name);
    ConfinedDirectory::open(&admin)
        .and_then(|admin| admin.read_unaliased(Path::new("locked"), 256))
        .is_ok_and(|reason| reason.trim_ascii_end() == format!("Cate worktree {token}").as_bytes())
}

pub(crate) fn discard(
    root: &Path,
    git: &HostedGit,
    request: &DiscardWorktreeRequest,
    document: &Document,
    cancelled: &AtomicBool,
) -> Result<DiscardedWorktree, RpcError> {
    let record = document
        .worktrees
        .get(&request.worktree)
        .ok_or_else(|| error(RpcErrorCode::Gone, "This worktree no longer exists."))?;
    let path = PathBuf::from(&record.path);
    if !path.is_absolute() || path == root || root.starts_with(&path) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "The main checkout cannot be removed",
        ));
    }
    let hosted = git.as_deref().ok_or_else(needs_git)?;
    let primary = RepositoryRead::open_with(root, git.clone())?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    let deadline = Instant::now() + REMOVAL_TIMEOUT;
    let run = |arguments: &[&OsStr]| {
        let mut command = hosted.command(&primary);
        command.args(arguments);
        UserGit::mutate(command, deadline, cancelled)
    };
    let prune = || run(&["worktree", "prune"].map(OsStr::new));

    let exists = real_directory(&path).map_err(|_| unverifiable())?.is_some();
    let registered = listed(root, &path)?
        .filter(|entry| !exists || matches!(entry.checkout, LinkedCheckout::Ready { .. }));
    let mut receipt = DiscardedWorktree::default();
    let mut branch = None;
    match &registered {
        Some(linked) if exists => {
            verified_identity(root, linked)?;
            let now = match git_layout(&path, true).ok().flatten() {
                Some(layout) => {
                    let read = RepositoryRead {
                        git: git.clone(),
                        ..RepositoryRead::open_layout(&path, layout)?
                    };
                    summary(&read, &[], cancelled).ok()
                }
                None => None,
            };
            if let Some(shown) = &request.shown
                && !now.as_ref().is_some_and(|now| shown.covers(now))
            {
                return Err(changed());
            }
            branch = now.as_ref().map(short_branch).transpose()?.flatten();
            if locked_by_cate(&primary, linked, &request.worktree) {
                let _ = run(&[
                    OsStr::new("worktree"),
                    OsStr::new("unlock"),
                    path.as_os_str(),
                ])?;
            }
            let mut arguments = vec![OsStr::new("worktree"), OsStr::new("remove")];
            if request.shown.as_ref().is_none_or(CheckoutSummary::dirty) {
                arguments.push(OsStr::new("--force"));
            }
            arguments.extend([OsStr::new("--"), path.as_os_str()]);
            if let Err(failed) = run(&arguments)? {
                // Git refuses a checkout that lost its link to the repository,
                // and reports files that appeared while it deleted the folder.
                // Both leave no registration behind.
                let _ = prune()?;
                if listed(root, &path)?.is_some() {
                    return Err(failed.everything("Git did not remove this worktree."));
                }
                receipt.folder_kept = path.exists();
            }
        }
        None if exists && request.shown.is_some() => return Err(changed()),
        _ => {
            let _ = prune()?;
            if listed(root, &path)?.is_some() {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "Git still lists this worktree. It may be locked.",
                ));
            }
            // A folder Git no longer knows can hold anything by now.
            receipt.folder_kept = exists;
        }
    }
    if let Some(branch) = branch {
        let arguments = [
            OsStr::new("branch"),
            OsStr::new("-D"),
            OsStr::new("--"),
            &branch,
        ];
        receipt.branch_error = match run(&arguments) {
            Ok(Ok(())) => None,
            Ok(Err(failed)) => Some(failed.everything("Git did not delete it.").message),
            Err(stopped) => Some(stopped.message),
        };
    }
    Ok(receipt)
}

/// Forget what the runtime recorded about the discarded worktree `id`.
pub(crate) fn retire(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    id: &WorktreeId,
    document: &Document,
    cancelled: &AtomicBool,
) -> Result<Option<PublishedWorktree>, RpcError> {
    let (mut store, mut state) = load(storage)?;
    let known = state.adopted.len();
    state.adopted.retain(|entry| {
        entry
            .provenance
            .as_ref()
            .and_then(|provenance| adoption_id(provenance).ok())
            .as_ref()
            != Some(id)
    });
    if state.adopted.len() != known {
        store.save(&state).map_err(|_| blocked())?;
    }
    if let Some(reference) = publication::retire(storage, id)?
        && let Some(git) = git.as_deref()
        && let Some(read) = RepositoryRead::open(root)?
    {
        let mut command = git.command(&read);
        command.args(["update-ref", "-d", &reference]);
        // A reference left behind keeps a few objects, nothing else.
        let _ = UserGit::mutate(command, Instant::now() + SUMMARY_TIMEOUT, cancelled);
    }
    Ok(document
        .worktrees
        .get(id)
        .map(|record| PublishedWorktree::retired(id.clone(), record.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_rows_become_counts() {
        let rows = [
            "# branch.oid 1111111111111111111111111111111111111111",
            "# branch.head topic/one",
            "# branch.upstream origin/topic/one",
            "# branch.ab +2 -3",
            "1 M. N... 100644 100644 100644 a b staged",
            "1 MM N... 100644 100644 100644 a b both",
            "1 .D N... 100644 100644 000000 a b deleted",
            "u UU N... 100644 100644 100644 100644 a b c conflicted",
            "? new file",
        ];
        let summary = read_status(rows.join("\0").as_bytes()).unwrap();
        assert_eq!(
            summary,
            CheckoutSummary {
                head: Some("1".repeat(40)),
                branch: Some(FilePath::Utf8("refs/heads/topic/one".into())),
                ahead: 2,
                behind: 3,
                staged: 2,
                unstaged: 3,
                untracked: 1,
                ..CheckoutSummary::default()
            }
        );
        let unborn = read_status(b"# branch.oid (initial)\0# branch.head (detached)\0").unwrap();
        assert_eq!(unborn, CheckoutSummary::default());
        assert!(!unborn.dirty() && summary.dirty());
    }

    #[test]
    fn a_shown_summary_covers_only_what_it_showed() {
        let shown = CheckoutSummary {
            head: Some("1".repeat(40)),
            unshared: 2,
            ..Default::default()
        };
        let with = |change: fn(&mut CheckoutSummary)| {
            let mut now = shown.clone();
            change(&mut now);
            now
        };
        assert!(shown.covers(&shown));
        assert!(shown.covers(&with(|now| now.unshared = 1)));
        assert!(!shown.covers(&with(|now| now.unshared = 3)));
        assert!(!shown.covers(&with(|now| now.untracked = 1)));
        assert!(!shown.covers(&with(|now| now.head = Some("2".repeat(40)))));
        let dirty = with(|now| now.staged = 1);
        assert!(dirty.covers(&with(|now| now.untracked = 4)));
    }
}
