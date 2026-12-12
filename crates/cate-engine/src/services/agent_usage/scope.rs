//! Which recorded working directories count for a checkout, as in Electron's
//! `workspaceScope`: the checkout itself and every folder under it.

use cate_foundation::ConfinedDirectory;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

/// The admitted checkout a session was started in, the deepest one when they
/// nest.
pub(super) fn checkout_of<'a>(
    checkouts: &'a BTreeMap<PathBuf, ConfinedDirectory>,
    cwd: &Path,
) -> Option<&'a Path> {
    let find = |cwd: &Path| {
        cwd.ancestors()
            .find_map(|path| checkouts.get_key_value(path))
            .map(|(checkout, _)| checkout.as_path())
    };
    plain(cwd)
        .then(|| find(cwd))
        .flatten()
        .or_else(|| resolved(cwd).and_then(|cwd| find(&cwd)))
}

/// Whether a record's working directory is the checkout or under it.
pub(super) fn within(checkout: &Path, cwd: &Path) -> bool {
    (plain(cwd) && cwd.starts_with(checkout))
        || resolved(cwd).is_some_and(|cwd| cwd.starts_with(checkout))
}

/// CLIs record a directory as it was given or as its real path.
fn resolved(cwd: &Path) -> Option<PathBuf> {
    cwd.is_absolute().then(|| cwd.canonicalize().ok())?
}

fn plain(cwd: &Path) -> bool {
    cwd.components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn a_checkout_covers_its_folders_and_their_aliases_but_no_neighbor() {
        let run = TestRun::new().unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let nested = workspace.join("trees/nested");
        let neighbor = root.join("workspace-neighbor");
        for path in [&nested, &neighbor, &workspace.join("src")] {
            fs::create_dir_all(path).unwrap();
        }
        symlink(&workspace, root.join("alias")).unwrap();
        let checkouts = [&workspace, &nested]
            .into_iter()
            .map(|path| (path.clone(), ConfinedDirectory::open(path).unwrap()))
            .collect();

        for (cwd, checkout) in [
            (workspace.clone(), Some(&workspace)),
            (workspace.join("src"), Some(&workspace)),
            (workspace.join("since/removed"), Some(&workspace)),
            (root.join("alias/src"), Some(&workspace)),
            (nested.join("src"), Some(&nested)),
            (neighbor.clone(), None),
            (workspace.join("../workspace-neighbor"), None),
            (root.join("missing"), None),
            (PathBuf::from("src"), None),
        ] {
            assert_eq!(
                checkout_of(&checkouts, &cwd),
                checkout.map(PathBuf::as_path),
                "{cwd:?}"
            );
            assert_eq!(within(&workspace, &cwd), checkout.is_some(), "{cwd:?}");
        }
    }
}
