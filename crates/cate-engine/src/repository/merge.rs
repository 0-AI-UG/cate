use super::{
    GitIdentity, MAX_GIT_METADATA_BYTES, MAX_GIT_METADATA_DEPTH, MAX_GIT_METADATA_ENTRIES,
    RepositoryRead,
    branch_mutation::{
        GIT_MUTATION_TIMEOUT, check_ready, read_head, run_git_mutation_command,
        run_git_mutation_status, safe_reference, verify_branch_tip, verify_exact_path,
        verify_result,
    },
    comparison::commit_id,
    error, metadata_limit, native,
    pull::{isolated_merge_command, merge_configs, verify_head, verify_merge_metadata},
    real_directory, status, unverifiable,
    user_git::{Failed, HostedGit, Patience, UserGit},
    worktrees::{SelectedIndexCheckout, merge_checkout_paths},
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        Branch, ChangeKind, MergeWorktreeRequest, UpdateWorktreeOutcome, UpdateWorktreeRequest,
    },
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

const LOCAL_PREFIX: &[u8] = b"refs/heads/";
const REMOTE_PREFIX: &[u8] = b"refs/remotes/";

/// How long taking back a stopped merge may last, after the merge itself.
const ABORT_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn merge_worktree(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: MergeWorktreeRequest,
    git_identity: &GitIdentity,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let invalid = || {
        error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree merge request",
        )
    };
    if !request.valid() {
        return Err(invalid());
    }
    let patience = Patience::new(git.as_deref(), GIT_MUTATION_TIMEOUT);
    let deadline = patience.deadline;
    check_ready(deadline, cancelled)?;
    let source = local_reference(&request.source.name)?;
    let destination = local_reference(&request.destination.name)?;
    if source == destination {
        return Err(invalid());
    }
    let selected = SelectedIndexCheckout::open(root, storage, &request.source_checkout)?;
    let source_read = selected.repository()?;
    let workspace = RepositoryRead::open_with(root, git.clone())?.ok_or_else(gone)?;
    if git.is_none() && workspace.layout.admin != workspace.layout.common {
        return Err(error(
            RpcErrorCode::Conflict,
            "Open the primary checkout before merging a worktree into it",
        ));
    }
    let to = String::from_utf8_lossy(&destination.as_os_str().as_bytes()[LOCAL_PREFIX.len()..])
        .into_owned();
    let place = match git {
        Some(git) => holder(git, &workspace, &destination, &patience, cancelled)?,
        None => Some(root.to_owned()),
    };
    if place.is_none() && !request.switch {
        return Err(error(
            RpcErrorCode::Conflict,
            &format!("No checkout is on {to} any more. Nothing was merged."),
        ));
    }
    let switches = place.is_none();
    let place = place.unwrap_or_else(|| root.to_owned());
    let open = || RepositoryRead::open_with(&place, git.clone())?.ok_or_else(gone);
    let primary = open()?;
    if primary.layout.common != workspace.layout.common
        || primary.layout.common_identity != workspace.layout.common_identity
    {
        return Err(unverifiable());
    }
    let dirty = if switches {
        format!("Commit or stash changes in the main checkout before it switches to {to}.")
    } else {
        format!("Commit or stash changes in {to} before merging into it.")
    };
    let expected = commit_id(&primary.repo, &request.destination.commit)?;
    let target = commit_id(&source_read.repo, &request.source.commit)?;
    let destination_short = &destination.as_os_str().as_bytes()[LOCAL_PREFIX.len()..];
    let verify = |read: &RepositoryRead<'_>,
                  preview_tree: Option<gix::ObjectId>,
                  on_destination: bool|
     -> Result<(), RpcError> {
        check_ready(deadline, cancelled)?;
        if read.layout != primary.layout {
            return Err(unverifiable());
        }
        selected.verify()?;
        source_read.verify()?;
        read.verify()?;
        verify_no_operation(&source_read)?;
        verify_no_operation(read)?;
        if git.is_none() {
            let _ = merge_configs(read, destination_short)?;
        }
        verify_merge_metadata(read, &destination)?;
        let checkouts = merge_checkout_paths(root, storage, read.root)?;
        if let Ok(source_path) = source_read.root.strip_prefix(read.root)
            && !checkouts.contains_key(source_path)
        {
            return Err(unverifiable());
        }
        // The workspace's own folder is not listed among the linked ones.
        let inside = root
            .strip_prefix(read.root)
            .ok()
            .filter(|inside| !inside.as_os_str().is_empty());
        verify_clean_checkout(read, &checkouts, cancelled, &dirty)?;
        verify_checkout_trees(
            read,
            // The merge only adds paths below a folder one of them has.
            std::iter::once(expected).chain(git.is_some().then_some(target)),
            preview_tree,
            checkouts.keys().map(PathBuf::as_path).chain(inside),
        )?;
        verify_attached_tip(&source_read, &request.source, &source, target)?;
        if on_destination {
            verify_attached_tip(read, &request.destination, &destination, expected)?;
        }
        Ok(())
    };
    if switches && let Some(git) = git {
        verify(&primary, None, false)?;
        let short = Path::new(OsStr::from_bytes(destination_short));
        switch_to(git, &primary, short, expected, &patience, cancelled)?;
    }
    let primary = open()?;
    verify(&primary, None, true)?;
    if let Some(git) = git {
        let merge = Merge { expected, target };
        let Err(ended) = merge.run(git, &primary, &source, patience, cancelled)? else {
            let branch = Some(&request.destination.name);
            return verify_result(&place, storage, None, &primary.layout, branch);
        };
        return Err(merge.take_back(git, &place, &to, &ended)?);
    }
    let source_commit = format!("{target}^{{commit}}");
    let (preview_tree, conflicts) =
        preview_merge(&primary, expected, &source_commit, deadline, cancelled)?;
    if conflicts {
        return Err(error(
            RpcErrorCode::Conflict,
            "The branches have conflicting changes. The primary checkout was left unchanged.",
        ));
    }

    let fresh = RepositoryRead::open(root)?.ok_or_else(unverifiable)?;
    verify(&fresh, Some(preview_tree), true)?;
    run_git_mutation_command(
        merge_commit_command(&fresh, git_identity, &source_commit)?,
        deadline,
        cancelled,
        "Git could not complete the merge. Check the primary checkout and Git state before retrying.",
    )
}

