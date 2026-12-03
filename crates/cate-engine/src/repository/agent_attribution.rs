use super::{DOT_GIT, GitLayout, RepositoryRead, comparison, git_layout, gitfile};
use cate_foundation::ConfinedDirectory;
use cate_protocol::repository_rpc::DiffSide;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

const MAX_BRANCH_BYTES: usize = 512;
const MAX_CHECKOUT_PATH_BYTES: usize = 512;

type NativeIdentity = ((u64, u64), SystemTime);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Baseline {
    checkout: NativeIdentity,
    administration: NativeIdentity,
    branch: String,
    head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    linked: Option<LinkedBaseline>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkedBaseline {
    relative: PathBuf,
    common: NativeIdentity,
    workspace: NativeIdentity,
}

pub(crate) fn valid_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

impl Baseline {
    pub(crate) fn valid(&self) -> bool {
        self.branch.starts_with("refs/heads/")
            && self.branch.len() <= MAX_BRANCH_BYTES
            && !self.branch.chars().any(char::is_control)
            && valid_commit(&self.head)
            && self.linked.as_ref().is_none_or(|linked| {
                linked.relative.as_os_str().len() <= MAX_CHECKOUT_PATH_BYTES
                    && linked.relative.components().all(|part| {
                        matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(OsStr::new(DOT_GIT)))
                    })
            })
    }

    pub(crate) fn relative(&self) -> &Path {
        self.linked
            .as_ref()
            .map_or(Path::new(""), |linked| &linked.relative)
    }
}

/// Resolve the innermost repository marker for each addition. An unverified
/// marker cannot fall back to attributing that file to its parent checkout.
pub(crate) fn containing_checkout<'a>(
    workspace: &Path,
    mut files: impl Iterator<Item = (&'a Path, &'a str)>,
) -> Option<&'a Path> {
    let (first, _) = files.next()?;
    let checkout = checkout_marker(workspace, first)?;
    files
        .all(|(path, _)| checkout_marker(workspace, path) == Some(checkout))
        .then_some(checkout)
}

fn checkout_marker<'a>(workspace: &Path, file: &'a Path) -> Option<&'a Path> {
    for directory in file.parent()?.ancestors() {
        if directory.as_os_str().is_empty() {
            return Some(directory);
        }
        match fs::symlink_metadata(workspace.join(directory).join(DOT_GIT)) {
            Ok(_) => return Some(directory),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

/// Verify that the recorded working directory and every changed path belong to
/// one linked checkout registered in this workspace's native Git repository.
pub(crate) fn verify_linked_checkout<'a>(
    workspace: &Path,
    workspace_identity: (u64, u64),
    root: &Path,
    mut paths: impl Iterator<Item = &'a Path>,
) -> Option<()> {
    let relative = root.strip_prefix(workspace).ok()?;
    if relative.as_os_str().is_empty()
        || super::real_directory(workspace).ok()?? != workspace_identity
    {
        return None;
    }
    let primary = git_layout(workspace, true).ok()??;
    let linked = git_layout(root, true).ok()??;
    if linked.admin.parent() != Some(primary.common.join("worktrees").as_path())
        || linked.common_identity != primary.common_identity
        || linked.common != primary.common
    {
        return None;
    }
    let super::RegisteredCheckout::Ready {
        root: registered,
        identity,
    } = super::checkout(&linked.admin, &primary.common).ok()?
    else {
        return None;
    };
    (registered == root
        && paths.all(|path| checkout_marker(workspace, path) == Some(relative))
        && git_layout(root, true).ok()?? == linked
        && git_layout(workspace, true).ok()?? == primary
        && super::real_directory(root).ok()?? == identity
        && super::real_directory(workspace).ok()?? == workspace_identity)
        .then_some(())
}

pub(crate) struct Observation<'root> {
    opened: RepositoryRead<'root>,
    workspace: &'root Path,
    workspace_root: ConfinedDirectory,
    workspace_layout: Option<GitLayout>,
    files: ConfinedDirectory,
    administration: ConfinedDirectory,
    common: Option<ConfinedDirectory>,
    baseline: Baseline,
}

