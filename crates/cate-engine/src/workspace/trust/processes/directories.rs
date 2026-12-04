//! The last working directory of each document shell panel (legacy
//! `sessions/<panelId>.json` cwd), so a shell launched again after a
//! restart opens where it was. Paths are relative to the shell's launch
//! root and reopened only through a confined descriptor.

use cate_foundation::{ConfinedDirectory, JsonStore, StoreError};
use cate_model::{PanelId, WorktreeId};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

const FILE: &str = "terminal-directories.json";
const MAX_ENTRIES: usize = 256;
const MAX_PATH_BYTES: usize = 4096;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

/// Where a document shell panel started, and what was last recorded for it.
pub(super) struct LaunchDirectory {
    panel: PanelId,
    worktree: Option<WorktreeId>,
    root: PathBuf,
    recorded: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Directories {
    format: u32,
    entries: Vec<Saved>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    panel: PanelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<WorktreeId>,
    path: String,
}

fn store(directory: &Path) -> Result<JsonStore<Directories>, StoreError> {
    JsonStore::new(
        &directory.join(FILE),
        MAX_FILE_BYTES,
        |state: &Directories| {
            state.format == 1
                && state.entries.len() <= MAX_ENTRIES
                && state.entries.iter().all(|entry| relative(&entry.path))
        },
    )
}

/// A nonempty `/`-separated path of normal UTF-8 components.
fn relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

impl LaunchDirectory {
    /// The saved directory for `panel` under this launch root, opened
    /// without following aliases, with its absolute path. `None` starts the
    /// shell in the root: nothing saved, another binding, or the directory
    /// is gone, replaced or escapes the root.
    pub(super) fn restore(
        private: &Path,
        panel: PanelId,
        worktree: Option<WorktreeId>,
        root: &Path,
        root_identity: (u64, u64),
    ) -> (Self, Option<(PathBuf, fs::File)>) {
        let saved = store(private)
            .ok()
            .and_then(|store| store.read_only().ok().flatten())
            .and_then(|state| {
                state
                    .entries
                    .into_iter()
                    .find(|entry| entry.panel == panel && entry.worktree == worktree)
            })
            .map(|entry| entry.path);
        let opened = saved.as_deref().and_then(|path| {
            let confined = ConfinedDirectory::open(root).ok()?;
            if confined.durable_identity().ok()?.0 != root_identity {
                return None;
            }
            let file = confined.open_unaliased_directory(Path::new(path)).ok()?;
            Some((root.join(path), file))
        });
        let directory = Self {
            panel,
            worktree,
            root: root.to_owned(),
            recorded: opened.as_ref().and(saved),
        };
        (directory, opened)
    }

    /// Save the shell's current directory when it changed. A directory
    /// outside the root records nothing; the root itself clears the entry.
    pub(super) fn observe(&mut self, private: &Path, current: &Path) {
        let Ok(rest) = current.strip_prefix(&self.root) else {
            return;
        };
        let mut parts = Vec::new();
        for component in rest.components() {
            let Component::Normal(name) = component else {
                return;
            };
            let Some(name) = name.to_str() else {
                return;
            };
            parts.push(name);
        }
        let path = (!parts.is_empty()).then(|| parts.join("/"));
        if path == self.recorded || path.as_deref().is_some_and(|path| !relative(path)) {
            return;
        }
        if self.save(private, path.clone()).is_ok() {
            self.recorded = path;
        }
    }

