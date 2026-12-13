use super::{
    RepositoryRead,
    branch_mutation::{
        GIT_MUTATION_TIMEOUT, check_ready, git_mutation_config, mutation_command, read_head,
        run_mutation, verify_reflog, verify_result,
    },
    comparison::commit_id,
    error, unverifiable,
    user_git::{HostedGit, Patience, UserGit},
    verify_metadata_file,
    worktrees::SelectedIndexCheckout,
};
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{
        StashOperation, StashRequest, StashState, StashStateRequest, WorktreeRepositorySelection,
    },
};
use gix::bstr::BStr;
use std::{path::Path, sync::atomic::AtomicBool, time::Instant};

const STASH_REF: &str = "refs/stash";

pub(super) fn read(
    root: &Path,
    storage: &Path,
    request: StashStateRequest,
    cancelled: &AtomicBool,
) -> Result<StashState, RpcError> {
    if !request.valid() {
        return Err(invalid_request());
    }
    let deadline = Instant::now() + GIT_MUTATION_TIMEOUT;
    with_checkout(root, storage, request.checkout.as_ref(), |read| {
        check_ready(deadline, cancelled)?;
        observe(read, request.checkout.clone())
    })
}

pub(super) fn apply(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: StashRequest,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() {
        return Err(invalid_request());
    }
    let git = git.as_deref();
    let patience = Patience::new(git, GIT_MUTATION_TIMEOUT);
    check_ready(patience.deadline, cancelled)?;
    let expected = &request.observation;
    with_checkout(root, storage, expected.checkout.as_ref(), |read| {
        verify_mutation_paths(read, git)?;
        let actual = observe(read, expected.checkout.clone())?;
        if actual.branch != expected.branch
            || !same_oid(actual.head.as_deref(), expected.head.as_deref())
            || !same_oid(actual.top.as_deref(), expected.top.as_deref())
        {
            return Err(error(
                RpcErrorCode::Conflict,
                "Git checkout or stash changed since it was opened",
            ));
        }
        if let Some(branch) = actual.branch {
            let reference = crate::workspace::native_path(branch).map_err(|_| unverifiable())?;
            if !reference.starts_with("refs/heads") || reference == Path::new("refs/heads") {
                return Err(unverifiable());
            }
            verify_reflog(&read.layout.common, &reference)?;
        }
        let mut command = mutation_command(read, git);
        if git.is_none() {
            command
                .env("GIT_AUTHOR_NAME", "Cate")
                .env("GIT_AUTHOR_EMAIL", "cate@localhost")
                .args([
                    "-c",
                    "submodule.recurse=false",
                    "-c",
                    "rerere.enabled=false",
                    "-c",
                    "rerere.autoupdate=false",
                ]);
        }
        command.arg("stash");
        let refusal = match request.operation {
            StashOperation::Save { message } => {
                command.args(["push", "--quiet"]);
                if let Some(message) = message {
                    command.arg("--message").arg(message);
                }
                "Git could not save the stash. Refresh the repository to check the resulting state."
            }
            StashOperation::Pop => {
                command.args(["pop", "--quiet", "refs/stash@{0}"]);
                "Git could not pop the stash. Refresh to check the stash and any working changes."
            }
        };
        run_mutation(command, git, patience, cancelled, refusal)?;
        verify_result(
            root,
            storage,
            expected.checkout.as_ref(),
            &read.layout,
            expected.branch.as_ref(),
        )
    })
}

fn with_checkout<T>(
    root: &Path,
    storage: &Path,
    checkout: Option<&WorktreeRepositorySelection>,
    operation: impl FnOnce(&RepositoryRead<'_>) -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    if let Some(selection) = checkout {
        let selected = SelectedIndexCheckout::open(root, storage, selection)?;
        let read = selected.repository()?;
        selected.verify()?;
        operation(&read)
    } else {
        let read = RepositoryRead::open(root)?
            .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
        operation(&read)
    }
}

fn observe(
    read: &RepositoryRead<'_>,
    checkout: Option<WorktreeRepositorySelection>,
) -> Result<StashState, RpcError> {
    read.verify()?;
    let (head, branch) = read_head(read)?;
    let top = stash_top(read)?;
    Ok(StashState {
        checkout,
        head: head.map(|id| id.to_string()),
        branch,
        top,
    })
}

fn stash_top(read: &RepositoryRead<'_>) -> Result<Option<String>, RpcError> {
    let reference = Path::new(STASH_REF);
    verify_reflog(&read.layout.common, reference)?;
    verify_metadata_file(&read.layout.common.join("logs").join(reference))?;
    let Some(reference) = read
        .repo
        .try_find_reference(STASH_REF)
        .map_err(|_| unverifiable())?
        .filter(|reference| reference.name().as_bstr() == BStr::new(STASH_REF.as_bytes()))
    else {
        return Ok(None);
    };
    let id = reference.try_id().ok_or_else(unverifiable)?;
    let selected = read
        .repo
        .rev_parse_single(BStr::new(b"refs/stash@{0}"))
        .map_err(|_| unverifiable())?;
    if id.detach() != selected.detach() {
        return Err(unverifiable());
    }
    let id = id.to_string();
    commit_id(&read.repo, &id)?;
    Ok(Some(id))
}

fn verify_mutation_paths(read: &RepositoryRead<'_>, git: Option<&UserGit>) -> Result<(), RpcError> {
    let configs = [
        (&read.layout.common, "config", true),
        (&read.layout.admin, "config.worktree", false),
    ];
    // The user's Git runs the filters and merge drivers they set up.
    for (root, name, required) in configs.into_iter().filter(|_| git.is_none()) {
        let config = git_mutation_config(root, name, required, &["filter"])?;
        if config
            .as_ref()
            .and_then(|config| config.sections_by_name("merge"))
            .into_iter()
            .flatten()
            .any(|section| {
                section.header().subsection_name().is_some()
                    && !section.body().values("driver").is_empty()
            })
        {
            return Err(error(
                RpcErrorCode::Conflict,
                "Git stash requires configuration without external merge drivers",
            ));
        }
    }
    for reference in ["HEAD", "ORIG_HEAD"] {
        verify_reflog(&read.layout.admin, Path::new(reference))?;
    }
    verify_metadata_file(&read.layout.admin.join("ORIG_HEAD"))?;
    Ok(())
}

fn same_oid(actual: Option<&str>, expected: Option<&str>) -> bool {
    match (actual, expected) {
        (Some(actual), Some(expected)) => actual.eq_ignore_ascii_case(expected),
        (actual, expected) => actual == expected,
    }
}

fn invalid_request() -> RpcError {
    error(RpcErrorCode::InvalidRequest, "invalid Git stash request")
}
