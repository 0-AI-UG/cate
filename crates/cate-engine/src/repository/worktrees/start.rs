//! Starting a worktree with the user's Git (legacy `addWorktree` and
//! `addWorktreeFromPr`): a new branch from HEAD or another branch, or a pull
//! request that their `gh` checks out.

use super::{discard::listed, *};
use crate::repository::{
    branches,
    github::GitHubCli,
    user_git::{HostedGit, Patience, UserGit},
};
use cate_foundation::ConfinedFileWriter;
use cate_model::Document;
use cate_protocol::repository_rpc::{
    BranchInventory, StartWorktreeRequest, StartedWorktree, WorktreeBase,
};
use std::{
    ffi::OsStr,
    io,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const MANAGED_ROOT: &str = ".cate/worktrees";
/// For `gh`, which fetches the pull request.
const CHECKOUT_TIMEOUT: Duration = Duration::from_secs(120);
const SORT_TIMEOUT: Duration = Duration::from_secs(5);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REFERENCES_BYTES: usize = 4 * 1024 * 1024;

const CATE_IGNORE: &str = "\
# Cate project-local state. Only skills.json is shared; everything else
# (drafts, worktrees and scratch files) stays local.
*
!.gitignore
!skills.json
";

/// Free text ("fix the login bug") as a branch name ("fix-the-login-bug").
/// Deliberate branch paths ("feat/x") stay.
fn branch_name(typed: &str) -> String {
    let words: Vec<_> = typed.split_whitespace().collect();
    words
        .join("-")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

/// One folder name for a branch.
fn folder_name(branch: &str) -> String {
    let mut name = String::new();
    for c in branch.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    match name.trim_matches('-') {
        "" => "wt".into(),
        name => name.into(),
    }
}

/// The branches with the newest commit first, without a remote's HEAD.
pub(crate) fn bases(
    root: &Path,
    git: &HostedGit,
    cancelled: &AtomicBool,
) -> Result<BranchInventory, RpcError> {
    let mut inventory = branches::read(root, cancelled)?;
    inventory.branches.retain(|branch| {
        !branch.remote
            || !crate::workspace::native_path(branch.name.clone())
                .is_ok_and(|name| name.ends_with("HEAD"))
    });
    let (Some(git), Some(read)) = (git.as_deref(), RepositoryRead::open(root)?) else {
        return Ok(inventory);
    };
    let mut command = git.command(&read);
    command.args([
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname)",
        "refs/heads",
        "refs/remotes",
    ]);
    let newest = UserGit::output(
        command,
        MAX_REFERENCES_BYTES,
        Instant::now() + SORT_TIMEOUT,
        cancelled,
        "Git could not list the branches.",
    )?;
    let order: BTreeMap<_, _> = newest
        .split(|byte| *byte == b'\n')
        .filter_map(|name| native(OsStr::from_bytes(name)))
        .enumerate()
        .map(|(place, name)| (name, place))
        .collect();
    inventory
        .branches
        .sort_by_key(|branch| order.get(&branch.name).copied().unwrap_or(usize::MAX));
    Ok(inventory)
}

/// The `.cate` folder of `checkout`, relative to `root`, stays out of version
/// control. A person's own file is kept.
pub(crate) fn ignore_cate_folder(
    root: &Path,
    checkout: &Path,
    files: &ConfinedFileWriter,
) -> io::Result<()> {
    let file = checkout.join(".cate/.gitignore");
    match root.join(&file).symlink_metadata() {
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => {
            files.publish_new_file(&file, CATE_IGNORE.as_bytes(), false)
        }
        known => known.map(drop),
    }
}

pub(crate) fn start(
    root: &Path,
    storage: &Path,
    git: &HostedGit,
    github: Option<&GitHubCli>,
    request: &StartWorktreeRequest,
    document: &Document,
    cancelled: &AtomicBool,
) -> Result<(StartedWorktree, Option<PublishedWorktree>), RpcError> {
    let refused = |message: &str| error(RpcErrorCode::InvalidRequest, message);
    if !request.valid() {
        return Err(refused("This worktree name is too long."));
    }
    let typed = request.name.trim();
    let branch = branch_name(typed);
    if branch.is_empty() {
        return Err(refused("Please enter a name"));
    }
    let (folder, label, pull_request) = match request.from {
        WorktreeBase::PullRequest(number) => (
            folder_name(&format!("pr-{number}-{branch}")),
            Some(format!("#{number} {typed}")),
            Some(number),
        ),
        _ => (
            folder_name(&branch),
            (typed != branch).then(|| typed.to_owned()),
            None,
        ),
    };
    if matches!(folder.as_str(), "." | "..") {
        return Err(refused("Please enter another name"));
    }
    let path = root.join(MANAGED_ROOT).join(folder);
    let exists = path
        .symlink_metadata()
        .map_or_else(|cause| cause.kind() != io::ErrorKind::NotFound, |_| true);
    let recorded = |record: &cate_model::Worktree| Path::new(&record.path) == path;
    if exists || document.worktrees.values().any(recorded) {
        return Err(error(
            RpcErrorCode::Conflict,
            &format!("A worktree already exists at {}", path.display()),
        ));
    }
    let hosted = git.as_deref().ok_or_else(discard::needs_git)?;
    let read = RepositoryRead::open_with(root, git.clone())?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))?;
    ConfinedFileWriter::open(root)
        .and_then(|files| {
            files.ensure_directories(Path::new(MANAGED_ROOT))?;
            ignore_cate_folder(root, Path::new(""), &files)
        })
        .map_err(|_| {
            error(
                RpcErrorCode::Conflict,
                "Cate could not prepare .cate/worktrees in this workspace.",
            )
        })?;

    let checkout = Checkout {
        git: hosted,
        read: &read,
        path: &path,
        patience: hosted.patience(),
        cancelled,
    };
    let warning = match pull_request {
        Some(number) => {
            checkout.pull_request(number, github)?;
            None
        }
        None => checkout.branch(&branch, &request.from)?,
    };
    let linked = listed(root, &path)?.ok_or_else(unverifiable)?;
    let observation = linked.observation.clone().ok_or_else(unverifiable)?;
    let worktree = adopt(
        root,
        storage,
        AdoptWorktreeRequest {
            registration: linked.registration,
            observation,
        },
    )?;
    let publication = adoption_record(storage, &worktree, document)?
        .map(|record| record.described(label, pull_request));
    Ok((StartedWorktree { worktree, warning }, publication))
}

