use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_test_support::TestRun;
use std::{fs, io};

#[test]
fn derives_isolated_locations_without_creating_data() {
    let fixture = TestRun::new().unwrap();
    let first = fixture.root().join("first");
    let second = fixture.root().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let data = DataPaths::new(&fixture.root().join("uncreated/data")).unwrap();
    let paths = WorkspacePaths::new(&first, &data).unwrap();
    let again = WorkspacePaths::new(&first.join("."), &data).unwrap();
    let other = WorkspacePaths::new(&second, &data).unwrap();
    assert_eq!(paths.runtime_id(), again.runtime_id());
    assert_ne!(paths.runtime_id(), other.runtime_id());
    assert_eq!(paths.workspace(), first.canonicalize().unwrap());
    assert_eq!(paths.runtime_id().len(), 32);
    assert!(
        paths
            .runtime_id()
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let expected = fixture
        .root()
        .canonicalize()
        .unwrap()
        .join("uncreated/data/workspaces")
        .join(paths.runtime_id());
    assert_eq!(paths.directory(), expected);
    assert_eq!(paths.status_file(), expected.join("runtime.json"));
    #[cfg(unix)]
    assert_eq!(paths.socket(), expected.join("runtime.sock"));
    assert!(!data.root.exists(), "path discovery must not create data");
}

#[test]
fn refuses_data_inside_workspace_and_non_directory_roots() {
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    for root in [workspace.clone(), workspace.join(".cate/runtime")] {
        let data = DataPaths::new(&root).unwrap();
        assert_eq!(
            WorkspacePaths::new(&workspace, &data).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let data = DataPaths::new(&fixture.root().join("data")).unwrap();
    let file = fixture.root().join("file");
    fs::write(&file, b"not a directory").unwrap();
    assert_eq!(
        WorkspacePaths::new(&file, &data).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(WorkspacePaths::new(&fixture.root().join("missing"), &data).is_err());
    let file_data = DataPaths::new(&file).unwrap();
    assert_eq!(
        WorkspacePaths::new(&workspace, &file_data)
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotADirectory
    );
    assert!(fs::read_dir(&workspace).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn canonical_aliases_share_identity() {
    use std::os::unix::fs::symlink;
    let fixture = TestRun::new().unwrap();
    let first = fixture.root().join("project");
    fs::create_dir(&first).unwrap();
    let alias = fixture.root().join("alias");
    symlink(&first, &alias).unwrap();
    let data = DataPaths::new(&fixture.root().join("data")).unwrap();
    let paths = WorkspacePaths::new(&first, &data).unwrap();
    assert_eq!(
        paths.runtime_id(),
        WorkspacePaths::new(&alias, &data).unwrap().runtime_id()
    );
}

#[cfg(unix)]
#[test]
fn resolves_data_symlinks_and_rejects_links_into_project_or_dangling_links() {
    use std::os::unix::fs::symlink;
    let fixture = TestRun::new().unwrap();
    let workspace = fixture.root().join("project");
    let outside = fixture.root().join("outside");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&outside).unwrap();
    let alias = fixture.root().join("alias");
    symlink(&outside, &alias).unwrap();
    let real = DataPaths::new(&outside.join("future")).unwrap();
    let alias_data = DataPaths::new(&alias.join("future")).unwrap();
    assert_eq!(
        WorkspacePaths::new(&workspace, &real).unwrap().directory(),
        WorkspacePaths::new(&workspace, &alias_data)
            .unwrap()
            .directory()
    );
    fs::remove_file(&alias).unwrap();
    symlink(&workspace, &alias).unwrap();
    assert_eq!(
        WorkspacePaths::new(&workspace, &alias_data)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    fs::remove_file(&alias).unwrap();
    symlink(workspace.join("missing"), &alias).unwrap();
    assert_eq!(
        WorkspacePaths::new(&workspace, &alias_data)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    fs::remove_file(&alias).unwrap();
    symlink(&workspace, outside.join("workspaces")).unwrap();
    assert_eq!(
        WorkspacePaths::new(&workspace, &DataPaths::new(&outside).unwrap())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(fs::read_dir(&workspace).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn active_workspaces_are_the_ones_a_runtime_holds() {
    use cate_foundation::{WorkspaceStartupRegistry, active_workspaces, prepare_private_directory};
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};

    let fixture = TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
    let data = DataPaths::new(&fixture.root().join("d")).unwrap();
    assert!(active_workspaces(&data).unwrap().is_empty());
    assert!(!data.root.exists(), "listing must not create data");

    let mut leases = Vec::new();
    for name in ["b", "a"] {
        let folder = fixture.root().join(name);
        fs::create_dir(&folder).unwrap();
        let paths = WorkspacePaths::new(&folder, &data).unwrap();
        prepare_private_directory(paths.directory()).unwrap();
        let registry = paths.data_root().join("workspaces");
        let socket = UnixListener::bind(paths.socket()).unwrap();
        fs::set_permissions(paths.socket(), fs::Permissions::from_mode(0o600)).unwrap();
        let lease = WorkspaceStartupRegistry::acquire(&registry)
            .unwrap()
            .register(&paths)
            .unwrap();
        leases.push((paths.workspace().to_owned(), lease, socket));
    }
    let [b, a] = [0, 1].map(|index| leases[index].0.clone());
    assert_eq!(active_workspaces(&data).unwrap(), [a.clone(), b]);

    // A runtime that exited, and one whose folder is gone, are not listed.
    drop(leases.remove(0));
    assert_eq!(active_workspaces(&data).unwrap(), std::slice::from_ref(&a));
    fs::remove_dir(&a).unwrap();
    assert!(active_workspaces(&data).unwrap().is_empty());
}