fn gone() -> RpcError {
    error(RpcErrorCode::Gone, "Git repository is unavailable")
}

/// The folder of the checkout that is on `branch`. Git allows a branch in one
/// checkout only.
fn holder(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    branch: &Path,
    patience: &Patience,
    cancelled: &AtomicBool,
) -> Result<Option<PathBuf>, RpcError> {
    let mut command = git.command(read);
    command
        .args(["for-each-ref", "--format=%(worktreepath)"])
        .arg(branch);
    let listed = UserGit::output(
        command,
        MAX_GIT_METADATA_BYTES as usize,
        patience.clone(),
        cancelled,
        "Git could not read its checkouts.",
    )?;
    let path = listed.strip_suffix(b"\n").unwrap_or(&listed);
    if path.is_empty() {
        return Ok(None);
    }
    let path = Path::new(OsStr::from_bytes(path));
    // One whose folder is gone still holds its branch.
    path.canonicalize().map(Some).map_err(|_| {
        error(
            RpcErrorCode::Conflict,
            &format!(
                "The checkout at {} is missing. Clean it up before merging into its branch.",
                path.display()
            ),
        )
    })
}

/// Switch the checkout to `branch`, which is at `expected` here or, when only
/// the remote has it, there.
fn switch_to(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    branch: &Path,
    expected: gix::ObjectId,
    patience: &Patience,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let local = Path::new("refs/heads").join(branch);
    let known = read
        .repo
        .try_find_reference(local.to_str().ok_or_else(invalid_request)?)
        .map_err(|_| unverifiable())?;
    if known.is_some() {
        verify_branch_tip(read, &local, false, expected)?;
    }
    let mut command = git.command(read);
    command.args(["switch", "--quiet"]).arg(branch);
    UserGit::mutate(command, patience.clone(), cancelled)?.map_err(|failed| {
        if read_head(read).is_ok_and(|(_, head)| head == native(local.as_os_str())) {
            failed.hook("The main checkout switched, nothing was merged")
        } else {
            failed.refusal("Git could not switch the main checkout.")
        }
    })
}

