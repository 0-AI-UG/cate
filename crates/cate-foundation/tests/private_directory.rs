#![cfg(unix)]

use cate_foundation::prepare_private_directory;
use cate_test_support::TestRun;
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

#[test]
fn creates_private_missing_ancestors_and_is_repeatable() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("new/parent/leaf");
    prepare_private_directory(&path).unwrap();
    prepare_private_directory(&path).unwrap();
    for part in [
        fixture.root().join("new"),
        fixture.root().join("new/parent"),
        path,
    ] {
        assert_eq!(
            fs::metadata(part).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[test]
fn rejects_unsafe_existing_directory_without_changing_permissions_or_contents() {
    let fixture = TestRun::new().unwrap();
    let path = fixture.root().join("public");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(path.join("retain"), b"original").unwrap();
    assert_eq!(
        prepare_private_directory(&path).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(fs::read(path.join("retain")).unwrap(), b"original");
}

#[test]
fn rejects_symlinks_files_and_non_absolute_or_traversing_paths() {
    let fixture = TestRun::new().unwrap();
    let target = fixture.root().join("target");
    prepare_private_directory(&target).unwrap();
    let link = fixture.root().join("link");
    symlink(&target, &link).unwrap();
    assert_eq!(
        prepare_private_directory(&link).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let file = fixture.root().join("file");
    fs::write(&file, b"original").unwrap();
    assert_eq!(
        prepare_private_directory(&file).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read(file).unwrap(), b"original");
    for path in [Path::new("relative"), &fixture.root().join("../escape")] {
        assert_eq!(
            prepare_private_directory(path).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
