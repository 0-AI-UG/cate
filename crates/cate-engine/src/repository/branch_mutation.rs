//! Branch mutations for an explicitly selected, verified checkout.

use super::{
    GitLayout, MAX_GIT_METADATA_BYTES, MAX_GIT_METADATA_DEPTH, RepositoryRead,
    comparison::commit_id,
    error, native, real_directory, unverifiable,
    user_git::{FetchMapping, GitCommand, HostedGit, Patience, UserGit},
    worktrees::SelectedIndexCheckout,
};
use cate_foundation::ConfinedDirectory;
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        Branch, BranchCleanupReceipt, CleanupBranchesRequest, CreateBranchRequest,
        DeleteBranchRequest, MAX_BRANCHES, SwitchBranchRequest, WorktreeRepositorySelection,
    },
};
use gix::bstr::BStr;
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub(super) const GIT_MUTATION_TIMEOUT: Duration = Duration::from_secs(30);
const LOCAL_PREFIX: &[u8] = b"refs/heads/";
const REMOTE_PREFIX: &[u8] = b"refs/remotes/";

enum SwitchRequest<'a> {
    Create(&'a CreateBranchRequest),
    Existing(&'a SwitchBranchRequest),
}

struct SwitchTarget {
    destination: PathBuf,
    arguments: Vec<OsString>,
}

pub(super) fn create(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: CreateBranchRequest,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git branch request",
        ));
    }
    execute(
        root,
        storage,
        git.as_deref(),
        request.checkout.as_ref(),
        SwitchRequest::Create(&request),
        cancelled,
    )
}

pub(super) fn switch(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: SwitchBranchRequest,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git branch request",
        ));
    }
    execute(
        root,
        storage,
        git.as_deref(),
        request.checkout.as_ref(),
        SwitchRequest::Existing(&request),
        cancelled,
    )
}

pub(super) fn delete(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: DeleteBranchRequest,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() || request.target.remote {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git branch deletion request",
        ));
    }
    let patience = Patience::new(git.as_deref(), GIT_MUTATION_TIMEOUT);
    check_ready(patience.deadline, cancelled)?;
    let reference = deletion_ref(&request.target)?;
    let primary = prepare_deletion(
        root,
        storage,
        git.as_deref(),
        request.checkout.as_ref(),
        &request.expected_head,
        &request.expected_branch,
    )?;
    delete_target(
        &primary,
        git.as_deref(),
        &request.target,
        &reference,
        patience,
        cancelled,
    )
}

pub(super) fn cleanup(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: CleanupBranchesRequest,
    cancelled: &AtomicBool,
) -> Result<BranchCleanupReceipt, RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git branch cleanup request",
        ));
    }
    let patience = Patience::new(git.as_deref(), GIT_MUTATION_TIMEOUT);
    check_ready(patience.deadline, cancelled)?;
    let references = request
        .targets
        .iter()
        .map(deletion_ref)
        .collect::<Result<Vec<_>, _>>()?;
    if references
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        != references.len()
    {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "duplicate Git branch cleanup target",
        ));
    }
    let prepare = || {
        prepare_deletion(
            root,
            storage,
            git.as_deref(),
            request.checkout.as_ref(),
            &request.expected_head,
            &request.expected_branch,
        )
    };
    let mut primary = prepare()?;
    let primary_head = read_head(&primary)?;
    let mut receipt = BranchCleanupReceipt {
        deleted: 0,
        kept: 0,
        unconfirmed: request.targets.len() as u32,
    };
    for (index, (target, reference)) in request.targets.iter().zip(&references).enumerate() {
        if check_ready(patience.deadline, cancelled).is_err() {
            break;
        }
        if index != 0 {
            let Ok(current) = prepare() else {
                break;
            };
            if current.layout != primary.layout
                || !read_head(&current).is_ok_and(|head| head == primary_head)
            {
                break;
            }
            primary = current;
        }
        match delete_target(
            &primary,
            git.as_deref(),
            target,
            reference,
            patience.clone(),
            cancelled,
        ) {
            Ok(()) => receipt.deleted += 1,
            Err(cause) if cause.code == RpcErrorCode::Conflict => receipt.kept += 1,
            Err(_) => break,
        }
        receipt.unconfirmed -= 1;
    }
    Ok(receipt)
}