pub(super) fn update_worktree(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: UpdateWorktreeRequest,
    git_identity: &GitIdentity,
    cancelled: &AtomicBool,
) -> Result<UpdateWorktreeOutcome, RpcError> {
    let invalid = || {
        error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree update request",
        )
    };
    if !request.valid() {
        return Err(invalid());
    }
    let patience = Patience::new(git.as_deref(), GIT_MUTATION_TIMEOUT);
    let deadline = patience.deadline;
    check_ready(deadline, cancelled)?;
    let source = if request.base.remote {
        remote_reference(&request.base.name)?
    } else {
        local_reference(&request.base.name)?
    };
    let destination = local_reference(&request.linked.name)?;
    if source == destination {
        return Err(invalid());
    }
    let select = || {
        (request.checkout.as_ref())
            .map(|checkout| SelectedIndexCheckout::open(root, storage, checkout))
            .transpose()
    };
    let selected = select()?;
    let linked = match &selected {
        Some(selected) => selected.repository()?,
        None => RepositoryRead::open(root)?
            .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?,
    };
    let linked = RepositoryRead {
        git: git.clone(),
        ..linked
    };
    let primary = RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    if git.is_none() && (request.base.remote || primary.layout.admin != primary.layout.common) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Open the primary checkout before updating a worktree from it",
        ));
    }
    let expected = commit_id(&linked.repo, &request.linked.commit)?;
    let target = commit_id(&primary.repo, &request.base.commit)?;
    let destination_short = &destination.as_os_str().as_bytes()[LOCAL_PREFIX.len()..];
    let verify = |read: &RepositoryRead<'_>, preview: Option<(gix::ObjectId, bool)>| {
        check_ready(deadline, cancelled)?;
        if let Some(selected) = &selected {
            selected.verify()?;
        }
        primary.verify()?;
        read.verify()?;
        verify_no_operation(read)?;
        if git.is_none() {
            verify_no_operation(&primary)?;
            let _ = merge_configs(read, destination_short)?;
        }
        verify_merge_metadata(read, &destination)?;
        let checkouts = merge_checkout_paths(root, storage, read.root)?;
        // The primary is not listed as a linked registration. An adopted
        // checkout may enclose it, so also protect that subtree explicitly.
        // The main checkout is what takes it when none is selected.
        let primary_path = selected.as_ref().and(root.strip_prefix(read.root).ok());
        verify_clean_checkout(
            read,
            &checkouts,
            cancelled,
            match selected {
                Some(_) => "Commit or stash changes in the linked checkout before updating it",
                None => "Commit or stash changes in the main checkout before updating it",
            },
        )?;
        // With conflicts, native Git can retain incoming paths in its stages.
        let incoming =
            (git.is_some() || preview.is_some_and(|(_, conflicts)| conflicts)).then_some(target);
        verify_checkout_trees(
            read,
            std::iter::once(expected).chain(incoming),
            preview.map(|(tree, _)| tree),
            checkouts.keys().map(PathBuf::as_path).chain(primary_path),
        )?;
        verify_branch_tip(&primary, &source, request.base.remote, target)?;
        verify_attached_tip(read, &request.linked, &destination, expected)
    };
    verify(&linked, None)?;
    if let Some(git) = git {
        let merge = Merge { expected, target };
        let finished = |outcome| {
            let (checkout, branch) = (request.checkout.as_ref(), Some(&request.linked.name));
            verify_result(root, storage, checkout, &linked.layout, branch).map(|()| outcome)
        };
        let Err(ended) = merge.run(git, &linked, &source, patience, cancelled)? else {
            return finished(UpdateWorktreeOutcome::Updated);
        };
        // Conflicts change the folder's times. Open it again to look inside.
        let current = select()?;
        let current = match &current {
            Some(current) => current.repository()?,
            None => RepositoryRead::open(root)?.ok_or_else(unverifiable)?,
        };
        let left = merge.left(git, &current)?;
        return match (left, &ended) {
            (Some(Left::Conflicts { .. }), Ended::Refused(_)) => {
                finished(UpdateWorktreeOutcome::Conflicts)
            }
            (Some(Left::Conflicts { .. } | Left::Uncommitted), _) => Err(ended.because(
                "The merge was not committed. Commit it in the worktree, or abort it in a terminal there.",
            )),
            (Some(Left::Staged), _) => Err(ended.because(
                "The merge was not finished. Its changes are still staged in the worktree; git reset --merge in a terminal there removes them.",
            )),
            (Some(Left::Done), _) => Err(ended.because("The worktree was updated, but a hook then failed.")),
            (None, Ended::Refused(failed)) => {
                Err(failed.refusal("Git could not update the worktree."))
            }
            (None, Ended::Stopped(_)) => {
                Err(ended.because("The worktree was not updated. Check it in a terminal."))
            }
        };
    }
    let source_commit = format!("{target}^{{commit}}");
    let (preview_tree, conflicts) =
        preview_merge(&linked, expected, &source_commit, deadline, cancelled)?;
    let fresh = match &selected {
        Some(selected) => selected.repository()?,
        None => RepositoryRead::open(root)?.ok_or_else(unverifiable)?,
    };
    verify(&fresh, Some((preview_tree, conflicts)))?;
    let result = run_git_mutation_status(
        merge_commit_command(&fresh, git_identity, &source_commit)?,
        deadline,
        cancelled,
    )?;
    if result.success() {
        return Ok(UpdateWorktreeOutcome::Updated);
    }
    if conflicts && result.code() == Some(1) {
        // Native conflict publication can change the checkout directory ctime.
        // Reopen the verified registration and prove it still belongs to the
        // same checkout generation before inspecting the resulting state.
        let current = select()?;
        let read = match &current {
            Some(current) => current.repository()?,
            None => RepositoryRead::open(root)?.ok_or_else(unverifiable)?,
        };
        let same =
            current.as_ref().map(|c| c.fingerprint()) == selected.as_ref().map(|c| c.fingerprint());
        if same
            && read.layout == linked.layout
            && read.root == linked.root
            && verify_attached_tip(&read, &request.linked, &destination, expected).is_ok()
            && has_merge_conflicts(&read, expected, target)?
        {
            return Ok(UpdateWorktreeOutcome::Conflicts);
        }
    }
    Err(error(
        RpcErrorCode::Conflict,
        "Git could not complete the update. Check the linked checkout and Git state before retrying.",
    ))
}

