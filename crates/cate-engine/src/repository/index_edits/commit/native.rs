//! The parts of `git commit` that follow the user's setup: who they are, how
//! the message is cleaned, and the commit object with their signature. The
//! caller decides which tree is committed and publishes the result.

use super::{hooks::PrivateFolder, unverifiable};
use crate::repository::{
    RepositoryRead, error,
    user_git::{Patience, UserGit},
};
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{MAX_COMMIT_MESSAGE_BYTES, valid_commit_message},
};
use gix::{ObjectId, actor::Signature, objs::Commit};
use std::{process::Command, sync::atomic::AtomicBool};

const MAX_ANSWER_BYTES: usize = 16 * 1024;

/// One commit with the user's Git, within one `patience` for all of it.
pub(super) struct NativeCommit<'a> {
    pub(super) git: &'a UserGit,
    pub(super) read: &'a RepositoryRead<'a>,
    pub(super) patience: Patience,
    pub(super) cancelled: &'a AtomicBool,
}

impl NativeCommit<'_> {
    fn ask(&self, args: &[&str], limit: usize, refusal: &str) -> Result<Vec<u8>, RpcError> {
        let mut command = self.git.command(self.read);
        command.args(args);
        UserGit::output(
            command,
            limit,
            self.patience.clone(),
            self.cancelled,
            refusal,
        )
    }

    fn setting(&self, args: &[&str]) -> Result<String, RpcError> {
        let refusal = "Git could not read its configuration.";
        let args = [&["config"], args].concat();
        let value = self.ask(&args, MAX_ANSWER_BYTES, refusal)?;
        String::from_utf8(value)
            .map(|value| value.trim().to_owned())
            .map_err(|_| unverifiable())
    }

    /// The author, dated now. Hooks and the commit get the same one.
    pub(super) fn author(&self) -> Result<Signature, RpcError> {
        let refusal = "Git does not know who you are. Set user.name and user.email in your Git configuration.";
        let line = self
            .ask(&["var", "GIT_AUTHOR_IDENT"], MAX_ANSWER_BYTES, refusal)
            .map_err(|cause| match cause.code {
                RpcErrorCode::Conflict => error(RpcErrorCode::Conflict, refusal),
                _ => cause,
            })?;
        gix::actor::SignatureRef::from_bytes(line.trim_ascii_end())
            .ok()
            .and_then(|author| author.to_owned().ok())
            .ok_or_else(unverifiable)
    }

    /// The message as `git commit -m` cleans it.
    pub(super) fn clean(&self, message: &str) -> Result<String, RpcError> {
        let mode = self.setting(&["--default", "default", "--get", "commit.cleanup"])?;
        if mode == "verbatim" {
            return Ok(message.to_owned());
        }
        let folder = PrivateFolder::new(&self.git.storage)?;
        let mut command = self.git.command(self.read);
        command
            .arg("stripspace")
            .stdin(folder.file("message", message.as_bytes())?);
        if mode == "strip" {
            command.arg("--strip-comments");
        }
        let cleaned = UserGit::output(
            command,
            MAX_COMMIT_MESSAGE_BYTES + 1,
            self.patience.clone(),
            self.cancelled,
            "Git could not prepare the commit message.",
        )?;
        String::from_utf8(cleaned)
            .ok()
            .filter(|message| valid_commit_message(message.trim_end_matches('\n')))
            .ok_or_else(|| error(RpcErrorCode::Conflict, "The commit message is empty."))
    }

    /// Write the commit object. It is checked against `tree`, `parents` and
    /// `message`, so nothing but these can be published.
    pub(super) fn create(
        &self,
        tree: ObjectId,
        parents: &[ObjectId],
        author: &Signature,
        message: &str,
    ) -> Result<(ObjectId, Commit), RpcError> {
        let sign = self.setting(&[
            "--type=bool",
            "--default",
            "false",
            "--get",
            "commit.gpgSign",
        ])?;
        let folder = PrivateFolder::new(&self.git.storage)?;
        let mut command = self.git.command(self.read);
        as_author(&mut command, author);
        command.arg("commit-tree");
        if sign == "true" {
            command.arg("-S");
        }
        for parent in parents {
            command.arg("-p").arg(parent.to_string());
        }
        command
            .args(["-F", "-"])
            .arg(tree.to_string())
            .stdin(folder.file("message", message.as_bytes())?);
        let written = UserGit::output(
            command,
            MAX_ANSWER_BYTES,
            self.patience.clone(),
            self.cancelled,
            "Git could not create the commit.",
        )?;
        let id = ObjectId::from_hex(written.trim_ascii_end()).map_err(|_| unverifiable())?;
        let commit = self
            .read
            .repo
            .find_commit(id)
            .map_err(|_| unverifiable())?
            .decode()
            .map_err(|_| unverifiable())?
            .into_owned()
            .map_err(|_| unverifiable())?;
        let same_message = commit.encoding.is_some()
            || commit.message.trim_ascii_end() == message.as_bytes().trim_ascii_end();
        if commit.tree != tree || commit.parents.as_slice() != parents || !same_message {
            return Err(unverifiable());
        }
        Ok((id, commit))
    }
}

pub(super) fn as_author(command: &mut Command, author: &Signature) {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    command
        .env("GIT_AUTHOR_NAME", OsStr::from_bytes(author.name.as_ref()))
        .env("GIT_AUTHOR_EMAIL", OsStr::from_bytes(author.email.as_ref()))
        .env("GIT_AUTHOR_DATE", format!("@{}", author.time));
}