fn prepare_deletion<'root>(
    root: &'root Path,
    storage: &Path,
    git: Option<&UserGit>,
    checkout: Option<&WorktreeRepositorySelection>,
    expected_head: &Option<String>,
    expected_branch: &Option<FilePath>,
) -> Result<RepositoryRead<'root>, RpcError> {
    let primary = RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    let selected = checkout
        .map(|selection| SelectedIndexCheckout::open(root, storage, selection))
        .transpose()?;
    let selected_read = selected
        .as_ref()
        .map(SelectedIndexCheckout::repository)
        .transpose()?;
    let displayed = selected_read.as_ref().unwrap_or(&primary);
    if displayed.layout.common != primary.layout.common
        || displayed.layout.common_identity != primary.layout.common_identity
    {
        return Err(unverifiable());
    }
    if git.is_none() {
        let _ = git_mutation_config(&primary.layout.common, "config", true, &[])?;
        let _ = git_mutation_config(&primary.layout.admin, "config.worktree", false, &[])?;
    }
    verify_config_unlocked(&primary.layout.common)?;
    primary.verify()?;
    if let Some(selected) = &selected {
        selected.verify()?;
    }
    verify_head(displayed, expected_head, expected_branch)?;
    Ok(primary)
}

fn deletion_ref(target: &Branch) -> Result<PathBuf, RpcError> {
    let reference = branch_path(target)?;
    local_ref(short_branch_name(&reference, LOCAL_PREFIX)?)
}

fn delete_target(
    primary: &RepositoryRead<'_>,
    git: Option<&UserGit>,
    target: &Branch,
    reference: &Path,
    patience: Patience,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let short = reference
        .as_os_str()
        .as_bytes()
        .strip_prefix(LOCAL_PREFIX)
        .ok_or_else(unverifiable)?;
    verify_reflog(&primary.layout.common, reference)?;
    // This binds the displayed tip before launch. Native branch deletion
    // checks current merge and checkout state, but has no expected-tip argument.
    verify_target(primary, target, reference)?;
    let mut command = mutation_command(primary, git);
    command.args(["branch", "--delete", "--quiet", "--"]);
    command.arg(OsStr::from_bytes(short));
    let refusal =
        "Git refused to delete the branch. Check whether it is fully merged or checked out.";
    run_mutation(command, git, patience, cancelled, refusal)
}

fn execute(
    root: &Path,
    storage: &Path,
    git: Option<&UserGit>,
    selection: Option<&WorktreeRepositorySelection>,
    request: SwitchRequest<'_>,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let patience = Patience::new(git, GIT_MUTATION_TIMEOUT);
    check_ready(patience.deadline, cancelled)?;
    match selection {
        Some(selection) => {
            let selected = SelectedIndexCheckout::open(root, storage, selection)?;
            let read = selected.repository()?;
            let branch = run_switch(
                &read,
                git,
                request,
                || selected.verify(),
                patience,
                cancelled,
            )?;
            verify_result(
                root,
                storage,
                Some(selection),
                &read.layout,
                branch.as_ref(),
            )
        }
        None => {
            let read = RepositoryRead::open(root)?
                .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
            let branch = run_switch(&read, git, request, || Ok(()), patience, cancelled)?;
            verify_result(root, storage, None, &read.layout, branch.as_ref())
        }
    }
}

