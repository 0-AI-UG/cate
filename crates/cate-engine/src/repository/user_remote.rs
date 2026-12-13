//! Fetch, Pull and Push with the user's own Git, which knows their remotes,
//! SSH setup, credential helpers and hooks. Like Electron, all three use the
//! remote named `origin` and leave the rest to Git's configuration.

use super::{
    RepositoryRead,
    branch_mutation::{check_ready, verify_result},
    comparison::commit_id,
    error,
    pull::verify_head,
    pull_request::GitHubCredential,
    user_git::{GitCommand, Patience, UserGit},
    worktrees::SelectedIndexCheckout,
};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::PullFastForwardRequest};
use reqwest::Url;
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const MAX_URL_BYTES: usize = 4096;

pub(super) struct Transfer<'a> {
    pub(super) git: &'a UserGit,
    pub(super) credential: Option<&'a GitHubCredential>,
    pub(super) patience: Patience,
    pub(super) cancelled: &'a AtomicBool,
}

impl Transfer<'_> {
    pub(super) fn fetch(&self, root: &Path, remote: &str) -> Result<(), RpcError> {
        let read = open(root)?;
        let mut command = self.command(&read, &["get-url", remote])?;
        command.args(["fetch", "--prune", remote]);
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
        let mut command = self.command(&read, &["get-url", remote])?;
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
        let arguments = ["pull", "origin"].map(OsStr::new);
        self.in_checkout(root, storage, displayed, &arguments, "Git could not pull.")
            .map(drop)
    }

    pub(super) fn push(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
    ) -> Result<(), RpcError> {
        let arguments = ["push", "origin"].map(OsStr::new);
        self.in_checkout(root, storage, displayed, &arguments, "Git could not push.")
            .map(drop)
    }

    /// Push the displayed branch to `origin` under its own name, also one that
    /// has no upstream yet. Answers where its checkout is.
    pub(super) fn publish(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
        set_upstream: bool,
    ) -> Result<PathBuf, RpcError> {
        let branch = crate::workspace::native_path(displayed.expected_branch.clone())
            .ok()
            .filter(|branch| branch.starts_with("refs/heads"))
            .ok_or_else(|| error(RpcErrorCode::InvalidRequest, "invalid Git branch"))?;
        let mut refspec = branch.clone().into_os_string();
        refspec.push(":");
        refspec.push(&branch);
        let mut arguments = vec![OsStr::new("push")];
        if set_upstream {
            arguments.push(OsStr::new("--set-upstream"));
        }
        arguments.extend([OsStr::new("origin"), &refspec]);
        self.in_checkout(root, storage, displayed, &arguments, "Git could not push.")
    }

    /// Start only while the checkout still shows the displayed branch and commit.
    fn in_checkout(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
        arguments: &[&OsStr],
        refusal: &str,
    ) -> Result<PathBuf, RpcError> {
        check_ready(self.patience.deadline, self.cancelled)?;
        let selected = displayed
            .checkout
            .as_ref()
            .map(|selection| SelectedIndexCheckout::open(root, storage, selection))
            .transpose()?;
        let read = match &selected {
            Some(selected) => selected.repository()?,
            None => open(root)?,
        };
        let address: &[&str] = match arguments.first() {
            Some(operation) if *operation == "push" => &["get-url", "--push", "origin"],
            _ => &["get-url", "origin"],
        };
        let mut command = self.command(&read, address)?;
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
    fn command(&self, read: &RepositoryRead<'_>, address: &[&str]) -> Result<GitCommand, RpcError> {
        let Some(credential) = self.credential else {
            return Ok(self.git.command(read));
        };
        let mut command = self.git.command(read);
        command.arg("remote").args(address);
        let url = UserGit::output(
            command,
            MAX_URL_BYTES,
            self.patience.clone(),
            self.cancelled,
            "Git could not read the remote's address.",
        )?;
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

fn open(root: &Path) -> Result<RepositoryRead<'_>, RpcError> {
    RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))
}