/// A merge of `target` into a checkout at `expected` with the user's Git.
struct Merge {
    expected: gix::ObjectId,
    target: gix::ObjectId,
}

/// Why a merge did not finish.
enum Ended {
    Refused(Failed),
    /// The runtime stopped Git, for the reason given.
    Stopped(String),
}

impl Ended {
    /// `what` happened, and the first line a hook or Git wrote about it.
    fn because(&self, what: &str) -> RpcError {
        let line = match self {
            Self::Refused(failed) => failed
                .first_line()
                .filter(|line| !line.starts_with("Not committing merge")),
            Self::Stopped(reason) => Some(reason.clone()),
        };
        error(
            RpcErrorCode::Conflict,
            &match line {
                Some(line) => format!("{what} {line}"),
                None => what.to_owned(),
            },
        )
    }
}

/// What an unfinished merge left in its checkout.
enum Left {
    Conflicts {
        /// Whether Git can abort it. A squash merge cannot be.
        merging: bool,
    },
    /// A hook or signing kept Git from committing it.
    Uncommitted,
    /// Git was stopped before it recorded that it was merging.
    Staged,
    /// The finished merge. Only a hook after it did not finish.
    Done,
}

impl Merge {
    /// Merge `branch`, which is at `target`, as `git merge` does in a terminal.
    fn run(
        &self,
        git: &UserGit,
        read: &RepositoryRead<'_>,
        branch: &Path,
        patience: Patience,
        cancelled: &AtomicBool,
    ) -> Result<Result<(), Ended>, RpcError> {
        let full = branch.as_os_str();
        let raw = full.as_bytes();
        let short = raw.strip_prefix(LOCAL_PREFIX);
        let short = short.or_else(|| raw.strip_prefix(REMOTE_PREFIX));
        let short = OsStr::from_bytes(short.unwrap_or(raw));
        // Git names the branch in its message and conflict markers as given
        // here. A tag of the same name would win, so the full name must do then.
        let found = std::str::from_utf8(short.as_bytes())
            .ok()
            .and_then(|short| read.repo.try_find_reference(short).ok().flatten());
        let unique = found.is_some_and(|found| {
            found.name().as_bstr() == full.as_bytes()
                && found.try_id().is_some_and(|id| id.detach() == self.target)
        });
        let mut command = git.command(read);
        command
            .args(["merge", "--no-edit", "--"])
            .arg(if unique { short } else { full });
        // What is unfinished after this is from this merge, never the person's.
        verify_no_operation(read)?;
        match UserGit::mutate(command, patience, cancelled) {
            Ok(Ok(())) => Ok(Ok(())),
            Ok(Err(failed)) => Ok(Err(Ended::Refused(failed))),
            Err(cause) if cause.code == RpcErrorCode::DeadlineExceeded => {
                Ok(Err(Ended::Stopped(cause.message)))
            }
            Err(cause) => Err(cause),
        }
    }