/// Answers the branch Git switched to.
fn run_switch(
    read: &RepositoryRead<'_>,
    git: Option<&UserGit>,
    request: SwitchRequest<'_>,
    verify_selection: impl FnOnce() -> Result<(), RpcError>,
    patience: Patience,
    cancelled: &AtomicBool,
) -> Result<Option<FilePath>, RpcError> {
    let mappings = match git {
        Some(git) => git.fetch_mappings(read, patience.deadline, cancelled)?,
        None => builtin_fetch_mappings(read)?,
    };
    let (expected_head, expected_branch) = match &request {
        SwitchRequest::Create(request) => (&request.expected_head, &request.expected_branch),
        SwitchRequest::Existing(request) => (&request.expected_head, &request.expected_branch),
    };
    verify_reflog(&read.layout.admin, Path::new("HEAD"))?;
    read.verify()?;
    verify_selection()?;
    verify_head(read, expected_head, expected_branch)?;
    let tracking = matches!(&request, SwitchRequest::Existing(request) if request.target.remote);
    let target = match request {
        SwitchRequest::Create(request) => {
            let name = request.name.as_bytes();
            let destination = local_ref(name)?;
            let start = request
                .start
                .as_deref()
                .map(|id| commit_id(&read.repo, id))
                .transpose()?;
            let mut arguments = vec![
                "--no-track".into(),
                "--create".into(),
                request.name.clone().into(),
            ];
            arguments.extend(start.map(|id| OsString::from(id.to_string())));
            SwitchTarget {
                destination,
                arguments,
            }
        }
        SwitchRequest::Existing(request) => observed_target(read, request, &mappings)?,
    };
    verify_reflog(&read.layout.common, &target.destination)?;
    if tracking {
        verify_config_unlocked(&read.layout.common)?;
    }
    let mut command = mutation_command(read, git);
    command
        .args([
            "switch",
            "--quiet",
            "--no-guess",
            "--no-recurse-submodules",
            "--no-overwrite-ignore",
        ])
        .args(target.arguments);
    let refusal = if tracking {
        "Git could not finish tracking and switching. Refresh branches before retrying."
    } else {
        "Git refused to switch branches. Check the branch name, linked checkouts, and local changes."
    };
    let destination = native(target.destination.as_os_str());
    if git.is_none() {
        run_git_mutation_command(command, patience.deadline, cancelled, refusal)?;
        return Ok(destination);
    }
    let Err(failed) = UserGit::mutate(command, patience, cancelled)? else {
        return Ok(destination);
    };
    // Git runs the hook after switching and ends with the hook's status.
    if destination.is_some()
        && destination != *expected_branch
        && read_head(read).is_ok_and(|(_, branch)| branch == destination)
    {
        return Err(failed.hook("Git switched to the branch"));
    }
    Err(failed.refusal(refusal))
}

/// The user's Git, or an isolated one on a host without a login shell.
pub(super) fn mutation_command(read: &RepositoryRead<'_>, git: Option<&UserGit>) -> GitCommand {
    match git {
        Some(git) => git.command(read),
        None => git_mutation_command(read).into(),
    }
}

pub(super) fn run_mutation(
    command: GitCommand,
    git: Option<&UserGit>,
    patience: Patience,
    cancelled: &AtomicBool,
    refusal: &'static str,
) -> Result<(), RpcError> {
    if git.is_none() {
        return run_git_mutation_command(command, patience.deadline, cancelled, refusal);
    }
    UserGit::mutate(command, patience, cancelled)?.map_err(|failed| failed.refusal(refusal))
}

pub(super) fn git_mutation_command(read: &RepositoryRead<'_>) -> Command {
    configure_git_mutation_command(read, Command::new("/usr/bin/git"))
}

