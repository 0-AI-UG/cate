use super::{
    GitIdentity, MAX_GIT_METADATA_DEPTH, MAX_GIT_METADATA_ENTRIES, RepositoryRead,
    branch_mutation::{
        GIT_MUTATION_TIMEOUT, check_ready, run_git_mutation_command, run_git_mutation_status,
        safe_reference, verify_branch_tip, verify_exact_path,
    },
    comparison::commit_id,
    error, metadata_limit,
    pull::{isolated_merge_command, merge_configs, verify_head, verify_merge_metadata},
    real_directory, status, unverifiable,
    user_git::{Failed, HostedGit, UserGit},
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
    let deadline = Instant::now() + GIT_MUTATION_TIMEOUT;
    check_ready(deadline, cancelled)?;
    let source = local_reference(&request.source.name)?;
    let destination = local_reference(&request.destination.name)?;
    if source == destination {
        return Err(invalid());
    }
    let selected = SelectedIndexCheckout::open(root, storage, &request.source_checkout)?;
    let source_read = selected.repository()?;
    let primary = RepositoryRead::open_with(root, git.clone())?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    if primary.layout.admin != primary.layout.common {
        return Err(error(
            RpcErrorCode::Conflict,
            "Open the primary checkout before merging a worktree into it",
        ));
    }
    let expected = commit_id(&primary.repo, &request.destination.commit)?;
    let target = commit_id(&source_read.repo, &request.source.commit)?;
    let destination_short = &destination.as_os_str().as_bytes()[LOCAL_PREFIX.len()..];
    let verify = |read: &RepositoryRead<'_>, preview_tree: Option<gix::ObjectId>| {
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
        let checkouts = merge_checkout_paths(root, storage, root)?;
        if let Ok(source_path) = source_read.root.strip_prefix(root)
            && !checkouts.contains_key(source_path)
        {
            return Err(unverifiable());
        }
        verify_clean_checkout(
            read,
            &checkouts,
            cancelled,
            "Commit or stash changes before merging into the primary checkout",
        )?;
        verify_checkout_trees(
            read,
            // The merge only adds paths below a folder one of them has.
            std::iter::once(expected).chain(git.is_some().then_some(target)),
            preview_tree,
            checkouts.keys().map(PathBuf::as_path),
        )?;
        verify_attached_tip(&source_read, &request.source, &source, target)?;
        verify_attached_tip(read, &request.destination, &destination, expected)
    };
    verify(&primary, None)?;
    if let Some(git) = git {
        let Err(failed) = merge_branch(git, &primary, &source, target, deadline, cancelled)? else {
            return Ok(());
        };
        return Err(take_back_merge(git, root, target, &failed)?);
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
    verify(&fresh, Some(preview_tree))?;
    run_git_mutation_command(
        merge_commit_command(&fresh, git_identity, &source_commit)?,
        deadline,
        cancelled,
        "Git could not complete the merge. Check the primary checkout and Git state before retrying.",
    )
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
    let deadline = Instant::now() + GIT_MUTATION_TIMEOUT;
    check_ready(deadline, cancelled)?;
    let source = local_reference(&request.primary.name)?;
    let destination = local_reference(&request.linked.name)?;
    if source == destination {
        return Err(invalid());
    }
    let selected = SelectedIndexCheckout::open(root, storage, &request.checkout)?;
    let linked = RepositoryRead {
        git: git.clone(),
        ..selected.repository()?
    };
    let primary = RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    if primary.layout.admin != primary.layout.common {
        return Err(error(
            RpcErrorCode::Conflict,
            "Open the primary checkout before updating a worktree from it",
        ));
    }
    let expected = commit_id(&linked.repo, &request.linked.commit)?;
    let target = commit_id(&primary.repo, &request.primary.commit)?;
    let destination_short = &destination.as_os_str().as_bytes()[LOCAL_PREFIX.len()..];
    let verify = |read: &RepositoryRead<'_>, preview: Option<(gix::ObjectId, bool)>| {
        check_ready(deadline, cancelled)?;
        selected.verify()?;
        primary.verify()?;
        read.verify()?;
        verify_no_operation(&primary)?;
        verify_no_operation(read)?;
        if git.is_none() {
            let _ = merge_configs(read, destination_short)?;
        }
        verify_merge_metadata(read, &destination)?;
        let checkouts = merge_checkout_paths(root, storage, read.root)?;
        // The primary is not listed as a linked registration. An adopted
        // checkout may enclose it, so also protect that subtree explicitly.
        let primary_path = root.strip_prefix(read.root).ok();
        verify_clean_checkout(
            read,
            &checkouts,
            cancelled,
            "Commit or stash changes in the linked checkout before updating it",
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
        verify_attached_tip(&primary, &request.primary, &source, target)?;
        verify_attached_tip(read, &request.linked, &destination, expected)
    };
    verify(&linked, None)?;
    if let Some(git) = git {
        let Err(failed) = merge_branch(git, &linked, &source, target, deadline, cancelled)? else {
            return Ok(UpdateWorktreeOutcome::Updated);
        };
        // Conflicts change the folder's times. Open it again to look inside.
        let current = SelectedIndexCheckout::open(root, storage, &request.checkout)?;
        return match stopped_merge(&current.repository()?, target)? {
            Some(Stopped::Conflicts) => Ok(UpdateWorktreeOutcome::Conflicts),
            Some(Stopped::Uncommitted) => Err(uncommitted(
                "The merge was not committed. Commit it in the worktree, or abort it in a terminal there.",
                &failed,
            )),
            None => Err(failed.refusal("Git could not update the worktree.")),
        };
    }
    let source_commit = format!("{target}^{{commit}}");
    let (preview_tree, conflicts) =
        preview_merge(&linked, expected, &source_commit, deadline, cancelled)?;
    let fresh = selected.repository()?;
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
        let current = SelectedIndexCheckout::open(root, storage, &request.checkout)?;
        let read = current.repository()?;
        if current.fingerprint() == selected.fingerprint()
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

/// Merge `branch`, which is at `commit`, as `git merge` does in a terminal.
fn merge_branch(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    branch: &Path,
    commit: gix::ObjectId,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<Result<(), Failed>, RpcError> {
    let full = branch.as_os_str();
    let short = OsStr::from_bytes(&full.as_bytes()[LOCAL_PREFIX.len()..]);
    // Git names the branch in its message and conflict markers as given here.
    // A tag of the same name would win, so the full name must do then.
    let found = std::str::from_utf8(short.as_bytes())
        .ok()
        .and_then(|short| read.repo.try_find_reference(short).ok().flatten());
    let unique = found.is_some_and(|found| {
        found.name().as_bstr() == full.as_bytes()
            && found.try_id().is_some_and(|id| id.detach() == commit)
    });
    let mut command = git.command(read);
    command
        .args(["merge", "--no-edit", "--"])
        .arg(if unique { short } else { full });
    UserGit::mutate(command, deadline, cancelled)
}

/// Why Git left a merge unfinished.
enum Stopped {
    Conflicts,
    /// A hook, or signing, refused its commit.
    Uncommitted,
}

/// None when no merge of `target` is unfinished in this checkout.
fn stopped_merge(
    read: &RepositoryRead<'_>,
    target: gix::ObjectId,
) -> Result<Option<Stopped>, RpcError> {
    let merging = merge_file_names(read, "MERGE_HEAD", target)?;
    let conflicts = unmerged(read)?;
    Ok(match (merging, conflicts) {
        // A squash merge stops without MERGE_HEAD.
        (_, true) => Some(Stopped::Conflicts),
        (true, false) => Some(Stopped::Uncommitted),
        (false, false) => None,
    })
}

/// Abort the merge Git left unfinished in the primary checkout, and say why it
/// stopped.
fn take_back_merge(
    git: &UserGit,
    root: &Path,
    target: gix::ObjectId,
    failed: &Failed,
) -> Result<RpcError, RpcError> {
    let read = RepositoryRead::open(root)?.ok_or_else(unverifiable)?;
    let Some(stopped) = stopped_merge(&read, target)? else {
        return Ok(failed.refusal("Git could not complete the merge."));
    };
    let mut command = git.command(&read);
    command.args(["merge", "--abort"]);
    // Only this request's merge. The request's end does not stop the abort.
    let aborted = merge_file_names(&read, "MERGE_HEAD", target)?
        && matches!(
            UserGit::mutate(
                command,
                Instant::now() + ABORT_TIMEOUT,
                &AtomicBool::new(false),
            ),
            Ok(Ok(()))
        );
    Ok(match (stopped, aborted) {
        (Stopped::Conflicts, true) => error(
            RpcErrorCode::Conflict,
            "The branches have conflicting changes. The merge was aborted.",
        ),
        (Stopped::Conflicts, false) => error(
            RpcErrorCode::Conflict,
            "The branches have conflicting changes. Open a terminal in the primary checkout to resolve or abort the merge.",
        ),
        (Stopped::Uncommitted, true) => {
            uncommitted("The merge could not be committed and was aborted.", failed)
        }
        (Stopped::Uncommitted, false) => uncommitted(
            "The merge could not be committed. Open a terminal in the primary checkout to finish or abort it.",
            failed,
        ),
    })
}

/// `refusal` with the first line a hook or Git wrote about the commit.
fn uncommitted(refusal: &str, failed: &Failed) -> RpcError {
    let line = failed
        .first_line()
        .filter(|line| !line.starts_with("Not committing merge"));
    error(
        RpcErrorCode::Conflict,
        &match line {
            Some(line) => format!("{refusal} {line}"),
            None => refusal.to_owned(),
        },
    )
}

fn has_merge_conflicts(
    read: &RepositoryRead<'_>,
    expected: gix::ObjectId,
    target: gix::ObjectId,
) -> Result<bool, RpcError> {
    Ok(merge_file_names(read, "MERGE_HEAD", target)?
        && merge_file_names(read, "ORIG_HEAD", expected)?
        && unmerged(read)?)
}

/// Whether Git's file `name` holds exactly `id`.
fn merge_file_names(
    read: &RepositoryRead<'_>,
    name: &str,
    id: gix::ObjectId,
) -> Result<bool, RpcError> {
    let admin = ConfinedDirectory::open(&read.layout.admin).map_err(|_| unverifiable())?;
    let exact = format!("{id}\n");
    Ok(admin
        .read_unaliased(Path::new(name), exact.len())
        .is_ok_and(|bytes| bytes == exact.as_bytes()))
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
    refusal: &'static str,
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
