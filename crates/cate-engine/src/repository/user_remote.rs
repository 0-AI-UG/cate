//! Fetch, Pull and Push with the user's own Git, which knows their remotes,
//! SSH setup, credential helpers and hooks. Fetch and Pull use the remote named
//! `origin`, Fetch without one the remote Git would take, Push the upstream of the branch.

use super::{
    RepositoryRead,
    branch_mutation::{check_ready, verify_result},
    comparison::commit_id,
    error,
    pull::verify_head,
    pull_request::GitHubCredential,
    upstream::Upstream,
    user_git::{GitCommand, Patience, UserGit},
    worktrees::SelectedIndexCheckout,
};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::PullFastForwardRequest};
use reqwest::Url;
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const MAX_URL_BYTES: usize = 4096;
const MAX_REMOTES_BYTES: usize = 64 * 1024;
const ORIGIN: &str = "origin";
const BRANCHES: &str = "refs/heads";

pub(super) struct Transfer<'a> {
    pub(super) git: &'a UserGit,
    pub(super) credential: Option<&'a GitHubCredential>,
    pub(super) patience: Patience,
    pub(super) cancelled: &'a AtomicBool,
}

impl Transfer<'_> {
    /// From `remote`, else from `origin`, else from the remote Git takes by
    /// itself. Without any remote there is nothing to do.
    pub(super) fn fetch(&self, root: &Path, remote: Option<&str>) -> Result<(), RpcError> {
        let read = open(root)?;
        let mut names = Vec::new();
        if remote.is_none() {
            let mut command = self.git.command(&read);
            command.arg("remote");
            let listed = UserGit::output(
                command,
                MAX_REMOTES_BYTES,
                self.patience.clone(),
                self.cancelled,
                "Git could not read the remotes.",
            )?;
            names = listed
                .split(|byte| *byte == b'\n')
                .filter(|name| !name.is_empty())
                .map(|name| OsStr::from_bytes(name).to_owned())
                .collect();
            if names.is_empty() {
                return Ok(());
            }
        }
        let origin = names.iter().any(|name| name == ORIGIN).then_some(ORIGIN);
        let remote = remote.or(origin).map(OsStr::new);
        let known = remote.or(match names.as_slice() {
            [only] if !only.as_bytes().starts_with(b"-") => Some(only.as_os_str()),
            _ => None,
        });
        let mut command = match known {
            Some(remote) => self.command(&read, remote, false)?,
            None => self.git.command(&read),
        };
        command.args(["fetch", "--prune"]).args(remote);
        read.verify()?;
        self.run(command, "Git could not fetch.")
    }

    /// Fetch one commit, without moving any branch.
    pub(super) fn fetch_commit(
        &self,
        root: &Path,
        remote: &str,
        commit: &str,
    ) -> Result<(), RpcError> {
        let read = open(root)?;
        let mut command = self.command(&read, remote.as_ref(), false)?;
        command.args(["fetch", remote, commit]);
        read.verify()?;
        self.run(command, "Git could not fetch.")
    }

    pub(super) fn pull(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
    ) -> Result<(), RpcError> {
        let arguments = ["pull", ORIGIN].map(OsStr::new);
        let refusal = "Git could not pull.";
        self.in_checkout(
            root,
            storage,
            displayed,
            ORIGIN.as_ref(),
            &arguments,
            refusal,
        )
        .map(drop)
    }

    /// Push the displayed branch to its own upstream, which for a checkout made
    /// from a pull request is the pull request's branch. One without an
    /// upstream goes to `origin` under its own name. Answers where its checkout
    /// is.
    pub(super) fn push(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
    ) -> Result<PathBuf, RpcError> {
        let branch = branch(displayed)?;
        let short = branch.strip_prefix(BRANCHES).expect("a local branch");
        let upstream = {
            let selected = self.selected(root, storage, displayed)?;
            let read = match &selected {
                Some(selected) => selected.repository()?,
                None => open(root)?,
            };
            let short = short.as_os_str();
            Upstream::of(self.git, &read, short, &self.patience, self.cancelled)?
        };
        let Some(upstream) = upstream else {
            return self.publish(root, storage, displayed);
        };
        // Git would read it as an option.
        if upstream.remote.as_bytes().starts_with(b"-") {
            return Err(error(
                RpcErrorCode::Conflict,
                "The remote configured for this branch has an invalid name.",
            ));
        }
        if !Path::new(&upstream.reference).starts_with(BRANCHES) {
            return Err(error(
                RpcErrorCode::Conflict,
                "This pull request comes from a fork that does not accept pushes from here.",
            ));
        }
        let mut refspec = branch.into_os_string();
        refspec.push(":");
        refspec.push(&upstream.reference);
        let remote = &upstream.remote;
        let arguments = [OsStr::new("push"), remote, &refspec];
        let refusal = "Git could not push.";
        self.in_checkout(root, storage, displayed, remote, &arguments, refusal)
    }

    /// Push the displayed branch to `origin` under its own name and follow it
    /// there.
    pub(super) fn publish(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
    ) -> Result<PathBuf, RpcError> {
        let branch = branch(displayed)?;
        let mut refspec = branch.clone().into_os_string();
        refspec.push(":");
        refspec.push(&branch);
        let arguments = [
            OsStr::new("push"),
            OsStr::new("--set-upstream"),
            OsStr::new(ORIGIN),
            &refspec,
        ];
        let refusal = "Git could not push.";
        self.in_checkout(
            root,
            storage,
            displayed,
            ORIGIN.as_ref(),
            &arguments,
            refusal,
        )
    }

    fn selected<'b>(
        &self,
        root: &'b Path,
        storage: &'b Path,
        displayed: &'b PullFastForwardRequest,
    ) -> Result<Option<SelectedIndexCheckout<'b>>, RpcError> {
        displayed
            .checkout
            .as_ref()
            .map(|selection| SelectedIndexCheckout::open(root, storage, selection))
            .transpose()
    }

    /// Start only while the checkout still shows the displayed branch and commit.
    fn in_checkout(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
        remote: &OsStr,
        arguments: &[&OsStr],
        refusal: &str,
    ) -> Result<PathBuf, RpcError> {
        check_ready(self.patience.deadline, self.cancelled)?;
        let selected = self.selected(root, storage, displayed)?;
        let read = match &selected {
            Some(selected) => selected.repository()?,
            None => open(root)?,
        };
        let mut command = self.command(&read, remote, arguments[0] == "push")?;
        command.args(arguments);
        if let Some(selected) = &selected {
            selected.verify()?;
        }
        read.verify()?;
        let expected = commit_id(&read.repo, &displayed.expected_head)?;
        verify_head(&read, &displayed.expected_branch, expected)?;
        self.run(command, refusal)?;
        verify_result(
            root,
            storage,
            displayed.checkout.as_ref(),
            &read.layout,
            Some(&displayed.expected_branch),
        )?;
        Ok(read.root.to_owned())
    }

    /// Git, with the runtime's own GitHub credential when it was given one for
    /// this remote. It then replaces the user's helpers, which would store it.
    fn command(
        &self,
        read: &RepositoryRead<'_>,
        remote: &OsStr,
        push: bool,
    ) -> Result<GitCommand, RpcError> {
        let Some(credential) = self.credential else {
            return Ok(self.git.command(read));
        };
        let mut command = self.git.command(read);
        command.args(["remote", "get-url"]);
        if push {
            command.arg("--push");
        }
        command.arg(remote);
        let url = match UserGit::output(
            command,
            MAX_URL_BYTES,
            self.patience.clone(),
            self.cancelled,
            "Git could not read the remote's address.",
        ) {
            // The upstream of a fork's branch is an address itself.
            Err(cause) if cause.code == RpcErrorCode::Conflict => remote.as_bytes().to_vec(),
            read => read?,
        };
        let url = std::str::from_utf8(&url).ok().map(str::trim).filter(|url| {
            Url::parse(url).is_ok_and(|url| credential.https_remote_for(&url).is_some())
        });
        let Some(url) = url else {
            return Ok(self.git.command(read));
        };
        let mut command = self.git.authenticated_command(read);
        command.args(["-c", "credential.helper=", "-c", "http.sslVerify=true"]);
        credential.configure_git(&mut command, url)?;
        Ok(command)
    }

    fn run(&self, command: GitCommand, refusal: &str) -> Result<(), RpcError> {
        UserGit::transfer(command, self.patience.clone(), self.cancelled)?
            .map_err(|failed| failed.everything(refusal))
    }
}

fn branch(displayed: &PullFastForwardRequest) -> Result<PathBuf, RpcError> {
    crate::workspace::native_path(displayed.expected_branch.clone())
        .ok()
        .filter(|branch| branch.starts_with(BRANCHES) && branch != Path::new(BRANCHES))
        .ok_or_else(|| error(RpcErrorCode::InvalidRequest, "invalid Git branch"))
}

fn open(root: &Path) -> Result<RepositoryRead<'_>, RpcError> {
    RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))
}