pub(super) fn configure_git_mutation_command(
    read: &RepositoryRead<'_>,
    mut command: Command,
) -> Command {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_COMMITTER_NAME", "Cate")
        .env("GIT_COMMITTER_EMAIL", "cate@localhost")
        .current_dir(read.root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.protectHFS=true",
            "-c",
            "core.protectNTFS=true",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "protocol.allow=never",
            "--git-dir",
        ])
        .arg(&read.layout.admin)
        .arg("--work-tree")
        .arg(read.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

pub(super) fn run_git_mutation_command(
    command: impl Into<GitCommand>,
    deadline: Instant,
    cancelled: &AtomicBool,
    refusal: &'static str,
) -> Result<(), RpcError> {
    if run_git_mutation_status(command, deadline, cancelled)?.success() {
        Ok(())
    } else {
        Err(error(RpcErrorCode::Conflict, refusal))
    }
}

pub(super) fn run_git_mutation_status(
    command: impl Into<GitCommand>,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<ExitStatus, RpcError> {
    check_ready(deadline, cancelled)?;
    let child = command
        .into()
        .spawn()
        .map_err(|_| error(RpcErrorCode::Gone, "Git executable is unavailable"))?;
    wait_for_mutation(child, deadline)
}

pub(super) fn wait_for_mutation(
    mut child: std::process::Child,
    deadline: Instant,
) -> Result<ExitStatus, RpcError> {
    let group = rustix::process::Pid::from_child(&child);
    loop {
        // Once Git owns the mutation, a disconnected requester must not
        // interrupt publication of the worktree, index, refs, or config.
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            result => {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                let _ = child.kill();
                let _ = child.wait();
                let code = if result.is_ok() {
                    RpcErrorCode::DeadlineExceeded
                } else {
                    RpcErrorCode::Gone
                };
                return Err(error(
                    code,
                    "Git operation was interrupted. Refresh the repository to check the resulting state.",
                ));
            }
        }
    }
}

fn local_ref(name: &[u8]) -> Result<PathBuf, RpcError> {
    let mut reference = LOCAL_PREFIX.to_vec();
    reference.extend_from_slice(name);
    if name.starts_with(b"-") || matches!(name, b"HEAD" | b"@") || !safe_reference(&reference) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git branch name",
        ));
    }
    Ok(OsString::from_vec(reference).into())
}

pub(super) fn safe_reference(reference: &[u8]) -> bool {
    let components = reference.split(|&byte| byte == b'/');
    components.clone().count() <= MAX_GIT_METADATA_DEPTH + 2
        && gix::validate::reference::name(BStr::new(reference)).is_ok()
        && components.into_iter().all(|component| {
            gix::validate::path::component(
                BStr::new(component),
                None,
                gix::validate::path::component::Options {
                    protect_hfs: true,
                    protect_ntfs: true,
                    protect_windows: false,
                },
            )
            .is_ok()
        })
}

fn observed_target(
    read: &RepositoryRead<'_>,
    request: &SwitchBranchRequest,
    mappings: &[FetchMapping],
) -> Result<SwitchTarget, RpcError> {
    let target = &request.target;
    let reference = branch_path(target)?;
    let prefix = if target.remote {
        REMOTE_PREFIX
    } else {
        LOCAL_PREFIX
    };
    let short = short_branch_name(&reference, prefix)?;
    verify_target(read, target, &reference)?;

    if target.remote {
        let name = tracking_name(reference.as_os_str().as_bytes(), short, mappings)?;
        Ok(SwitchTarget {
            destination: local_ref(name)?,
            arguments: vec![
                "--track=direct".into(),
                "--create".into(),
                OsStr::from_bytes(name).to_owned(),
                reference.into_os_string(),
            ],
        })
    } else {
        Ok(SwitchTarget {
            destination: local_ref(short)?,
            arguments: vec!["--".into(), OsStr::from_bytes(short).to_owned()],
        })
    }
}

fn branch_path(branch: &Branch) -> Result<PathBuf, RpcError> {
    crate::workspace::native_path(branch.name.clone()).map_err(|_| unverifiable())
}

fn short_branch_name<'a>(reference: &'a Path, prefix: &[u8]) -> Result<&'a [u8], RpcError> {
    let raw = reference.as_os_str().as_bytes();
    raw.strip_prefix(prefix)
        .filter(|_| safe_reference(raw))
        .ok_or_else(|| error(RpcErrorCode::InvalidRequest, "invalid Git branch reference"))
}

fn verify_target(
    read: &RepositoryRead<'_>,
    target: &Branch,
    reference: &Path,
) -> Result<(), RpcError> {
    let commit = gix::ObjectId::from_hex(target.commit.as_bytes())
        .ok()
        .filter(|id| id.kind() == read.repo.object_hash())
        .ok_or_else(|| {
            error(
                RpcErrorCode::InvalidRequest,
                "expected a full Git commit ID",
            )
        })?;
    verify_branch_tip(read, reference, target.remote, commit)?;
    commit_id(&read.repo, &target.commit).map(drop)
}

