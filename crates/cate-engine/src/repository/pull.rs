use super::{
    RepositoryRead,
    branch_mutation::{
        GIT_MUTATION_TIMEOUT, check_ready, git_mutation_command, git_mutation_config, read_head,
        run_git_mutation_command, verify_exact_path, verify_reflog,
    },
    comparison::commit_id,
    error,
    fetch::{FETCH_TIMEOUT, FetchPlan},
    pull_request::GitHubCredential,
    unverifiable,
    user_git::HostedGit,
    user_remote::Transfer,
    verify_metadata_file,
    worktrees::SelectedIndexCheckout,
};
use cate_protocol::{
    RpcError, RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{FetchRemoteRequest, PullFastForwardRequest},
};
use gix::bstr::BStr;
use std::{
    ffi::OsStr, os::unix::ffi::OsStrExt, path::Path, process::Command, sync::atomic::AtomicBool,
    time::Instant,
};

#[derive(PartialEq, Eq)]
pub(super) struct Upstream {
    pub(super) remote: String,
    pub(super) source: Vec<u8>,
}

pub(super) fn pull(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: PullFastForwardRequest,
    credential: Option<&GitHubCredential>,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git fast-forward request",
        ));
    }
    let deadline = Instant::now() + FETCH_TIMEOUT;
    check_ready(deadline, cancelled)?;
    if let Some(git) = git {
        return Transfer {
            git,
            credential,
            patience: git.patience(),
            cancelled,
        }
        .pull(root, storage, &request);
    }
    if let Some(selection) = &request.checkout {
        let selected = SelectedIndexCheckout::open(root, storage, selection)?;
        let read = selected.repository()?;
        pull_opened(
            root,
            &read,
            &request,
            || selected.verify(),
            deadline,
            credential,
            cancelled,
        )
    } else {
        let read = open(root)?;
        pull_opened(
            root,
            &read,
            &request,
            || Ok(()),
            deadline,
            credential,
            cancelled,
        )
    }
}

fn open(root: &Path) -> Result<RepositoryRead<'_>, RpcError> {
    RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))
}

fn pull_opened(
    root: &Path,
    read: &RepositoryRead<'_>,
    request: &PullFastForwardRequest,
    verify_selection: impl Fn() -> Result<(), RpcError>,
    fetch_deadline: Instant,
    credential: Option<&GitHubCredential>,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let expected = commit_id(&read.repo, &request.expected_head)?;
    let reference = crate::workspace::native_path(request.expected_branch.clone())
        .map_err(|_| unverifiable())?;
    let branch = reference
        .as_os_str()
        .as_bytes()
        .strip_prefix(b"refs/heads/")
        .filter(|name| !name.is_empty())
        .ok_or_else(invalid_upstream)?;
    verify_head(read, &request.expected_branch, expected)?;
    let upstream = pull_upstream(read, branch)?;
    let fetch = FetchPlan::prepare(read, root, &upstream.remote)?;
    let tracking = fetch.tracking_ref(&upstream.source)?;
    verify_selection()?;
    verify_head(read, &request.expected_branch, expected)?;
    fetch.run(read, credential, fetch_deadline, cancelled)?;

    let deadline = Instant::now() + GIT_MUTATION_TIMEOUT;
    check_ready(deadline, cancelled)?;
    let fresh = open(read.root)?;
    if fresh.layout != read.layout {
        return Err(unverifiable());
    }
    if pull_upstream(&fresh, branch)? != upstream
        || FetchPlan::prepare(&fresh, root, &upstream.remote)? != fetch
    {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git upstream configuration changed during Fetch",
        ));
    }
    let target = tracking_commit(&fresh, &tracking)?;
    run_fast_forward(
        &fresh,
        &reference,
        target,
        || {
            verify_selection()?;
            verify_head(&fresh, &request.expected_branch, expected)
        },
        deadline,
        cancelled,
    )
}

fn run_fast_forward(
    read: &RepositoryRead<'_>,
    reference: &Path,
    target: gix::ObjectId,
    verify_observation: impl FnOnce() -> Result<(), RpcError>,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    verify_merge_metadata(read, reference)?;
    let mut command = isolated_merge_command(read);
    command
        .args([
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-edit",
            "--no-stat",
            "--strategy=ort",
            "--",
        ])
        .arg(format!("{target}^{{commit}}"));
    verify_observation()?;
    run_git_mutation_command(
        command,
        deadline,
        cancelled,
        "Git could not fast-forward the branch. Check for divergent history or conflicting local changes.",
    )
}

pub(super) fn verify_merge_metadata(
    read: &RepositoryRead<'_>,
    reference: &Path,
) -> Result<(), RpcError> {
    verify_exact_path(&read.layout.common, reference)?;
    verify_reflog(&read.layout.common, reference)?;
    verify_exact_path(&read.layout.common, &Path::new("logs").join(reference))?;
    for name in ["HEAD", "ORIG_HEAD"] {
        verify_reflog(&read.layout.admin, Path::new(name))?;
        verify_exact_path(&read.layout.admin, &Path::new("logs").join(name))?;
    }
    for name in [
        "ORIG_HEAD",
        "MERGE_HEAD",
        "MERGE_MODE",
        "MERGE_MSG",
        "MERGE_AUTOSTASH",
        "AUTO_MERGE",
        "SQUASH_MSG",
    ] {
        verify_metadata_file(&read.layout.admin.join(name))?;
        verify_exact_path(&read.layout.admin, Path::new(name))?;
    }
    Ok(())
}