    /// None when this merge neither finished nor left anything behind.
    fn left(&self, git: &UserGit, read: &RepositoryRead<'_>) -> Result<Option<Left>, RpcError> {
        let merging = merge_file(read, "MERGE_HEAD")? == Some(self.target);
        let head = read.repo.head_id().map_err(|_| unverifiable())?.detach();
        if head != self.expected {
            let parents: Vec<_> = read
                .repo
                .find_commit(head)
                .map_err(|_| unverifiable())?
                .parent_ids()
                .map(|id| id.detach())
                .collect();
            let done = head == self.target || parents == [self.expected, self.target];
            if done && merging {
                // Git forgets the merge only after its last hook.
                let mut command = git.command(read);
                command.args(["merge", "--quit"]);
                let _ = UserGit::mutate(
                    command,
                    Instant::now() + ABORT_TIMEOUT,
                    &AtomicBool::new(false),
                )?;
            }
            return Ok(done.then_some(Left::Done));
        }
        if unmerged(read)? {
            return Ok(Some(Left::Conflicts { merging }));
        }
        if merging {
            return Ok(Some(Left::Uncommitted));
        }
        // Git names the merged tree before its hooks run. With exactly that
        // tree staged, nothing the person staged is among it.
        let Some(merged) = merge_file(read, "AUTO_MERGE")? else {
            return Ok(None);
        };
        let mut command = git.command(read);
        command
            .args(["diff-index", "--cached", "--quiet"])
            .arg(merged.to_string());
        let staged = UserGit::output(
            command,
            0,
            Instant::now() + ABORT_TIMEOUT,
            &AtomicBool::new(false),
            "Other changes are staged.",
        );
        Ok(staged.is_ok().then_some(Left::Staged))
    }

