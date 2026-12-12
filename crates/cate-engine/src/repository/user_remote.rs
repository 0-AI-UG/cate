//! Fetch, Pull and Push with the user's own Git, which knows their remotes,
//! SSH setup, credential helpers and hooks. Like Electron, all three use the
//! remote named `origin` and leave the rest to Git's configuration.

use super::{
    RepositoryRead, branch_mutation::check_ready, comparison::commit_id, error, pull::verify_head,
    pull_request::GitHubCredential, user_git::UserGit, worktrees::SelectedIndexCheckout,
};
use cate_protocol::{RpcError, RpcErrorCode, repository_rpc::PullFastForwardRequest};
use reqwest::Url;
use std::{path::Path, process::Command, sync::atomic::AtomicBool, time::Instant};

const MAX_URL_BYTES: usize = 4096;

pub(super) struct Transfer<'a> {
    pub(super) git: &'a UserGit,
    pub(super) credential: Option<&'a GitHubCredential>,
    pub(super) deadline: Instant,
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

    pub(super) fn pull(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
    ) -> Result<(), RpcError> {
        self.in_checkout(root, storage, displayed, "pull", "Git could not pull.")
    }

    pub(super) fn push(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
    ) -> Result<(), RpcError> {
        self.in_checkout(root, storage, displayed, "push", "Git could not push.")
    }

    /// Start only while the checkout still shows the displayed branch and commit.
    fn in_checkout(
        &self,
        root: &Path,
        storage: &Path,
        displayed: &PullFastForwardRequest,
        operation: &str,
        refusal: &str,
    ) -> Result<(), RpcError> {
        check_ready(self.deadline, self.cancelled)?;
        let selected = displayed
            .checkout
            .as_ref()
            .map(|selection| SelectedIndexCheckout::open(root, storage, selection))
            .transpose()?;
        let read = match &selected {
            Some(selected) => selected.repository()?,
            None => open(root)?,
        };
        let address: &[&str] = match operation {
            "push" => &["get-url", "--push", "origin"],
            _ => &["get-url", "origin"],
        };
        let mut command = self.command(&read, address)?;
        command.args([operation, "origin"]);
        if let Some(selected) = &selected {
            selected.verify()?;
        }
        read.verify()?;
        let expected = commit_id(&read.repo, &displayed.expected_head)?;
        verify_head(&read, &displayed.expected_branch, expected)?;
        self.run(command, refusal)
    }

    /// Git, with the runtime's own GitHub credential when it was given one for
    /// this remote. It then replaces the user's helpers, which would store it.
    fn command(&self, read: &RepositoryRead<'_>, address: &[&str]) -> Result<Command, RpcError> {
        let Some(credential) = self.credential else {
            return Ok(self.git.command(read));
        };
        let mut command = self.git.command(read);
        command.arg("remote").args(address);
        let url = UserGit::output(
            command,
            MAX_URL_BYTES,
            self.deadline,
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

    fn run(&self, command: Command, refusal: &str) -> Result<(), RpcError> {
        UserGit::transfer(command, self.deadline, self.cancelled)?
            .map_err(|failed| failed.everything(refusal))
    }
}

fn open(root: &Path) -> Result<RepositoryRead<'_>, RpcError> {
    RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))
}