pub(in crate::repository) fn needs_gh() -> RpcError {
    error(
        RpcErrorCode::Gone,
        "GitHub CLI (gh) is required to check out pull requests.",
    )
}

/// The checkout being made at `path`.
struct Checkout<'a> {
    git: &'a UserGit,
    read: &'a RepositoryRead<'a>,
    path: &'a Path,
    patience: Patience,
    cancelled: &'a AtomicBool,
}

impl Checkout<'_> {
    /// Returns what a hook reported once the worktree was finished.
    fn branch(&self, branch: &str, from: &WorktreeBase) -> Result<Option<String>, RpcError> {
        let base = match from {
            WorktreeBase::Branch(name) => {
                let name =
                    crate::workspace::native_path(name.clone()).map_err(|_| unverifiable())?;
                if !["refs/heads", "refs/remotes"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
                {
                    return Err(error(RpcErrorCode::InvalidRequest, "invalid Git branch"));
                }
                name
            }
            _ => "HEAD".into(),
        };
        let mut command = self.git.command(self.read);
        command
            .args(["worktree", "add", "--quiet", "-b", branch])
            .arg(self.path)
            .arg(base);
        match UserGit::mutate(command, self.patience.clone(), self.cancelled) {
            Ok(Ok(())) => Ok(None),
            // Git takes a checkout it could not finish back, but not one whose
            // post-checkout hook failed.
            Ok(Err(failed)) if listed(self.read.root, self.path)?.is_some() => {
                Ok(Some(failed.hook("The worktree was created").message))
            }
            Ok(Err(failed)) => Err(failed.refusal("Git could not create this worktree.")),
            Err(stopped) => {
                self.remove(None);
                Err(stopped)
            }
        }
    }

    fn pull_request(&self, number: u32, github: Option<&GitHubCli>) -> Result<(), RpcError> {
        let github = github.ok_or_else(needs_gh)?;
        let branch = self.free_branch(number)?;
        let mut command = self.git.command(self.read);
        command
            .args(["worktree", "add", "--quiet", "--detach"])
            .arg(self.path);
        let added = UserGit::mutate(command, self.patience.clone(), self.cancelled);
        if !matches!(added, Ok(Ok(()))) {
            self.remove(None);
            return Err(match added? {
                Err(failed) => failed.refusal("Git could not create this worktree."),
                Ok(()) => unverifiable(),
            });
        }
        // `gh` must not reuse the contributor's local branch: it may have
        // diverged, be checked out elsewhere, or hold unpublished work.
        let command = github.command_in(
            self.path,
            &["pr", "checkout", &number.to_string(), "--branch", &branch],
        );
        let problem = match UserGit::transfer(
            self.git.admitted(command),
            Instant::now() + CHECKOUT_TIMEOUT,
            self.cancelled,
        ) {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(failed)) => error(
                RpcErrorCode::Conflict,
                &checkout_problem(number, &failed.everything("").message),
            ),
            Err(stopped) => stopped,
        };
        self.remove(Some(&branch));
        Err(problem)
    }

    /// A local branch name for the pull request that nothing uses.
    fn free_branch(&self, number: u32) -> Result<String, RpcError> {
        let inventory = branches::read(self.read.root, self.cancelled)?;
        let names: Vec<_> = inventory
            .branches
            .into_iter()
            .filter(|branch| !branch.remote)
            .filter_map(|branch| crate::workspace::native_path(branch.name).ok())
            .collect();
        let base = format!("cate-pr-{number}");
        let free = |name: &String| {
            let reference = Path::new("refs/heads").join(name);
            !names.iter().any(|known| known.starts_with(&reference))
        };
        std::iter::once(base.clone())
            .chain((2..).map(|suffix| format!("{base}-{suffix}")))
            .find(free)
            .ok_or_else(unverifiable)
    }

    /// Take back an unfinished checkout as far as Git allows.
    fn remove(&self, branch: Option<&str>) {
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        let mut command = self.git.command(self.read);
        command
            .args(["worktree", "remove", "--force", "--force", "--"])
            .arg(self.path);
        let _ = UserGit::mutate(command, deadline, self.cancelled);
        if let Some(branch) = branch {
            let mut command = self.git.command(self.read);
            command.args(["branch", "-D", "--", branch]);
            let _ = UserGit::mutate(command, deadline, self.cancelled);
        }
    }
}