impl<'root> Observation<'root> {
    pub(crate) fn open(
        workspace: &'root Path,
        identity: (u64, u64),
        root: &'root Path,
    ) -> Option<Self> {
        let relative = root.strip_prefix(workspace).ok()?;
        let workspace_root = ConfinedDirectory::open(workspace).ok()?;
        let workspace_identity = workspace_root.durable_identity().ok()?;
        if workspace_identity.0 != identity {
            return None;
        }
        let files = ConfinedDirectory::open(root).ok()?;
        let checkout = files.durable_identity().ok()?;
        let (workspace_layout, layout) = if relative.as_os_str().is_empty() {
            if checkout.0 != identity {
                return None;
            }
            (None, git_layout(root, true).ok()??)
        } else {
            let workspace_layout = git_layout(workspace, true).ok()??;
            let registered = root
                .join(gitfile(&files, Path::new(DOT_GIT)).ok()?)
                .canonicalize()
                .ok()?;
            if registered.parent() != Some(workspace_layout.common.join("worktrees").as_path()) {
                return None;
            }
            let layout = git_layout(root, true).ok()??;
            if layout.admin != registered
                || layout.common != workspace_layout.common
                || layout.common_identity != workspace_layout.common_identity
            {
                return None;
            }
            (Some(workspace_layout), layout)
        };
        let administration = ConfinedDirectory::open(&layout.admin).ok()?;
        let admin = administration.durable_identity().ok()?;
        let common = if layout.common == layout.admin {
            None
        } else {
            Some(ConfinedDirectory::open(&layout.common).ok()?)
        };
        if admin.0 != layout.admin_identity {
            return None;
        }
        let linked = match &common {
            Some(common) => {
                let common = common.durable_identity().ok()?;
                if common.0 != layout.common_identity {
                    return None;
                }
                Some(LinkedBaseline {
                    relative: relative.to_owned(),
                    common,
                    workspace: workspace_identity,
                })
            }
            None if workspace_layout.is_some() => return None,
            None => None,
        };
        let opened = RepositoryRead::open_layout(root, layout).ok()?;
        let (branch, head) = current_head(&opened.repo)?;
        let baseline = Baseline {
            checkout,
            administration: admin,
            branch,
            head,
            linked,
        };
        baseline.valid().then_some(Self {
            opened,
            workspace,
            workspace_root,
            workspace_layout,
            files,
            administration,
            common,
            baseline,
        })
    }

    pub(crate) fn capture_additions<'a>(
        &self,
        mut files: impl Iterator<Item = (&'a Path, &'a str)>,
    ) -> Option<Baseline> {
        let repo = &self.opened.repo;
        let (_, head) = comparison::first_parent(repo, &self.baseline.head).ok()?;
        files
            .all(|(path, contents)| {
                let Some(path) = self.git_path(path) else {
                    return false;
                };
                matches!(
                    comparison::tree_side(repo, &head, path),
                    Ok(DiffSide::Missing)
                ) && self
                    .files
                    .read_unaliased(path, contents.len())
                    .is_ok_and(|bytes| bytes == contents.as_bytes())
            })
            .then_some(())?;
        self.unchanged().then(|| self.baseline.clone())
    }

    pub(crate) fn match_additions<'a>(
        &self,
        baseline: &Baseline,
        mut files: impl Iterator<Item = (&'a Path, &'a str)>,
    ) -> Option<&str> {
        if baseline.head == self.baseline.head
            || baseline.branch != self.baseline.branch
            || baseline.checkout != self.baseline.checkout
            || baseline.administration != self.baseline.administration
            || baseline.linked != self.baseline.linked
        {
            return None;
        }
        let repo = &self.opened.repo;
        let (parent, commit) = comparison::first_parent(repo, &self.baseline.head).ok()?;
        let parent = parent?;
        if parent.id != gix::ObjectId::from_hex(baseline.head.as_bytes()).ok()? {
            return None;
        }
        files
            .all(|(path, contents)| {
                let Some(path) = self.git_path(path) else {
                    return false;
                };
                matches!(
                    comparison::tree_side(repo, &parent, path),
                    Ok(DiffSide::Missing)
                ) && matches!(comparison::tree_side(repo, &commit, path),
                        Ok(DiffSide::Text { text }) if text == contents)
            })
            .then_some(self.baseline.head.as_str())
    }

    pub(crate) fn unchanged(&self) -> bool {
        self.workspace_root.durable_identity().is_ok()
            && self.workspace_layout.as_ref().is_none_or(|expected| {
                git_layout(self.workspace, true).ok().flatten().as_ref() == Some(expected)
            })
            && self.opened.verify().is_ok()
            && self.files.durable_identity().ok() == Some(self.baseline.checkout)
            && self.administration.durable_identity().ok() == Some(self.baseline.administration)
            && self.common.as_ref().is_none_or(|common| {
                common.durable_identity().ok()
                    == self.baseline.linked.as_ref().map(|linked| linked.common)
            })
            && current_head(&self.opened.repo).is_some_and(|(branch, head)| {
                branch == self.baseline.branch && head == self.baseline.head
            })
    }

    fn git_path<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let relative = self.baseline.relative();
        if checkout_marker(self.workspace, path)? != relative {
            return None;
        }
        path.strip_prefix(relative).ok()
    }
}

fn current_head(repo: &gix::Repository) -> Option<(String, String)> {
    let mut head = repo.head().ok()?;
    let name = std::str::from_utf8(head.referent_name()?.as_bstr().as_ref())
        .ok()?
        .to_owned();
    let commit = head.peel_to_commit().ok()?.id.to_string();
    Some((name, commit))
}