    fn save(&self, private: &Path, path: Option<String>) -> Result<(), StoreError> {
        let mut store = store(private)?;
        let mut state = store.load_strict()?.unwrap_or(Directories {
            format: 1,
            entries: Vec::new(),
        });
        state.entries.retain(|entry| entry.panel != self.panel);
        if let Some(path) = path {
            if state.entries.len() == MAX_ENTRIES {
                state.entries.remove(0);
            }
            state.entries.push(Saved {
                panel: self.panel.clone(),
                worktree: self.worktree.clone(),
                path,
            });
        }
        store.save(&state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn identity(path: &Path) -> (u64, u64) {
        let metadata = fs::metadata(path).unwrap();
        (metadata.dev(), metadata.ino())
    }

    #[test]
    fn a_recorded_directory_reopens_only_inside_its_root_and_binding() {
        let fixture = cate_test_support::TestRun::new().unwrap();
        let private = fixture.root().join("runtime");
        let root = fixture.root().join("workspace");
        cate_foundation::prepare_private_directory(&private).unwrap();
        fs::create_dir_all(root.join("src/deep")).unwrap();
        let root = root.canonicalize().unwrap();
        let panel = PanelId::new("shell").unwrap();
        let id = identity(&root);

        let (mut first, opened) =
            LaunchDirectory::restore(&private, panel.clone(), None, &root, id);
        assert!(opened.is_none());
        first.observe(&private, &root.join("src/deep"));
        // Outside the root and the same directory again change nothing.
        first.observe(&private, fixture.root());
        first.observe(&private, &root.join("src/deep"));

        let (_, opened) = LaunchDirectory::restore(&private, panel.clone(), None, &root, id);
        let (path, file) = opened.expect("the saved directory reopens");
        assert_eq!(path, root.join("src/deep"));
        assert_eq!(identity_of(&file), identity(&root.join("src/deep")));

        // Another worktree binding or root identity starts in the root.
        let other = Some(WorktreeId::new("checkout").unwrap());
        assert!(
            LaunchDirectory::restore(&private, panel.clone(), other, &root, id)
                .1
                .is_none()
        );
        assert!(
            LaunchDirectory::restore(&private, panel.clone(), None, &root, (0, 0))
                .1
                .is_none()
        );

        // A symlink in place of the directory is not followed.
        fs::remove_dir_all(root.join("src")).unwrap();
        std::os::unix::fs::symlink(fixture.root(), root.join("src")).unwrap();
        let (mut later, opened) =
            LaunchDirectory::restore(&private, panel.clone(), None, &root, id);
        assert!(opened.is_none());

        // Returning to the root clears the entry.
        later.recorded = Some("src/deep".into());
        later.observe(&private, &root);
        let state = store(&private).unwrap().read_only().unwrap().unwrap();
        assert!(state.entries.is_empty());
    }

    #[test]
    fn private_terminal_session_storage_refuses_traversing_panel_keys_and_directories() {
        let fixture = cate_test_support::TestRun::new().unwrap();
        let private = fixture.root().join("runtime");
        let root = fixture.root().join("workspace");
        let outside = fixture.root().join("x");
        cate_foundation::prepare_private_directory(&private).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"unrelated").unwrap();
        let root = root.canonicalize().unwrap();
        let id = identity(&root);
        let panel = PanelId::new("panel-1").unwrap();

        let (mut owner, _) = LaunchDirectory::restore(&private, panel.clone(), None, &root, id);
        owner.observe(&private, &root.join("src"));
        let path = private.join(FILE);
        let clean: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(clean["entries"][0]["panel"], "panel-1");
        assert_eq!(clean["entries"][0]["path"], "src");
        assert!(
            LaunchDirectory::restore(&private, panel.clone(), None, &root, id)
                .1
                .is_some()
        );

        for field in ["panel", "path"] {
            let mut corrupted = clean.clone();
            corrupted["entries"][0][field] = "../x".into();
            let bytes = serde_json::to_vec(&corrupted).unwrap();
            fs::write(&path, &bytes).unwrap();
            assert!(store(&private).unwrap().read_only().is_err(), "{field}");
            assert!(
                LaunchDirectory::restore(&private, panel.clone(), None, &root, id)
                    .1
                    .is_none()
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(fs::read(outside.join("keep")).unwrap(), b"unrelated");
        }
    }

    fn identity_of(file: &fs::File) -> (u64, u64) {
        let metadata = file.metadata().unwrap();
        (metadata.dev(), metadata.ino())
    }

    #[test]
    fn saved_paths_are_plain_relative_components() {
        for valid in ["src", "a/b c/ü"] {
            assert!(relative(valid), "{valid}");
        }
        for invalid in ["", "/abs", "a//b", "a/./b", "../x", "a/..", "a\0b"] {
            assert!(!relative(invalid), "{invalid:?}");
        }
    }
}