    /// Abort what is left of this merge in the checkout at `root`, which is on
    /// the branch `to`, and say why it ended.
    fn take_back(
        &self,
        git: &UserGit,
        root: &Path,
        to: &str,
        ended: &Ended,
    ) -> Result<RpcError, RpcError> {
        let read = RepositoryRead::open(root)?.ok_or_else(unverifiable)?;
        let Some(left) = self.left(git, &read)? else {
            return Ok(match ended {
                Ended::Refused(failed) => failed.refusal("Git could not complete the merge."),
                Ended::Stopped(_) => ended.because(&format!(
                    "The merge was not completed. Check {to} in a terminal."
                )),
            });
        };
        let arguments = match left {
            Left::Done => {
                return Ok(ended.because("The branch was merged, but a hook then failed."));
            }
            Left::Conflicts { merging: false } => None,
            Left::Conflicts { merging: true } | Left::Uncommitted => Some(["merge", "--abort"]),
            Left::Staged => Some(["reset", "--merge"]),
        };
        let aborted = arguments.is_some_and(|arguments| {
            let mut command = git.command(&read);
            command.args(arguments);
            // The request's end does not stop it.
            let aborted = UserGit::mutate(
                command,
                Instant::now() + ABORT_TIMEOUT,
                &AtomicBool::new(false),
            );
            matches!(aborted, Ok(Ok(())))
        });
        Ok(match (left, ended, aborted) {
            (Left::Conflicts { .. }, Ended::Refused(_), true) => error(
                RpcErrorCode::Conflict,
                "The branches have conflicting changes. The merge was aborted.",
            ),
            (Left::Conflicts { .. }, Ended::Refused(_), false) => error(
                RpcErrorCode::Conflict,
                &format!(
                    "The branches have conflicting changes. Open a terminal in {to} to resolve or abort the merge."
                ),
            ),
            (_, _, true) => ended.because("The merge could not be committed and was aborted."),
            (_, _, false) => ended.because(&format!(
                "The merge could not be committed. Open a terminal in {to} to finish or abort it."
            )),
        })
    }
}

fn has_merge_conflicts(
    read: &RepositoryRead<'_>,
    expected: gix::ObjectId,
    target: gix::ObjectId,
) -> Result<bool, RpcError> {
    Ok(merge_file(read, "MERGE_HEAD")? == Some(target)
        && merge_file(read, "ORIG_HEAD")? == Some(expected)
        && unmerged(read)?)
}

/// The one object that Git's file `name` names.
fn merge_file(read: &RepositoryRead<'_>, name: &str) -> Result<Option<gix::ObjectId>, RpcError> {
    let admin = ConfinedDirectory::open(&read.layout.admin).map_err(|_| unverifiable())?;
    let length = read.repo.object_hash().len_in_hex() + 1;
    Ok(admin
        .read_unaliased(Path::new(name), length)
        .ok()
        .and_then(|bytes| gix::ObjectId::from_hex(bytes.strip_suffix(b"\n")?).ok()))
}

fn unmerged(read: &RepositoryRead<'_>) -> Result<bool, RpcError> {
    use gix::index::entry::Stage;

    let index = read.repo.index().map_err(|_| unverifiable())?;
    Ok(index
        .entries()
        .iter()
        .any(|entry| entry.stage() != Stage::Unconflicted))
}

fn verify_clean_checkout(
    read: &RepositoryRead<'_>,
    checkouts: &BTreeMap<PathBuf, bool>,
    cancelled: &AtomicBool,
    refusal: &str,
) -> Result<(), RpcError> {
    if status::read_opened(read, cancelled)?
        .changes
        .into_iter()
        .any(|change| {
            change.kind != ChangeKind::Untracked
                || !crate::workspace::native_path(change.path)
                    .is_ok_and(|path| checkouts.get(&path) == Some(&true))
        })
    {
        return Err(error(RpcErrorCode::Conflict, refusal));
    }
    Ok(())
}

