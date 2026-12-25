use super::{
    RepositoryRead,
    comparison::commit_id,
    error,
    history::{read_shallow, shallow_commits},
    native, unverifiable,
};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        Branch, BranchComparisonRequest, BranchComparisonSelection, BranchInventory, MAX_BRANCHES,
    },
};
use gix::{
    ObjectId, Repository,
    objs::{Data, Find, Kind},
};
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::BTreeSet,
    ffi::OsStr,
    io,
    os::unix::ffi::OsStrExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_BRANCH_NAME_BYTES: usize = 384 * 1024;
const MAX_COMMIT_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_COMMIT_BYTES: u64 = 64 * MAX_COMMIT_BYTES;
const MAX_COMMIT_LOOKUPS: usize = 8192;
const MAX_COMMIT_PARENTS: usize = 64;

pub(super) fn read(root: &Path, cancelled: &AtomicBool) -> Result<BranchInventory, RpcError> {
    check_cancelled(cancelled)?;
    let opened = RepositoryRead::open(root)?;
    read_inventory(opened.as_ref(), cancelled)
}

pub(super) fn read_opened(
    opened: &RepositoryRead<'_>,
    cancelled: &AtomicBool,
) -> Result<BranchInventory, RpcError> {
    check_cancelled(cancelled)?;
    read_inventory(Some(opened), cancelled)
}

/// The branches with the newest commit first, as `git branch
/// --sort=-committerdate`. A repository with more than a reply holds loses its
/// oldest ones, never the current one.
fn read_inventory(
    opened: Option<&RepositoryRead<'_>>,
    cancelled: &AtomicBool,
) -> Result<BranchInventory, RpcError> {
    let mut result = BranchInventory {
        repository_present: opened.is_some(),
        current: None,
        head: None,
        branches: Vec::new(),
    };
    let Some(opened) = opened else {
        return Ok(result);
    };
    let repo = &opened.repo;
    (result.current, result.head) = checkout(repo)?;
    let references = repo.references().map_err(|_| unverifiable())?;
    let mut found = Vec::new();
    for (remote, refs) in [
        (false, references.local_branches()),
        (true, references.remote_branches()),
    ] {
        for branch in refs.map_err(|_| unverifiable())? {
            check_cancelled(cancelled)?;
            let branch = branch.map_err(|_| unverifiable())?;
            let Some(commit) = branch.try_id() else {
                // Symbolic aliases such as refs/remotes/origin/HEAD are not branch tips.
                continue;
            };
            let name = branch.name().as_bstr();
            let bytes = name.len();
            let name = native(OsStr::from_bytes(name.as_ref())).ok_or_else(branch_limit)?;
            let header = repo
                .find_header(commit.detach())
                .map_err(|_| unverifiable())?;
            if header.kind() != Kind::Commit {
                return Err(unverifiable());
            }
            let committed = if header.size() > MAX_COMMIT_BYTES {
                0
            } else {
                let commit = repo
                    .find_commit(commit.detach())
                    .map_err(|_| unverifiable())?;
                commit.time().map_or(0, |time| time.seconds)
            };
            let branch = Branch {
                name,
                commit: commit.to_string(),
                remote,
            };
            found.push((Reverse(committed), branch, bytes));
        }
    }
    found.sort_unstable_by(|(left, left_branch, _), (right, right_branch, _)| {
        (left, &left_branch.name).cmp(&(right, &right_branch.name))
    });
    let is_current = |branch: &Branch| result.current.as_ref() == Some(&branch.name);
    let current = found.iter().find(|(_, branch, _)| is_current(branch));
    let mut refs = MAX_BRANCHES - usize::from(current.is_some());
    let mut names = MAX_BRANCH_NAME_BYTES - current.map_or(0, |(_, _, bytes)| *bytes);
    found.retain(|(_, branch, bytes)| {
        if is_current(branch) {
            return true;
        }
        if refs == 0 || names < *bytes {
            refs = 0;
            return false;
        }
        refs -= 1;
        names -= bytes;
        true
    });
    result.branches = found.into_iter().map(|(_, branch, _)| branch).collect();
    opened.verify()?;
    check_cancelled(cancelled)?;
    if checkout(repo)? != (result.current.clone(), result.head.clone()) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git checkout changed during branch inventory",
        ));
    }
    Ok(result)
}

fn checkout(repo: &Repository) -> Result<(Option<FilePath>, Option<String>), RpcError> {
    let mut head = repo.head().map_err(|_| unverifiable())?;
    let name = head
        .referent_name()
        .map(|name| native(OsStr::from_bytes(name.as_bstr().as_ref())).ok_or_else(branch_limit))
        .transpose()?;
    let commit = if head.is_unborn() {
        None
    } else {
        Some(
            head.peel_to_commit()
                .map_err(|_| unverifiable())?
                .id
                .to_string(),
        )
    };
    Ok((name, commit))
}

