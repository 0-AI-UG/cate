use std::{
    io,
    path::{Path, PathBuf},
};
mod workspace;
pub use workspace::WorkspacePaths;

/// Explicit, caller-owned data locations. Never reads or changes HOME.
#[derive(Debug, Clone)]
pub struct DataPaths {
    pub root: PathBuf,
    pub device: PathBuf,
    pub workspaces: PathBuf,
    pub logs: PathBuf,
}

impl DataPaths {
    pub fn new(root: &Path) -> io::Result<Self> {
        if !root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "data root must be absolute",
            ));
        }
        if root
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "data root cannot contain parent traversal",
            ));
        }
        Ok(Self {
            root: root.to_owned(),
            device: root.join("device"),
            workspaces: root.join("workspaces"),
            logs: root.join("logs"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_an_absolute_non_traversing_root() {
        assert!(DataPaths::new(Path::new("relative")).is_err());
        let root = std::env::temp_dir().join("cate-path-test");
        assert!(DataPaths::new(&root.join("../escape")).is_err());
        let paths = DataPaths::new(&root).expect("absolute root");
        assert!(paths.device.starts_with(&root));
        assert!(paths.workspaces.starts_with(&root));
    }
}