pub(super) fn isolated_merge_command(read: &RepositoryRead<'_>) -> Command {
    let mut command = git_mutation_command(read);
    command.args([
        "-c",
        "submodule.recurse=false",
        "-c",
        "rerere.enabled=false",
        "-c",
        "gpg.format=openpgp",
        "-c",
        "gpg.program=/usr/bin/false",
        "-c",
        "gpg.openpgp.program=/usr/bin/false",
    ]);
    command
}

pub(super) fn upstream_configs(
    read: &RepositoryRead<'_>,
    forbidden: &[&str],
) -> Result<(gix::config::File, Option<gix::config::File>), RpcError> {
    let common = git_mutation_config(&read.layout.common, "config", true, forbidden)?
        .ok_or_else(unverifiable)?;
    let worktree = git_mutation_config(&read.layout.admin, "config.worktree", false, forbidden)?;
    let active_worktree = common
        .boolean("extensions.worktreeConfig")
        .map_err(|_| unverifiable())?
        .unwrap_or(false);
    Ok((common, worktree.filter(|_| active_worktree)))
}

fn pull_upstream(read: &RepositoryRead<'_>, branch: &[u8]) -> Result<Upstream, RpcError> {
    let (common, worktree) = merge_configs(read, branch)?;
    configured_upstream(
        std::iter::once(&common).chain(worktree.as_ref()),
        branch,
        invalid_upstream,
    )
}

pub(super) fn merge_configs(
    read: &RepositoryRead<'_>,
    branch: &[u8],
) -> Result<(gix::config::File, Option<gix::config::File>), RpcError> {
    let (common, worktree) = upstream_configs(read, &["filter"])?;
    let configs = std::iter::once(&common).chain(worktree.as_ref());
    let mut verify_signatures = false;
    for config in configs {
        if let Some(enabled) = config
            .boolean("merge.verifySignatures")
            .map_err(|_| unverifiable())?
        {
            verify_signatures = enabled;
        }
        if config
            .sections_by_name("merge")
            .into_iter()
            .flatten()
            .any(|section| {
                section.header().subsection_name().is_some()
                    && !section.body().values("driver").is_empty()
            })
        {
            return Err(error(
                RpcErrorCode::Conflict,
                "Git merge requires configuration without external merge drivers",
            ));
        }
        for section in config.sections_by_name("branch").into_iter().flatten() {
            if section.header().subsection_name() != Some(BStr::new(branch)) {
                continue;
            }
            let body = section.body();
            if !body.values("mergeOptions").is_empty() {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "Git merge requires a branch without custom merge options",
                ));
            }
        }
    }
    if verify_signatures {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git merge cannot verify required commit signatures in the isolated runtime",
        ));
    }
    Ok((common, worktree))
}

pub(super) fn configured_upstream<'a>(
    configs: impl Iterator<Item = &'a gix::config::File>,
    branch: &[u8],
    invalid_upstream: fn() -> RpcError,
) -> Result<Upstream, RpcError> {
    let mut remote = None;
    let mut source = None;
    for config in configs {
        for section in config.sections_by_name("branch").into_iter().flatten() {
            if section.header().subsection_name() != Some(BStr::new(branch)) {
                continue;
            }
            let body = section.body();
            for value in body.values("remote") {
                remote = Some(
                    std::str::from_utf8(value.as_ref())
                        .map_err(|_| invalid_upstream())?
                        .to_owned(),
                );
            }
            for value in body.values("merge") {
                if source.replace(value.to_vec()).is_some() {
                    return Err(invalid_upstream());
                }
            }
        }
    }
    let remote = remote
        .filter(|name| {
            FetchRemoteRequest {
                remote: Some(name.clone()),
            }
            .valid()
        })
        .ok_or_else(invalid_upstream)?;
    let source = source
        .filter(|name| {
            name.starts_with(b"refs/heads/")
                && gix::validate::reference::name(BStr::new(name)).is_ok()
        })
        .ok_or_else(invalid_upstream)?;
    Ok(Upstream { remote, source })
}

pub(super) fn verify_head(
    read: &RepositoryRead<'_>,
    expected_branch: &FilePath,
    expected: gix::ObjectId,
) -> Result<(), RpcError> {
    let (tip, branch) = read_head(read)?;
    if tip != Some(expected) || branch.as_ref() != Some(expected_branch) {
        return Err(error(
            RpcErrorCode::Conflict,
            "Git checkout changed after the displayed branch was observed",
        ));
    }
    Ok(())
}

fn tracking_commit(read: &RepositoryRead<'_>, tracking: &OsStr) -> Result<gix::ObjectId, RpcError> {
    let name = BStr::new(tracking.as_bytes());
    let reference = read
        .repo
        .try_find_reference(name)
        .map_err(|_| unverifiable())?
        .filter(|reference| reference.name().as_bstr() == name)
        .ok_or_else(|| {
            error(
                RpcErrorCode::Gone,
                "Git did not fetch the configured upstream branch",
            )
        })?;
    let id = reference.try_id().ok_or_else(unverifiable)?;
    commit_id(&read.repo, &id.to_string())
}

fn invalid_upstream() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git fast-forward requires one configured remote branch as upstream",
    )
}