fn verify_checkout_trees<'a>(
    read: &RepositoryRead<'_>,
    commits: impl IntoIterator<Item = gix::ObjectId>,
    preview: Option<gix::ObjectId>,
    paths: impl Iterator<Item = &'a Path> + Clone,
) -> Result<(), RpcError> {
    for id in commits {
        let tree = read
            .repo
            .find_commit(id)
            .and_then(|commit| commit.tree())
            .map_err(|_| unverifiable())?;
        verify_tree_paths(read, &tree, paths.clone())?;
    }
    if let Some(id) = preview {
        let tree = read.repo.find_tree(id).map_err(|_| unverifiable())?;
        verify_tree_paths(read, &tree, paths)?;
    }
    Ok(())
}

fn merge_commit_command(
    read: &RepositoryRead<'_>,
    git_identity: &GitIdentity,
    source_commit: &str,
) -> Result<Command, RpcError> {
    let (signature, signing) = git_identity.signature(&read.repo)?;
    if signing.is_some() {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git merge cannot create a required signed commit in the isolated runtime",
        ));
    }
    let name = OsStr::from_bytes(signature.name.as_ref());
    let email = OsStr::from_bytes(signature.email.as_ref());
    let mut command = isolated_merge_command(read);
    command
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .env("GIT_EDITOR", ":")
        .args([
            "merge",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-edit",
            "--no-stat",
            "--strategy=ort",
            "--",
        ])
        .arg(source_commit);
    Ok(command)
}

fn preview_merge(
    read: &RepositoryRead<'_>,
    expected: gix::ObjectId,
    source: &str,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(gix::ObjectId, bool), RpcError> {
    // Git can write objects during this preview. It leaves the live checkout,
    // index, and refs alone.
    let (mut reader, writer) = io::pipe().map_err(|_| unverifiable())?;
    let mut command = isolated_merge_command(read);
    command
        .args(["merge-tree", "--write-tree", "--"])
        .arg(format!("{expected}^{{commit}}"))
        .arg(source)
        .stdout(Stdio::from(writer));
    let (status, prefix) = thread::scope(|scope| -> Result<_, RpcError> {
        // Capture at most a SHA-256 object ID and its line ending. Drain
        // conflict details without storing them or closing stdout early.
        let output = thread::Builder::new()
            .spawn_scoped(scope, move || -> io::Result<Vec<u8>> {
                let mut prefix = Vec::with_capacity(65);
                reader.by_ref().take(65).read_to_end(&mut prefix)?;
                io::copy(&mut reader, &mut io::sink())?;
                Ok(prefix)
            })
            .map_err(|_| unverifiable())?;
        let status = run_git_mutation_status(command, deadline, cancelled)?;
        let prefix = output
            .join()
            .map_err(|_| unverifiable())?
            .map_err(|_| unverifiable())?;
        Ok((status, prefix))
    })?;
    let conflicts = status.code() == Some(1);
    if !status.success() && !conflicts {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git could not preview the merge. Check that the branches share available history.",
        ));
    }
    let newline = prefix
        .iter()
        .position(|&byte| byte == b'\n')
        .ok_or_else(unverifiable)?;
    let tree = gix::ObjectId::from_hex(&prefix[..newline]).map_err(|_| unverifiable())?;
    if tree.kind() != expected.kind() {
        return Err(unverifiable());
    }
    Ok((tree, conflicts))
}

fn verify_tree_paths<'a>(
    read: &RepositoryRead<'_>,
    tree: &gix::Tree<'_>,
    protected: impl Iterator<Item = &'a Path>,
) -> Result<(), RpcError> {
    let mut budget = MAX_GIT_METADATA_ENTRIES;
    for path in protected {
        let components: Vec<_> = path.iter().collect();
        if components.len() > MAX_GIT_METADATA_DEPTH {
            return Err(metadata_limit());
        }
        verify_tree_path(&read.repo, tree, read.root, &components, &mut budget)?;
    }
    Ok(())
}

