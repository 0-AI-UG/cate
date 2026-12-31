//! File links in a terminal's output, resolved as the legacy runtime did:
//! a relative path against the working directory of the terminal's shell,
//! then kept only when it names a regular file inside the workspace (or one
//! of its managed or adopted Git worktrees), so a client can open it as a
//! path relative to that checkout.

use super::{TrustedProcessError, TrustedProcessId};
use crate::workspace::trust::TrustHandle;
use cate_model::{EpochId, FilePath};
use cate_protocol::repository_rpc::WorktreeRepositorySelection;
use std::path::{Path, PathBuf};

impl TrustHandle {
    pub(crate) async fn resolve_terminal_link(
        &self,
        epoch: EpochId,
        terminal: u64,
        path: String,
    ) -> Result<Option<(FilePath, Option<WorktreeRepositorySelection>)>, TrustedProcessError> {
        let (pid, root, storage) = self
            .process_work(move |inner, state| {
                if inner._endpoint.epoch() != &epoch {
                    return Err(TrustedProcessError::StaleScreen);
                }
                let entry = state
                    .processes
                    .entries
                    .get(&TrustedProcessId(terminal))
                    .ok_or(TrustedProcessError::Unknown)?;
                if entry.finished || entry.child.is_none() || entry.status.pid == 0 {
                    return Err(TrustedProcessError::Unknown);
                }
                Ok((
                    entry.status.pid,
                    inner._endpoint.paths().workspace().to_path_buf(),
                    inner._endpoint.paths().directory().to_path_buf(),
                ))
            })
            .await
            .map_err(TrustedProcessError::Trust)??;
        tokio::task::spawn_blocking(move || {
            let cwd = working_directory(pid);
            let file = existing_file(cwd.as_deref(), &path)?;
            // A managed worktree lives inside the workspace; its own checkout
            // is the more specific owner.
            match crate::repository::worktrees::linked_checkout_file(&root, &storage, &file) {
                Some((checkout, relative)) => Some((relative, Some(checkout))),
                None => relative_file(&root, &file).map(|relative| (relative, None)),
            }
        })
        .await
        .map_err(|_| TrustedProcessError::Unknown)
    }
}

/// The current directory of process `pid`, asked of the system without
/// starting a program.
pub(crate) fn working_directory(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
    #[cfg(target_os = "macos")]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        let kind = ProcessRefreshKind::new().with_cwd(UpdateKind::Always);
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), kind);
        let path = system.process(pid)?.cwd()?.to_path_buf();
        path.is_absolute().then_some(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// `path` as written (absolute, or relative to `cwd`) when it is a regular
/// file inside `root`, as a workspace-relative path an editor accepts.
#[cfg(test)]
fn resolve(root: &Path, cwd: Option<&Path>, path: &str) -> Option<FilePath> {
    relative_file(root, &existing_file(cwd, path)?)
}

/// The canonical regular file `path` names (absolute, or relative to `cwd`).
fn existing_file(cwd: Option<&Path>, path: &str) -> Option<PathBuf> {
    let written = Path::new(path);
    let candidate = if written.is_absolute() {
        written.to_path_buf()
    } else {
        cwd?.join(written)
    };
    let file = candidate.canonicalize().ok()?;
    std::fs::metadata(&file).ok()?.is_file().then_some(file)
}

/// The canonical `file` relative to `root`, when inside it.
fn relative_file(root: &Path, file: &Path) -> Option<FilePath> {
    let relative = file.strip_prefix(root.canonicalize().ok()?).ok()?;
    let relative = relative.to_str()?;
    if relative.is_empty() || relative.contains(['\\', ':']) {
        return None;
    }
    let path = FilePath::Utf8(relative.to_owned());
    (path.within_limit() && path.is_relative_file()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn relative_and_absolute_paths_resolve_only_to_workspace_files() {
        let run = cate_test_support::TestRun::new().unwrap();
        let root = run.root().join("workspace");
        fs::create_dir_all(root.join("src/nested")).unwrap();
        fs::write(root.join("src/main.rs"), "").unwrap();
        fs::write(root.join("src/nested/lib.rs"), "").unwrap();
        fs::write(run.root().join("outside.rs"), "").unwrap();
        let nested = root.join("src/nested");
        let file = |path: &str| Some(FilePath::Utf8(path.into()));
        assert_eq!(
            resolve(&root, Some(&root), "src/main.rs"),
            file("src/main.rs")
        );
        assert_eq!(
            resolve(&root, Some(&nested), "../main.rs"),
            file("src/main.rs")
        );
        assert_eq!(
            resolve(&root, Some(&nested), "./lib.rs"),
            file("src/nested/lib.rs")
        );
        let absolute = root.join("src/main.rs");
        assert_eq!(
            resolve(&root, None, absolute.to_str().unwrap()),
            file("src/main.rs")
        );
        // Outside the workspace, missing, a directory or no known cwd.
        assert_eq!(resolve(&root, Some(&root), "../outside.rs"), None);
        assert_eq!(resolve(&root, Some(&root), "src/missing.rs"), None);
        assert_eq!(resolve(&root, Some(&root), "src/nested"), None);
        assert_eq!(resolve(&root, None, "src/main.rs"), None);
    }

    #[test]
    fn the_test_process_working_directory_is_readable() {
        let cwd = working_directory(std::process::id()).unwrap();
        assert_eq!(
            cwd.canonicalize().unwrap(),
            std::env::current_dir().unwrap().canonicalize().unwrap()
        );
    }
}