pub(super) fn compare(
    root: &Path,
    request: BranchComparisonRequest,
    cancelled: &AtomicBool,
) -> Result<BranchComparisonSelection, RpcError> {
    check_cancelled(cancelled)?;
    let opened = RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    compare_opened(&opened, request, cancelled)
}

pub(super) fn compare_opened(
    opened: &RepositoryRead<'_>,
    request: BranchComparisonRequest,
    cancelled: &AtomicBool,
) -> Result<BranchComparisonSelection, RpcError> {
    check_cancelled(cancelled)?;
    let repo = &opened.repo;
    let base = commit_id(repo, &request.base)?;
    let target = commit_id(repo, &request.target)?;
    let boundary = read_shallow(opened)?;
    let commits = BoundedCommits {
        repo,
        cancelled,
        shallow: shallow_commits(repo, &boundary)?,
        remaining_lookups: Cell::new(MAX_COMMIT_LOOKUPS),
        remaining_bytes: Cell::new(MAX_TOTAL_COMMIT_BYTES),
        failure: Cell::new(None),
    };
    let mut graph = gix::revwalk::Graph::new(&commits, None);
    let selection = gix::revision::plumbing::merge_base(base, &[target], &mut graph);
    if let Some(failure) = commits.failure.take() {
        return Err(failure);
    }
    let selection = selection.map_err(|_| unverifiable())?;
    opened.verify()?;
    check_cancelled(cancelled)?;
    if read_shallow(opened)? != boundary {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git shallow boundary changed during branch comparison",
        ));
    }
    let selection = selection.ok_or_else(|| {
        error(
            RpcErrorCode::Gone,
            "selected commits have no common ancestor in available Git history",
        )
    })?;
    Ok(BranchComparisonSelection {
        old: selection.first().to_string(),
        new: target.to_string(),
    })
}

struct BoundedCommits<'a> {
    repo: &'a Repository,
    cancelled: &'a AtomicBool,
    shallow: BTreeSet<ObjectId>,
    remaining_lookups: Cell<usize>,
    remaining_bytes: Cell<u64>,
    failure: Cell<Option<RpcError>>,
}

impl BoundedCommits<'_> {
    fn load(&self, id: ObjectId, buffer: &mut Vec<u8>) -> Result<(), RpcError> {
        check_cancelled(self.cancelled)?;
        self.remaining_lookups.set(
            self.remaining_lookups
                .get()
                .checked_sub(1)
                .ok_or_else(comparison_limit)?,
        );
        let header = self.repo.find_header(id).map_err(|_| unverifiable())?;
        if header.kind() != Kind::Commit {
            return Err(unverifiable());
        }
        if header.size() > MAX_COMMIT_BYTES {
            return Err(comparison_limit());
        }
        self.remaining_bytes.set(
            self.remaining_bytes
                .get()
                .checked_sub(header.size())
                .ok_or_else(comparison_limit)?,
        );
        let commit = self.repo.find_commit(id).map_err(|_| unverifiable())?;
        if commit.data.len() as u64 != header.size() {
            return Err(unverifiable());
        }
        if commit.parent_ids().take(MAX_COMMIT_PARENTS + 1).count() > MAX_COMMIT_PARENTS {
            return Err(comparison_limit());
        }
        buffer.clear();
        if self.shallow.contains(&id) {
            // The graph sees a shallow boundary commit as a root even if its parents exist on disk.
            let tree_end = commit
                .data
                .iter()
                .position(|&byte| byte == b'\n')
                .ok_or_else(unverifiable)?
                + 1;
            let (tree, headers) = commit.data.split_at(tree_end);
            let parent_bytes = headers
                .split_inclusive(|&byte| byte == b'\n')
                .take_while(|line| line.starts_with(b"parent "))
                .map(<[u8]>::len)
                .sum::<usize>();
            buffer.extend_from_slice(tree);
            buffer.extend_from_slice(&headers[parent_bytes..]);
        } else {
            buffer.extend_from_slice(&commit.data);
        }
        Ok(())
    }
}

impl Find for BoundedCommits<'_> {
    fn try_find<'a>(
        &self,
        id: &gix::oid,
        buffer: &'a mut Vec<u8>,
    ) -> gix::Result<Option<Data<'a>>> {
        match self.load(id.to_owned(), buffer) {
            Ok(()) => Ok(Some(Data::new(
                buffer,
                Kind::Commit,
                self.repo.object_hash(),
            ))),
            Err(failure) => {
                self.failure.set(Some(failure));
                Err(gix::Error::from_error(io::Error::other(
                    "bounded Git ancestry lookup failed",
                )))
            }
        }
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(
            RpcErrorCode::Cancelled,
            "Git branch read was cancelled",
        ))
    } else {
        Ok(())
    }
}

fn branch_limit() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git branch inventory exceeds its size limit",
    )
}

fn comparison_limit() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git branch comparison exceeds its history limit",
    )
}