/// Why `gh` could not check the pull request out (legacy `prCheckoutError`).
fn checkout_problem(number: u32, detail: &str) -> String {
    let detail = detail.to_ascii_lowercase();
    let says = |parts: &[&str]| parts.iter().any(|part| detail.contains(part));
    if says(&[
        "authentication",
        "not authenticated",
        "auth login",
        "not logged",
        "http 401",
        "http 403",
    ]) {
        format!("GitHub CLI isn’t authenticated. Run “gh auth login”, then try PR #{number} again.")
    } else if says(&["could not resolve to a pull", "no pull requests found"]) {
        format!("Pull request #{number} could not be found. It may have been closed or removed.")
    } else if says(&[
        "timed out",
        "network",
        "could not resolve host",
        "error connecting",
    ]) {
        format!(
            "Couldn’t reach GitHub while checking out PR #{number}. Check your connection and try again."
        )
    } else {
        format!(
            "Couldn’t check out PR #{number}. Check that GitHub CLI can access this repository, then try again."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Legacy `worktrees.test.ts`.
    #[test]
    fn typed_names_become_branches_and_folders() {
        for (typed, branch, folder) in [
            (
                "fix the login bug",
                "fix-the-login-bug",
                "fix-the-login-bug",
            ),
            ("  feat/x  ", "feat/x", "feat-x"),
            ("Straße & co!", "Strae--co", "Strae--co"),
            ("--odd--", "odd", "odd"),
            ("a//b", "a//b", "a-b"),
            ("!!!", "", "wt"),
        ] {
            assert_eq!(branch_name(typed), branch, "{typed}");
            assert_eq!(folder_name(branch), folder, "{typed}");
        }
    }

    #[test]
    fn gh_failures_say_what_to_do() {
        for (detail, part) in [
            (
                "To get started, please run: gh auth login",
                "isn’t authenticated",
            ),
            (
                "GraphQL: Could not resolve to a PullRequest",
                "could not be found",
            ),
            ("error connecting to api.github.com", "reach GitHub"),
            ("exit status 1", "can access this repository"),
        ] {
            assert!(checkout_problem(7, detail).contains(part), "{detail}");
        }
    }
}
