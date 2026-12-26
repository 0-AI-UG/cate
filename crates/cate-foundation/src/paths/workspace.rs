use super::DataPaths;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Machine-local identity and locations, derived without creating any state.
/// This identity must never stand in for the runtime's network public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePaths {
    workspace: PathBuf,
    runtime_id: String,
    data_root: PathBuf,
    directory: PathBuf,
}

impl WorkspacePaths {
    pub fn new(workspace: &Path, data: &DataPaths) -> io::Result<Self> {
        let workspace = workspace.canonicalize()?;
        if !workspace.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "workspace must be a directory",
            ));
        }
        // DataPaths fields are caller-owned; validate the root here as well.
        let data = DataPaths::new(&data.root)?;
        let data_root = resolve_future_path(&data.root)?;
        let runtime_id = workspace_id(&workspace);
        let directory = resolve_future_path(&data_root.join("workspaces").join(&runtime_id))?;
        if data_root.starts_with(&workspace) || directory.starts_with(&workspace) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime data must be outside the workspace",
            ));
        }
        Ok(Self {
            workspace,
            runtime_id,
            data_root,
            directory,
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }
    pub fn runtime_id(&self) -> &str {
        &self.runtime_id
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }
    pub fn status_file(&self) -> PathBuf {
        self.directory.join("runtime.json")
    }

    /// Resolve an injected shell-data directory, including missing tails, and
    /// refuse project-owned recovery/boot state even through symlink ancestors.
    /// This is read-only; storage creation and permissions belong to its owner.
    pub fn external_data_directory(&self, path: &Path) -> io::Result<PathBuf> {
        let data = DataPaths::new(path)?;
        let resolved = resolve_future_path(&data.root)?;
        if resolved.starts_with(&self.workspace) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shell data must be outside the workspace",
            ));
        }
        Ok(resolved)
    }

    #[cfg(unix)]
    pub fn socket(&self) -> PathBuf {
        self.directory.join("runtime.sock")
    }
}

/// The id of the workspace of `workspace`, the canonical path of its folder
/// on the computer that serves it.
pub fn workspace_id(workspace: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(b"cate-runtime-v1\0");
    // Stable native encodings avoid collisions between lossy Unicode paths.
    // This identifier is local to this OS, never a portable/network identity.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hash.update(workspace.as_os_str().as_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        for unit in workspace.as_os_str().encode_wide() {
            hash.update(unit.to_le_bytes());
        }
    }
    #[cfg(not(any(unix, windows)))]
    compile_error!("runtime identity requires a supported native path encoding");
    let digest = hash.finalize();
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Resolve existing ancestors, allowing an uncreated tail without writing it.
/// Dangling symlinks fail closed rather than being treated as missing folders.
fn resolve_future_path(path: &Path) -> io::Result<PathBuf> {
    let mut ancestor = path;
    let mut tail = Vec::new();
    loop {
        match ancestor.canonicalize() {
            Ok(mut resolved) => {
                if !resolved.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "data path must be a directory",
                    ));
                }
                for component in tail.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Ok(metadata) = fs::symlink_metadata(ancestor)
                    && metadata.file_type().is_symlink()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "data path contains a dangling symlink",
                    ));
                }
                tail.push(ancestor.file_name().ok_or(error)?.to_owned());
                ancestor = ancestor.parent().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "data path has no existing ancestor",
                    )
                })?;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn local_identity_format_stays_stable() {
        assert_eq!(
            workspace_id(Path::new("/workspace")),
            "9b232c5c052e18fe10ec45d918c136df"
        );
    }

    #[test]
    fn hashing_preserves_distinct_non_utf8_paths() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        // Some Unix filesystems reject these names; hash the native paths
        // directly so this invariant is also exercised on those hosts.
        let first = PathBuf::from(OsString::from_vec(b"/project-\xff".to_vec()));
        let second = PathBuf::from(OsString::from_vec(b"/project-\xfe".to_vec()));
        assert_eq!(first.to_string_lossy(), second.to_string_lossy());
        assert_ne!(workspace_id(&first), workspace_id(&second));
    }
}
