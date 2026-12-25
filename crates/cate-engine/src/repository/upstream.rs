//! Which remote branch a local branch belongs to, and which one new work
//! starts from (legacy `upstreamOf` and `defaultBase`).

use super::{
    MAX_GIT_METADATA_BYTES, RepositoryRead,
    user_git::{Patience, UserGit},
};
use cate_protocol::RpcError;
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::{OsStrExt, OsStringExt},
    sync::atomic::AtomicBool,
};

const BRANCHES: &str = "refs/heads/";
/// A checkout made from a pull request is on a branch of Cate's own name.
pub(super) const PULL_REQUEST_PREFIX: &str = "cate-pr-";

/// Whether the branch `short` goes to `reference` on its remote. A branch that
/// follows another name only started there, like one made from `origin/main`.
pub(super) fn is_own(short: &[u8], reference: &[u8]) -> bool {
    reference.strip_prefix(BRANCHES.as_bytes()) == Some(short)
        || short.starts_with(PULL_REQUEST_PREFIX.as_bytes())
}

/// The remote branch a local branch is pushed to and measured against.
pub(super) struct Upstream {
    /// A configured remote, or the address of a fork.
    pub(super) remote: OsString,
    /// The full name on the remote.
    pub(super) reference: OsString,
    /// `origin/topic`, the copy a fetch keeps. A fork without a remote has none.
    pub(super) tracking: Option<String>,
}

impl Upstream {
    /// None when `short` has none of its own, or the remote's branch is gone.
    pub(super) fn of(
        git: &UserGit,
        read: &RepositoryRead<'_>,
        short: &OsStr,
        patience: &Patience,
        cancelled: &AtomicBool,
    ) -> Result<Option<Self>, RpcError> {
        let output = |arguments: &[&OsStr], refusal| {
            let mut command = git.command(read);
            command.args(arguments);
            UserGit::output(
                command,
                MAX_GIT_METADATA_BYTES as usize,
                patience.clone(),
                cancelled,
                refusal,
            )
        };
        let config = output(
            &["config", "--null", "--list"].map(OsStr::new),
            "Git could not read its configuration.",
        )?;
        // As with `git config --get`, the last value counts.
        let value = |key: &str| {
            let name = [b"branch.", short.as_bytes(), b".", key.as_bytes()].concat();
            config
                .split(|byte| *byte == 0)
                .filter_map(|entry| entry.strip_prefix(name.as_slice())?.strip_prefix(b"\n"))
                .next_back()
                .filter(|value| !value.is_empty())
                .map(|value| OsString::from_vec(value.to_vec()))
        };
        let (Some(remote), Some(reference)) = (value("remote"), value("merge")) else {
            return Ok(None);
        };
        if remote == "." || !is_own(short.as_bytes(), reference.as_bytes()) {
            return Ok(None);
        }
        let mut local = OsString::from(BRANCHES);
        local.push(short);
        let tracking = output(
            &[
                OsStr::new("for-each-ref"),
                OsStr::new("--format=%(upstream)%00%(upstream:track,nobracket)"),
                &local,
            ],
            "Git could not read the upstream branch.",
        )?;
        let mut fields = tracking.trim_ascii_end().split(|byte| *byte == 0);
        let tracking = fields
            .next()
            .and_then(|name| std::str::from_utf8(name).ok())
            .and_then(|name| name.strip_prefix("refs/remotes/"))
            .map(str::to_owned);
        if fields.next() == Some(b"gone") {
            return Ok(None);
        }
        Ok(Some(Self {
            remote,
            reference,
            tracking,
        }))
    }
}

/// The full name of the branch new work starts from: `origin`'s default branch,
/// else its or the local `main` or `master`.
pub(super) fn default_base(
    git: &UserGit,
    read: &RepositoryRead<'_>,
    patience: &Patience,
    cancelled: &AtomicBool,
) -> Result<Option<OsString>, RpcError> {
    const HEAD: &str = "refs/remotes/origin/HEAD";
    const KNOWN: [&str; 4] = [
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/heads/main",
        "refs/heads/master",
    ];
    let mut command = git.command(read);
    command
        .args(["for-each-ref", "--format=%(refname)%00%(symref)", HEAD])
        .args(KNOWN);
    // Git leaves out a HEAD whose branch was renamed or pruned.
    let listed = UserGit::output(
        command,
        MAX_GIT_METADATA_BYTES as usize,
        patience.clone(),
        cancelled,
        "Git could not read the default branch.",
    )?;
    let listed: Vec<_> = listed
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let end = line.iter().position(|byte| *byte == 0)?;
            Some((&line[..end], &line[end + 1..]))
        })
        .collect();
    let head = listed
        .iter()
        .find(|(name, target)| *name == HEAD.as_bytes() && !target.is_empty())
        .map(|(_, target)| *target);
    let known = || {
        KNOWN
            .iter()
            .map(|name| name.as_bytes())
            .find(|name| listed.iter().any(|(listed, _)| listed == name))
    };
    Ok(head
        .or_else(known)
        .map(|name| OsStr::from_bytes(name).to_owned()))
}