fn verify_tree_path(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    parent: &Path,
    components: &[&OsStr],
    budget: &mut usize,
) -> Result<(), RpcError> {
    let Some((name, remaining)) = components.split_first() else {
        return Err(unverifiable());
    };
    let checkout = parent.join(name);
    let identity = real_directory(&checkout)
        .map_err(|_| unverifiable())?
        .ok_or_else(unverifiable)?;
    for entry in tree.iter() {
        *budget = budget.checked_sub(1).ok_or_else(metadata_limit)?;
        let entry = entry.map_err(|_| unverifiable())?;
        let candidate = OsStr::from_bytes(entry.filename().as_ref());
        if !name.as_bytes().eq_ignore_ascii_case(candidate.as_bytes())
            && !same_directory_spelling(parent, name, candidate, identity)
        {
            continue;
        }
        if remaining.is_empty() || !entry.mode().is_tree() {
            return Err(error(
                RpcErrorCode::Conflict,
                "The merge contains paths owned by a linked checkout",
            ));
        }
        let nested = repo
            .find_tree(entry.id().detach())
            .map_err(|_| unverifiable())?;
        verify_tree_path(repo, &nested, &checkout, remaining, budget)?;
    }
    Ok(())
}

fn same_directory_spelling(
    parent: &Path,
    name: &OsStr,
    candidate: &OsStr,
    identity: (u64, u64),
) -> bool {
    if name.as_bytes().is_ascii() && candidate.as_bytes().is_ascii() {
        return false;
    }
    let mut parts = Path::new(candidate).components();
    if !matches!(parts.next(), Some(Component::Normal(part)) if part == candidate)
        || parts.next().is_some()
    {
        return false;
    }
    // Let the file system identify alternate Unicode spellings of an existing
    // directory. Do not follow a symlink to the checkout.
    real_directory(&parent.join(candidate)).is_ok_and(|found| found == Some(identity))
}

fn verify_attached_tip(
    read: &RepositoryRead<'_>,
    branch: &Branch,
    reference: &Path,
    commit: gix::ObjectId,
) -> Result<(), RpcError> {
    verify_exact_path(&read.layout.common, reference)?;
    verify_branch_tip(read, reference, false, commit)?;
    verify_head(read, &branch.name, commit)
}

fn local_reference(path: &FilePath) -> Result<PathBuf, RpcError> {
    let path = crate::workspace::native_path(path.clone()).map_err(|_| invalid_request())?;
    let raw = path.as_os_str().as_bytes();
    if !raw.starts_with(LOCAL_PREFIX) || !safe_reference(raw) {
        return Err(invalid_request());
    }
    Ok(path)
}

fn remote_reference(path: &FilePath) -> Result<PathBuf, RpcError> {
    let path = crate::workspace::native_path(path.clone()).map_err(|_| invalid_request())?;
    let raw = path.as_os_str().as_bytes();
    if !raw.starts_with(REMOTE_PREFIX) || !safe_reference(raw) {
        return Err(invalid_request());
    }
    Ok(path)
}

fn verify_no_operation(read: &RepositoryRead<'_>) -> Result<(), RpcError> {
    for name in [
        "AUTO_MERGE",
        "BISECT_START",
        "CHERRY_PICK_HEAD",
        "MERGE_AUTOSTASH",
        "MERGE_HEAD",
        "MERGE_MODE",
        "MERGE_MSG",
        "REBASE_HEAD",
        "REVERT_HEAD",
        "SQUASH_MSG",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
    ] {
        match fs::symlink_metadata(read.layout.admin.join(name)) {
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(unverifiable()),
            Ok(_) => {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "Finish the current Git operation before merging a branch",
                ));
            }
        }
    }
    Ok(())
}

fn invalid_request() -> RpcError {
    error(
        RpcErrorCode::InvalidRequest,
        "invalid Git local fast-forward request",
    )
}