pub(super) fn verify_branch_tip(
    read: &RepositoryRead<'_>,
    reference: &Path,
    remote: bool,
    commit: gix::ObjectId,
) -> Result<(), RpcError> {
    let raw = reference.as_os_str().as_bytes();
    let references = read.repo.references().map_err(|_| unverifiable())?;
    let branches = if remote {
        references.remote_branches()
    } else {
        references.local_branches()
    }
    .map_err(|_| unverifiable())?;
    for branch in branches.take(MAX_BRANCHES) {
        let branch = branch.map_err(|_| unverifiable())?;
        if branch.name().as_bstr() == BStr::new(raw) {
            if branch.try_id().is_some_and(|id| id.detach() == commit) {
                return Ok(());
            }
            break;
        }
    }
    Err(error(
        RpcErrorCode::Conflict,
        "Git branch changed since the branch list opened",
    ))
}

fn verify_head(
    read: &RepositoryRead<'_>,
    expected_head: &Option<String>,
    expected_branch: &Option<FilePath>,
) -> Result<(), RpcError> {
    let expected = expected_head
        .as_deref()
        .map(|id| commit_id(&read.repo, id))
        .transpose()?;
    let (current, current_branch) = read_head(read)?;
    if current != expected || current_branch.as_ref() != expected_branch.as_ref() {
        return Err(stale_head());
    }
    Ok(())
}

/// Terminals and other programs go on while Git runs. Its success is one of the
/// request only if the checkout is still the same and on `branch`.
pub(super) fn verify_result(
    root: &Path,
    storage: &Path,
    selection: Option<&WorktreeRepositorySelection>,
    started: &GitLayout,
    branch: Option<&FilePath>,
) -> Result<(), RpcError> {
    let same = || {
        // Git changes the folder's times, so this opens it again.
        let selected = selection
            .map(|selection| SelectedIndexCheckout::open(root, storage, selection))
            .transpose()?;
        let read = match &selected {
            Some(selected) => selected.repository()?,
            None => RepositoryRead::open(root)?.ok_or_else(unverifiable)?,
        };
        Ok::<_, RpcError>(read.layout == *started && read_head(&read)?.1.as_ref() == branch)
    };
    if same().unwrap_or(false) {
        return Ok(());
    }
    Err(error(
        RpcErrorCode::Conflict,
        "Git finished, but this checkout changed meanwhile and may be on another branch. Check it before you go on.",
    ))
}

pub(super) fn read_head(
    read: &RepositoryRead<'_>,
) -> Result<(Option<gix::ObjectId>, Option<FilePath>), RpcError> {
    let mut head = read.repo.head().map_err(|_| unverifiable())?;
    let current_branch = head
        .referent_name()
        .map(|name| native(OsStr::from_bytes(name.as_bstr().as_ref())).ok_or_else(unverifiable))
        .transpose()?;
    let current = if head.is_unborn() {
        None
    } else {
        Some(head.peel_to_commit().map_err(|_| stale_head())?.id)
    };
    Ok((current, current_branch))
}

/// The mappings in the repository's own configuration, which has neither
/// includes nor filters.
fn builtin_fetch_mappings(read: &RepositoryRead<'_>) -> Result<Vec<FetchMapping>, RpcError> {
    let common = git_mutation_config(&read.layout.common, "config", true, &["filter"])?
        .ok_or_else(unverifiable)?;
    let worktree = git_mutation_config(&read.layout.admin, "config.worktree", false, &["filter"])?;
    let active_worktree = common
        .boolean("extensions.worktreeConfig")
        .map_err(|_| unverifiable())?
        .unwrap_or(false);
    let mut mappings = Vec::new();
    for config in std::iter::once(&common).chain(worktree.as_ref().filter(|_| active_worktree)) {
        for section in config.sections_by_name("remote").into_iter().flatten() {
            let Some(remote) = section.header().subsection_name() else {
                continue;
            };
            for spec in section.body().values("fetch") {
                mappings.push(FetchMapping {
                    remote: remote.to_vec(),
                    spec: spec.to_vec(),
                });
            }
        }
    }
    Ok(mappings)
}

