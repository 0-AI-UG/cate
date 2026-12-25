use super::{
    RepositoryRead,
    branch_mutation::{
        check_ready, run_git_mutation_command, safe_reference, verify_exact_path, verify_reflog,
    },
    comparison::commit_id,
    error,
    fetch::{FETCH_TIMEOUT, bare_repository, endpoint, transport_command},
    pull::{configured_upstream, upstream_configs, verify_head},
    pull_request::GitHubCredential,
    unverifiable,
    upstream::is_own,
    user_git::HostedGit,
    user_remote::Transfer,
    worktrees::SelectedIndexCheckout,
};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::PushBranchRequest};
use gix::bstr::BStr;
use reqwest::Url;
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::Path,
    sync::atomic::AtomicBool,
    time::Instant,
};

const RECEIVE_PACK: &str = "--receive-pack=/usr/bin/git -c core.hooksPath=/dev/null \
                           -c receive.autogc=false -c receive.updateServerInfo=false receive-pack";

pub(super) fn push(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    request: PushBranchRequest,
    credential: Option<&GitHubCredential>,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    if !request.valid() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git push request",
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
        .push(root, storage, &request)
        .map(drop);
    }
    let selected = request
        .checkout
        .as_ref()
        .map(|selection| SelectedIndexCheckout::open(root, storage, selection))
        .transpose()?;
    let read = match &selected {
        Some(selected) => selected.repository()?,
        None => RepositoryRead::open(root)?
            .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?,
    };

    let expected = commit_id(&read.repo, &request.expected_head)?;
    verify_head(&read, &request.expected_branch, expected)?;
    let reference = crate::workspace::native_path(request.expected_branch.clone())
        .map_err(|_| unverifiable())?;
    let branch = reference
        .as_os_str()
        .as_bytes()
        .strip_prefix(b"refs/heads/")
        .filter(|name| !name.is_empty())
        .ok_or_else(invalid_upstream)?;
    let (common, worktree) = upstream_configs(&read, &["credential", "http", "url", "protocol"])?;
    let configs = std::iter::once(&common).chain(worktree.as_ref());
    let upstream = configured_upstream(configs.clone(), branch, invalid_upstream)?;
    // A branch that follows the one it started from never goes there.
    if !is_own(branch, &upstream.source) || !safe_reference(&upstream.source) {
        return Err(invalid_upstream());
    }
    verify_push_signing(configs.clone())?;
    let (url, remotes) = push_endpoint(root, configs, &upstream.remote)?;
    let local = url.scheme() == "file";
    if local {
        verify_receiver(&url, &upstream.source)?;
    } else if credential
        .and_then(|credential| credential.https_remote_for(&url))
        .is_none()
    {
        return Err(error(
            RpcErrorCode::Unauthorized,
            "Git push requires a runtime credential for the configured GitHub HTTPS repository",
        ));
    }
    let (mut command, remote) = transport_command(&read, &url, &remotes, credential)?;
    // Git can match a bare hexadecimal source as a ref name before resolving
    // it as an object ID. The commit expression makes the captured ID explicit.
    let mut refspec = format!("{expected}^{{commit}}:").into_bytes();
    refspec.extend_from_slice(&upstream.source);
    command.args([
        "-c",
        "push.negotiate=false",
        "-c",
        "push.pushOption=",
        "push",
        "--no-follow-tags",
        "--recurse-submodules=no",
        "--no-signed",
        "--no-verify",
    ]);
    if local {
        command.arg(RECEIVE_PACK);
    }
    command
        .args(["--", remote.as_str()])
        .arg(OsString::from_vec(refspec));
    if let Some(selected) = &selected {
        selected.verify()?;
    }
    read.verify()?;
    verify_head(&read, &request.expected_branch, expected)?;
    run_git_mutation_command(
        command,
        deadline,
        cancelled,
        "Git refused to push the configured upstream. Check for divergent history, branch protection, or insufficient remote permissions.",
    )
}

fn push_endpoint<'a>(
    root: &Path,
    configs: impl Iterator<Item = &'a gix::config::File>,
    remote: &str,
) -> Result<(Url, Vec<Vec<u8>>), RpcError> {
    let mut remotes = Vec::new();
    let mut urls = Vec::new();
    let mut push_urls = Vec::new();
    for config in configs {
        for section in config.sections_by_name("remote").into_iter().flatten() {
            let Some(name) = section.header().subsection_name() else {
                continue;
            };
            let name: &[u8] = name.as_ref();
            remotes.push(name.to_vec());
            if name == remote.as_bytes() {
                urls.extend(
                    section
                        .body()
                        .values("url")
                        .into_iter()
                        .map(|value| value.to_vec()),
                );
                push_urls.extend(
                    section
                        .body()
                        .values("pushurl")
                        .into_iter()
                        .map(|value| value.to_vec()),
                );
            }
        }
    }
    let selected = if push_urls.is_empty() {
        &urls
    } else {
        &push_urls
    };
    let [raw] = selected.as_slice() else {
        return Err(invalid_endpoint());
    };
    let url = endpoint(root, raw).map_err(|cause| {
        if cause.code == RpcErrorCode::Conflict {
            invalid_endpoint()
        } else {
            cause
        }
    })?;
    Ok((url, remotes))
}

fn verify_push_signing<'a>(
    configs: impl DoubleEndedIterator<Item = &'a gix::config::File>,
) -> Result<(), RpcError> {
    for config in configs.rev() {
        // Git also supports "if-asked", which the boolean parser rejects.
        match config.boolean("push.gpgSign") {
            Ok(None) => continue,
            Ok(Some(false)) => break,
            Ok(Some(true)) | Err(_) => {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "Git push cannot use configured push signing in the isolated runtime",
                ));
            }
        }
    }
    Ok(())
}

fn verify_receiver(url: &Url, destination: &[u8]) -> Result<(), RpcError> {
    let path = url.to_file_path().map_err(|_| invalid_endpoint())?;
    let receiver = bare_repository(&path)?;
    let destination = Path::new(OsStr::from_bytes(destination));
    verify_exact_path(&path, destination)?;
    if let Some(reference) = receiver
        .try_find_reference(BStr::new(destination.as_os_str().as_bytes()))
        .map_err(|_| unverifiable())?
        && (reference.name().as_bstr() != BStr::new(destination.as_os_str().as_bytes())
            || reference.try_id().is_none())
    {
        return Err(unverifiable());
    }
    for reference in [destination, Path::new("HEAD")] {
        verify_reflog(&path, reference)?;
        verify_exact_path(&path, &Path::new("logs").join(reference))?;
    }
    Ok(())
}

fn invalid_upstream() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git push requires one configured remote branch as upstream",
    )
}

fn invalid_endpoint() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git push requires one verified GitHub HTTPS URL or a confined bare repository",
    )
}