fn tracking_name<'a>(
    reference: &[u8],
    short: &'a [u8],
    mappings: &[FetchMapping],
) -> Result<&'a [u8], RpcError> {
    let mut owner = None;
    for FetchMapping { remote, spec } in mappings {
        let spec = gix::refspec::parse(BStr::new(spec), gix::refspec::parse::Operation::Fetch);
        let matches = spec
            .as_ref()
            .ok()
            .and_then(|spec| spec.local())
            .is_some_and(|pattern| {
                let pattern: &[u8] = pattern.as_ref();
                let Some(star) = pattern.iter().position(|&byte| byte == b'*') else {
                    return pattern == reference;
                };
                reference
                    .strip_prefix(&pattern[..star])
                    .is_some_and(|rest| rest.ends_with(&pattern[star + 1..]))
            });
        if matches && owner.replace(remote).is_some_and(|owner| owner != remote) {
            return Err(error(
                RpcErrorCode::Conflict,
                "Multiple Git remotes track the selected branch",
            ));
        }
    }
    let owner = owner.ok_or_else(|| {
        error(
            RpcErrorCode::Conflict,
            "No configured Git remote tracks the selected branch",
        )
    })?;
    short
        .strip_prefix(owner.as_slice())
        .and_then(|name| name.strip_prefix(b"/"))
        .or_else(|| {
            short
                .iter()
                .position(|&byte| byte == b'/')
                .map(|index| &short[index + 1..])
        })
        .ok_or_else(|| {
            error(
                RpcErrorCode::InvalidRequest,
                "invalid Git tracking branch name",
            )
        })
}

pub(super) fn git_mutation_config(
    root: &Path,
    name: &str,
    required: bool,
    additional_forbidden_sections: &[&str],
) -> Result<Option<gix::config::File>, RpcError> {
    let directory = ConfinedDirectory::open(root).map_err(|_| unverifiable())?;
    let bytes = match directory.read_unaliased(Path::new(name), MAX_GIT_METADATA_BYTES as usize) {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound && !required => return Ok(None),
        Err(_) => return Err(unverifiable()),
    };
    let config = gix::config::File::from_bytes_no_includes(
        &bytes,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(|_| unverifiable())?;
    let has_section = |name| {
        config
            .sections_by_name(name)
            .into_iter()
            .flatten()
            .next()
            .is_some()
    };
    if ["include", "includeIf"].into_iter().any(has_section) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git operations require a configuration without includes",
        ));
    }
    if additional_forbidden_sections
        .iter()
        .copied()
        .any(has_section)
    {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git operations require a configuration without includes or external filters",
        ));
    }
    Ok(Some(config))
}

fn verify_config_unlocked(root: &Path) -> Result<(), RpcError> {
    match fs::symlink_metadata(root.join("config.lock")) {
        Ok(_) => Err(error(
            RpcErrorCode::Conflict,
            "Git configuration is locked. Try again after it is unlocked.",
        )),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(unverifiable()),
    }
}

pub(super) fn verify_reflog(root: &Path, reference: &Path) -> Result<(), RpcError> {
    let log = Path::new("logs").join(reference);
    let mut path = root.to_owned();
    let mut components = log.iter().peekable();
    while let Some(component) = components.next() {
        path.push(component);
        if components.peek().is_some() {
            if real_directory(&path).map_err(|_| unverifiable())?.is_none() {
                return Ok(());
            }
        } else {
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() && metadata.nlink() == 1 => {}
                Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(unverifiable()),
            }
        }
    }
    Ok(())
}

pub(super) fn verify_exact_path(root: &Path, relative: &Path) -> Result<(), RpcError> {
    // A missing loose ref or reflog can alias a differently spelled entry.
    // Check the first existing ancestor as well as the final component.
    let mut path = root.join(relative);
    while path != root {
        match path.canonicalize() {
            Ok(canonical) if canonical == path => return Ok(()),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
                path.pop();
            }
            _ => return Err(unverifiable()),
        }
    }
    Ok(())
}

fn stale_head() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git HEAD changed since the branch form opened",
    )
}

pub(super) fn check_ready(deadline: Instant, cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(
            RpcErrorCode::Cancelled,
            "Git operation was cancelled",
        ))
    } else if Instant::now() >= deadline {
        Err(error(
            RpcErrorCode::DeadlineExceeded,
            "Git operation timed out",
        ))
    } else {
        Ok(())
    }
}
