#![cfg(unix)]

use cate_foundation::ConfinedDirectory;
use cate_test_support::TestRun;
use std::{
    ffi::OsStr,
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt, symlink},
    },
    path::Path,
};

#[test]
fn bounded_reads_preserve_native_names_and_relative_symlinks() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::write(root.join("plain"), b"data").unwrap();
    fs::write(root.join("empty"), b"").unwrap();
    let native = Path::new(OsStr::from_bytes(b"native-\xff"));
    // APFS rejects non-UTF-8 file names; preserve that OS decision rather than
    // converting the requested name to a different UTF-8 path.
    let native_created = match fs::write(root.join(native), b"native bytes") {
        Ok(()) => true,
        Err(error)
            if cfg!(target_os = "macos")
                && error.raw_os_error() == Some(rustix::io::Errno::ILSEQ.raw_os_error()) =>
        {
            false
        }
        Err(error) => panic!("native name creation failed: {error}"),
    };
    fs::write(root.join("日本語"), b"unicode").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    symlink("../plain", root.join("nested/link")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    assert_eq!(directory.read(Path::new("plain"), 4).unwrap(), b"data");
    assert_eq!(directory.read(Path::new("empty"), 0).unwrap(), b"");
    if native_created {
        assert_eq!(directory.read(native, 12).unwrap(), b"native bytes");
    } else {
        assert!(directory.read(native, 12).is_err());
    }
    assert_eq!(directory.read(Path::new("日本語"), 7).unwrap(), b"unicode");
    assert_eq!(
        directory.read(Path::new("nested/link"), 4).unwrap(),
        b"data"
    );
    assert_eq!(
        directory.read(Path::new("plain"), 3).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        directory
            .read(Path::new("plain"), usize::MAX)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn rejects_traversal_absolute_links_and_trailing_slash_escapes() {
    let fixture = TestRun::new().unwrap();
    let base = fs::canonicalize(fixture.root()).unwrap();
    let root = base.join("workspace");
    let private = base.join("private");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&private).unwrap();
    fs::write(private.join("sentinel"), b"private runtime data").unwrap();
    fs::write(root.join("inside"), b"safe").unwrap();
    symlink(&private, root.join("escape")).unwrap();
    symlink("escape/", root.join("indirect")).unwrap();
    symlink("../private", root.join("relative-escape")).unwrap();
    symlink(root.join("inside"), root.join("absolute-inside")).unwrap();
    symlink("loop", root.join("loop")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    for path in [
        "",
        ".",
        "..",
        "../private/sentinel",
        "escape/sentinel",
        "indirect/sentinel",
        "relative-escape/sentinel",
        "absolute-inside",
        "loop",
        "nul\0name",
    ] {
        assert!(
            directory.read(Path::new(path), 1024).is_err(),
            "accepted {path:?}"
        );
    }
    assert!(directory.read(&private.join("sentinel"), 1024).is_err());
    // Exercise the upstream resolver directly: refusing directory reads in our
    // adapter alone would otherwise hide the trailing-slash vulnerability.
    let cap = cap_std::fs::Dir::from_std_file(fs::File::open(&root).unwrap());
    assert!(cap.open_dir("escape/").is_err());
    assert!(cap.open_dir("indirect").is_err());
    assert_eq!(
        fs::read(private.join("sentinel")).unwrap(),
        b"private runtime data"
    );
}

#[test]
fn replaced_or_aliased_root_requires_new_authorization() {
    let fixture = TestRun::new().unwrap();
    let base = fs::canonicalize(fixture.root()).unwrap();
    let root = base.join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"original").unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    symlink(&root, base.join("alias")).unwrap();
    assert!(ConfinedDirectory::open(&base.join("alias")).is_err());
    assert!(ConfinedDirectory::open(Path::new("relative")).is_err());
    let pending_rename = directory
        .prepare_rename_entry(Path::new("file"), Path::new("renamed"))
        .unwrap();
    fs::rename(&root, base.join("retired")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"replacement").unwrap();
    assert_eq!(
        directory.read(Path::new("file"), 1024).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        directory
            .create_directory(Path::new("new-directory"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!root.join("new-directory").exists());
    assert!(!base.join("retired/new-directory").exists());
    assert_eq!(
        directory
            .create_empty_file(Path::new("new-file"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!root.join("new-file").exists());
    assert!(!base.join("retired/new-file").exists());
    assert_eq!(
        pending_rename.publish().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(fs::read(root.join("file")).unwrap(), b"replacement");
    assert_eq!(fs::read(base.join("retired/file")).unwrap(), b"original");
    assert!(!root.join("renamed").exists());
    assert!(!base.join("retired/renamed").exists());
    fs::remove_dir_all(&root).unwrap();
    symlink(base.join("retired"), &root).unwrap();
    assert!(directory.read(Path::new("file"), 1024).is_err());
    assert!(
        directory
            .create_directory(Path::new("new-directory"))
            .is_err()
    );
    assert!(!base.join("retired/new-directory").exists());
}

#[test]
fn confined_rename_moves_regular_files_and_directories_without_overwriting() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::create_dir(root.join("siblings")).unwrap();
    fs::create_dir(root.join("siblings/old-directory")).unwrap();
    fs::write(root.join("siblings/old-directory/child"), b"child").unwrap();
    fs::write(root.join("siblings/old-file"), b"file").unwrap();
    fs::write(root.join("siblings/occupied"), b"keep").unwrap();
    symlink("absent", root.join("siblings/dangling")).unwrap();
    symlink("siblings", root.join("parent-alias")).unwrap();
    symlink("old-file", root.join("siblings/leaf-alias")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    let prepare = |source: &str, destination: &str| {
        directory.prepare_rename_entry(Path::new(source), Path::new(destination))
    };

    for occupied in [
        "siblings/old-file",
        "siblings/occupied",
        "siblings/dangling",
    ] {
        assert_eq!(
            prepare("siblings/old-file", occupied).err().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    assert_eq!(fs::read(root.join("siblings/occupied")).unwrap(), b"keep");
    assert_eq!(
        fs::read_link(root.join("siblings/dangling")).unwrap(),
        Path::new("absent")
    );

    for (source, destination, kind) in [
        (
            "siblings/old-file",
            "other-parent",
            io::ErrorKind::InvalidInput,
        ),
        (
            "siblings/leaf-alias",
            "siblings/new-alias",
            io::ErrorKind::InvalidInput,
        ),
        (
            "siblings/dangling",
            "siblings/new-alias",
            io::ErrorKind::InvalidInput,
        ),
        (
            "parent-alias/old-file",
            "parent-alias/new-file",
            io::ErrorKind::NotADirectory,
        ),
        (
            "siblings/old-file",
            "siblings/new-file/",
            io::ErrorKind::InvalidInput,
        ),
        (
            "siblings/missing",
            "siblings/new-file",
            io::ErrorKind::NotFound,
        ),
    ] {
        assert_eq!(
            prepare(source, destination).err().unwrap().kind(),
            kind,
            "{source} -> {destination}"
        );
    }

    let expected = fs::metadata(root.join("siblings/old-file")).unwrap();
    let rename = prepare("siblings/old-file", "siblings/新しい").unwrap();
    assert_eq!(rename.source_identity(), (expected.dev(), expected.ino()));
    assert!(!rename.source_is_directory());
    rename.publish().unwrap();
    assert!(!root.join("siblings/old-file").exists());
    assert_eq!(
        fs::metadata(root.join("siblings/新しい")).unwrap().ino(),
        expected.ino()
    );
    assert_eq!(fs::read(root.join("siblings/新しい")).unwrap(), b"file");

    let rename = prepare("siblings/old-directory", "siblings/new-directory").unwrap();
    assert!(rename.source_is_directory());
    rename.publish().unwrap();
    assert!(!root.join("siblings/old-directory").exists());
    assert_eq!(
        fs::read(root.join("siblings/new-directory/child")).unwrap(),
        b"child"
    );
}

#[test]
fn confined_rename_rechecks_prepared_source_destination_and_parent() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::create_dir(root.join("parent")).unwrap();
    fs::write(root.join("parent/source"), b"original").unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    let prepare = || {
        directory
            .prepare_rename_entry(Path::new("parent/source"), Path::new("parent/destination"))
            .unwrap()
    };
    let source = root.join("parent/source");
    let destination = root.join("parent/destination");

    let rename = prepare();
    fs::write(&destination, b"competing").unwrap();
    let failure = rename.publish_observed().unwrap_err();
    assert_eq!(failure.error.kind(), io::ErrorKind::AlreadyExists);
    assert!(failure.source_unchanged);
    assert_eq!(fs::read(&source).unwrap(), b"original");
    assert_eq!(fs::read(&destination).unwrap(), b"competing");
    fs::remove_file(&destination).unwrap();

    let rename = prepare();
    let retained = root.join("parent/retained");
    fs::rename(&source, &retained).unwrap();
    fs::write(&source, b"replacement").unwrap();
    let failure = rename.publish_observed().unwrap_err();
    assert_eq!(failure.error.kind(), io::ErrorKind::Interrupted);
    assert!(!failure.source_unchanged);
    assert_eq!(fs::read(&source).unwrap(), b"replacement");
    assert_eq!(fs::read(&retained).unwrap(), b"original");
    assert!(!destination.exists());

    let rename = prepare();
    let replacement = root.join("parent/replacement");
    fs::rename(&source, &replacement).unwrap();
    symlink("replacement", &source).unwrap();
    assert_eq!(
        rename.publish().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(fs::read_link(&source).unwrap(), Path::new("replacement"));
    assert!(!destination.exists());
    fs::remove_file(&source).unwrap();
    fs::rename(&replacement, &source).unwrap();

    let rename = prepare();
    fs::rename(root.join("parent"), root.join("retired-parent")).unwrap();
    fs::create_dir(root.join("parent")).unwrap();
    fs::write(&source, b"new parent").unwrap();
    assert_eq!(
        rename.publish().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(fs::read(&source).unwrap(), b"new parent");
    assert_eq!(
        fs::read(root.join("retired-parent/source")).unwrap(),
        b"replacement"
    );
    assert!(!destination.exists());
    assert!(!root.join("retired-parent/destination").exists());
}

#[test]
fn confined_removal_deletes_the_observed_entry_without_following_links() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    let outside = fixture.root().join("outside");
    fs::create_dir_all(root.join("workspace/folder/nested")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), b"outside").unwrap();
    fs::write(root.join("workspace/folder/nested/file"), b"inner").unwrap();
    symlink(&outside, root.join("workspace/folder/link")).unwrap();
    fs::write(root.join("workspace/file"), b"file").unwrap();
    let workspace = root.join("workspace");
    let directory = ConfinedDirectory::open(&workspace).unwrap();

    let removal = directory.prepare_remove_entry(Path::new("folder")).unwrap();
    assert!(removal.source_is_directory());
    removal.publish_observed().unwrap();
    assert!(!workspace.join("folder").exists());
    assert_eq!(fs::read(outside.join("kept")).unwrap(), b"outside");

    let removal = directory.prepare_remove_entry(Path::new("file")).unwrap();
    assert!(!removal.source_is_directory());
    fs::remove_file(workspace.join("file")).unwrap();
    fs::write(workspace.join("file"), b"replacement").unwrap();
    let failure = removal.publish_observed().unwrap_err();
    assert_eq!(failure.error.kind(), io::ErrorKind::Interrupted);
    assert!(!failure.source_unchanged);
    assert_eq!(fs::read(workspace.join("file")).unwrap(), b"replacement");
    directory
        .prepare_remove_entry(Path::new("file"))
        .unwrap()
        .publish_observed()
        .unwrap();
    assert!(!workspace.join("file").exists());

    for refused in [".", "missing", "../outside"] {
        assert!(directory.prepare_remove_entry(Path::new(refused)).is_err());
    }
    assert!(workspace.exists());

    // A symlink is unlinked by its own identity; its target stays.
    symlink("missing", workspace.join("alias")).unwrap();
    symlink(&outside, workspace.join("outside-link")).unwrap();
    let removal = directory
        .prepare_remove_entry(Path::new("outside-link"))
        .unwrap();
    let link = fs::symlink_metadata(workspace.join("outside-link")).unwrap();
    assert_eq!(removal.source_identity(), (link.dev(), link.ino()));
    assert!(!removal.source_is_directory());
    removal.publish_observed().unwrap();
    assert!(fs::symlink_metadata(workspace.join("outside-link")).is_err());
    assert_eq!(fs::read(outside.join("kept")).unwrap(), b"outside");
    let removal = directory.prepare_remove_entry(Path::new("alias")).unwrap();
    fs::remove_file(workspace.join("alias")).unwrap();
    symlink("elsewhere", workspace.join("alias")).unwrap();
    let failure = removal.publish_observed().unwrap_err();
    assert!(!failure.source_unchanged);
    assert_eq!(
        fs::read_link(workspace.join("alias")).unwrap(),
        Path::new("elsewhere")
    );
    directory
        .prepare_remove_entry(Path::new("alias"))
        .unwrap()
        .publish_observed()
        .unwrap();
    assert!(fs::symlink_metadata(workspace.join("alias")).is_err());
}

#[test]
fn confined_move_preserves_file_and_directory_identity_across_authorized_parents() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::create_dir_all(root.join("source/parent/folder")).unwrap();
    fs::create_dir_all(root.join("destination/parent")).unwrap();
    fs::write(root.join("source/parent/file"), b"source file").unwrap();
    fs::write(root.join("source/parent/folder/child"), b"child file").unwrap();
    let source = ConfinedDirectory::open(&root.join("source")).unwrap();
    let destination = ConfinedDirectory::open(&root.join("destination")).unwrap();
    let dest_parent = fs::metadata(root.join("destination/parent")).unwrap();

    for (from, to, is_directory) in [
        ("parent/file", "parent/moved-file", false),
        ("parent/folder", "parent/moved-folder", true),
    ] {
        let old_path = root.join("source").join(from);
        let new_path = root.join("destination").join(to);
        let before = fs::metadata(&old_path).unwrap();
        let transfer = source
            .prepare_move_entry(Path::new(from), &destination, Path::new(to))
            .unwrap();
        assert_eq!(transfer.source_identity(), (before.dev(), before.ino()));
        assert_eq!(transfer.source_is_directory(), is_directory);
        assert_eq!(
            transfer.destination_parent_identity(),
            (dest_parent.dev(), dest_parent.ino())
        );
        transfer.publish().unwrap();
        assert_eq!(
            fs::symlink_metadata(old_path).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let after = fs::metadata(new_path).unwrap();
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
    }
    assert_eq!(
        fs::read(root.join("destination/parent/moved-file")).unwrap(),
        b"source file"
    );
    assert_eq!(
        fs::read(root.join("destination/parent/moved-folder/child")).unwrap(),
        b"child file"
    );
}

#[test]
fn confined_move_preserves_late_collision_and_refuses_changed_or_aliased_parents() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::create_dir_all(root.join("left/parent")).unwrap();
    fs::create_dir_all(root.join("right/parent")).unwrap();
    fs::write(root.join("left/parent/file"), b"original").unwrap();
    symlink("parent", root.join("right/alias")).unwrap();
    let source = ConfinedDirectory::open(&root.join("left")).unwrap();
    let destination = ConfinedDirectory::open(&root.join("right")).unwrap();
    let prepare = |path: &str| {
        source.prepare_move_entry(Path::new("parent/file"), &destination, Path::new(path))
    };
    assert_eq!(
        prepare("alias/file").err().unwrap().kind(),
        io::ErrorKind::NotADirectory
    );
    assert_eq!(
        prepare("../outside").err().unwrap().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        prepare("missing/file").err().unwrap().kind(),
        io::ErrorKind::NotFound
    );

    let new_path = root.join("right/parent/file");
    let transfer = prepare("parent/file").unwrap();
    symlink("missing", &new_path).unwrap();
    let failure = transfer.publish_observed().unwrap_err();
    assert_eq!(failure.error.kind(), io::ErrorKind::AlreadyExists);
    assert!(failure.source_unchanged);
    assert_eq!(fs::read_link(&new_path).unwrap(), Path::new("missing"));
    fs::remove_file(&new_path).unwrap();

    let transfer = prepare("parent/file").unwrap();
    fs::rename(root.join("right/parent"), root.join("right/retired")).unwrap();
    fs::create_dir(root.join("right/parent")).unwrap();
    let failure = transfer.publish_observed().unwrap_err();
    assert_eq!(failure.error.kind(), io::ErrorKind::Interrupted);
    assert!(failure.source_unchanged);
    assert!(!root.join("right/retired/file").exists());

    let transfer = prepare("parent/file").unwrap();
    fs::rename(root.join("left/parent"), root.join("left/retired")).unwrap();
    fs::create_dir(root.join("left/parent")).unwrap();
    let failure = transfer.publish_observed().unwrap_err();
    assert_eq!(failure.error.kind(), io::ErrorKind::Interrupted);
    assert!(!failure.source_unchanged);
    assert_eq!(
        fs::read(root.join("left/retired/file")).unwrap(),
        b"original"
    );
    assert!(!new_path.exists());
}

#[test]
fn directory_creation_is_exclusive_under_an_existing_unaliased_parent() {
    let fixture = TestRun::new().unwrap();
    let base = fs::canonicalize(fixture.root()).unwrap();
    let root = base.join("workspace");
    let outside = base.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("parent")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("file"), b"keep").unwrap();
    symlink("parent", root.join("local-alias")).unwrap();
    symlink("../outside", root.join("escape")).unwrap();
    symlink("absent", root.join("dangling")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();

    let nested = Path::new("parent/新規/");
    directory.create_directory(nested).unwrap();
    let created = fs::symlink_metadata(root.join("parent/新規")).unwrap();
    assert!(created.is_dir());
    assert_eq!(created.permissions().mode() & 0o077, 0);
    for path in [
        nested,
        Path::new("file"),
        Path::new("local-alias"),
        Path::new("dangling"),
    ] {
        assert_eq!(
            directory.create_directory(path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    assert_eq!(fs::read(root.join("file")).unwrap(), b"keep");
    assert_eq!(
        fs::read_link(root.join("dangling")).unwrap(),
        Path::new("absent")
    );

    for (path, kind) in [
        ("absent/child", io::ErrorKind::NotFound),
        ("file/child", io::ErrorKind::NotADirectory),
        ("../outside/child", io::ErrorKind::InvalidInput),
        ("new/./", io::ErrorKind::InvalidInput),
        (".", io::ErrorKind::InvalidInput),
        ("", io::ErrorKind::InvalidInput),
    ] {
        assert_eq!(
            directory
                .create_directory(Path::new(path))
                .unwrap_err()
                .kind(),
            kind,
            "{path:?}"
        );
    }
    assert!(
        directory
            .create_directory(Path::new("local-alias/child"))
            .is_err()
    );
    assert!(
        directory
            .create_directory(Path::new("escape/child"))
            .is_err()
    );
    assert!(!root.join("absent").exists());
    assert!(!root.join("new").exists());
    assert!(!root.join("parent/child").exists());
    assert!(!outside.join("child").exists());

    std::thread::scope(|scope| {
        let child = Path::new("one-winner");
        let shared = &directory;
        let first = scope.spawn(move || shared.create_directory(child));
        let second = directory.create_directory(child);
        let (first, second) = (first.join().unwrap(), second);
        assert!(
            matches!((first, second), (Ok(()), Err(error)) | (Err(error), Ok(())) if error.kind() == io::ErrorKind::AlreadyExists)
        );
    });
}

#[test]
fn empty_file_creation_is_exclusive_and_never_traverses_a_parent_alias() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::create_dir(root.join("parent")).unwrap();
    fs::write(root.join("occupied"), b"preserve").unwrap();
    symlink("occupied", root.join("file-alias")).unwrap();
    symlink("missing", root.join("dangling")).unwrap();
    symlink("parent", root.join("parent-alias")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();

    let path = Path::new("parent/新規");
    directory.create_empty_file(path).unwrap();
    let created = fs::symlink_metadata(root.join(path)).unwrap();
    assert!(created.is_file());
    assert_eq!(created.permissions().mode() & 0o077, 0);
    assert!(fs::read(root.join(path)).unwrap().is_empty());
    for occupied in [
        path,
        Path::new("occupied"),
        Path::new("file-alias"),
        Path::new("dangling"),
        Path::new("parent"),
    ] {
        assert_eq!(
            directory.create_empty_file(occupied).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
    assert_eq!(fs::read(root.join("occupied")).unwrap(), b"preserve");
    assert_eq!(
        fs::read_link(root.join("file-alias")).unwrap(),
        Path::new("occupied")
    );
    assert_eq!(
        fs::read_link(root.join("dangling")).unwrap(),
        Path::new("missing")
    );
    assert!(
        directory
            .create_empty_file(Path::new("parent-alias/child"))
            .is_err()
    );
    assert!(!root.join("parent/child").exists());
    assert_eq!(
        directory
            .create_empty_file(Path::new("missing/child"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert!(!root.join("missing").exists());
    for invalid in ["leaf/", "leaf/.", "leaf/./"] {
        assert_eq!(
            directory
                .create_empty_file(Path::new(invalid))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    assert!(!root.join("leaf").exists());

    std::thread::scope(|scope| {
        let child = Path::new("one-winner-file");
        let shared = &directory;
        let first = scope.spawn(move || shared.create_empty_file(child));
        let second = directory.create_empty_file(child);
        let (first, second) = (first.join().unwrap(), second);
        assert!(
            matches!((first, second), (Ok(()), Err(error)) | (Err(error), Ok(())) if error.kind() == io::ErrorKind::AlreadyExists)
        );
        assert!(fs::read(root.join(child)).unwrap().is_empty());
    });
}

#[test]
fn special_files_are_rejected_without_waiting_for_a_writer() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("fifo"))
            .status()
            .unwrap()
            .success()
    );
    fs::create_dir(root.join("directory")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    assert_eq!(
        directory
            .prepare_rename_entry(Path::new("fifo"), Path::new("new-fifo"))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    for path in ["fifo", "directory"] {
        assert!(directory.read_canonical(Path::new(path), 1024).is_err());
        assert_eq!(
            directory.read(Path::new(path), 1024).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[test]
fn concurrent_symlink_replacement_never_returns_outside_contents() {
    let fixture = TestRun::new().unwrap();
    let base = fs::canonicalize(fixture.root()).unwrap();
    let root = base.join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("safe"), b"safe").unwrap();
    fs::write(base.join("private"), b"private runtime data").unwrap();
    symlink("safe", root.join("link")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    assert_eq!(directory.read(Path::new("link"), 1024).unwrap(), b"safe");
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let barrier_ref = &barrier;
        let root_ref = &root;
        let writer = scope.spawn(move || {
            barrier_ref.wait();
            for index in 0..1000 {
                symlink(
                    if index % 2 == 0 { "../private" } else { "safe" },
                    root_ref.join("next"),
                )
                .unwrap();
                fs::rename(root_ref.join("next"), root_ref.join("link")).unwrap();
            }
        });
        barrier.wait();
        for _ in 0..1000 {
            if let Ok(bytes) = directory.read(Path::new("link"), 1024) {
                assert_eq!(bytes, b"safe");
            }
            if let Ok(capture) = directory.read_canonical(Path::new("link"), 1024) {
                assert_eq!(capture.bytes, b"safe");
                assert_eq!(capture.path, Path::new("safe"));
            }
        }
        writer.join().unwrap();
    });
}

#[test]
fn directory_pages_are_bounded_complete_and_do_not_follow_entry_symlinks() {
    use cate_foundation::DirectoryEntryKind;
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    for index in 0..301 {
        fs::write(root.join("sub").join(format!("entry-{index:04}")), []).unwrap();
    }
    fs::create_dir(root.join("sub/dir")).unwrap();
    symlink("../../outside", root.join("sub/link")).unwrap();
    let owner = ConfinedDirectory::open(&root).unwrap();
    let mut cursor = owner.list(Path::new("sub")).unwrap();
    let mut names = std::collections::BTreeMap::new();
    let mut pages = 0;
    loop {
        let page = cursor.next_page(17, 160).unwrap();
        pages += 1;
        assert!(page.entries.len() <= 17);
        assert!(
            page.entries
                .iter()
                .map(|entry| entry.name.as_bytes().len())
                .sum::<usize>()
                <= 160
        );
        for entry in page.entries {
            if entry.kind == DirectoryEntryKind::Symlink {
                // The link's own identity; its dangling target is not followed.
                let link = fs::symlink_metadata(root.join("sub/link")).unwrap();
                assert_eq!(entry.identity, Some((link.dev(), link.ino())));
            }
            assert!(names.insert(entry.name, entry.kind).is_none());
        }
        if page.complete {
            break;
        }
    }
    assert!(pages > 17);
    assert_eq!(names.len(), 303);
    assert_eq!(names[OsStr::new("link")], DirectoryEntryKind::Symlink);
    assert_eq!(names[OsStr::new("dir")], DirectoryEntryKind::Directory);
    assert!(owner.list(Path::new("sub/link")).is_err());
    assert!(owner.list(Path::new("../outside")).is_err());
    let mut root_listing = owner.list(Path::new(".")).unwrap();
    assert_eq!(root_listing.next_page(10, 100).unwrap().entries.len(), 1);
}

#[test]
fn listed_capture_requires_the_observed_regular_file_and_exact_directory() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("selected"), b"observed").unwrap();
    fs::write(sub.join("other"), b"other").unwrap();
    symlink("selected", sub.join("link")).unwrap();
    symlink("sub", root.join("alias")).unwrap();

    let root = ConfinedDirectory::open(&root).unwrap();
    let mut listing = root.list(Path::new("sub")).unwrap();
    let page = listing.next_page(10, 100).unwrap();
    let selected = OsStr::new("selected");
    let observed = page
        .entries
        .iter()
        .find(|entry| entry.name == selected)
        .unwrap()
        .identity
        .unwrap();
    let native = fs::symlink_metadata(sub.join(selected)).unwrap();
    assert_eq!(observed, (native.dev(), native.ino()));
    let other = page
        .entries
        .iter()
        .find(|entry| entry.name == "other")
        .unwrap()
        .identity
        .unwrap();
    assert_ne!(other, observed);
    let link = page
        .entries
        .iter()
        .find(|entry| entry.name == "link")
        .unwrap();
    // A symlink row carries the link's own identity, which never reads its target.
    let native_link = fs::symlink_metadata(sub.join("link")).unwrap();
    assert_eq!(link.identity, Some((native_link.dev(), native_link.ino())));
    let link_identity = link.identity.unwrap();

    let observation = listing.observation();
    assert!(
        observation
            .read_listed(OsStr::new("link"), link_identity, 8)
            .is_err()
    );
    assert_eq!(
        observation.read_listed(selected, observed, 8).unwrap(),
        b"observed"
    );
    let mut destination = [0; 8];
    assert_eq!(
        observation
            .copy_listed(selected, observed, 8, &mut destination.as_mut_slice())
            .unwrap(),
        8
    );
    assert_eq!(&destination, b"observed");
    assert_eq!(
        observation
            .read_listed(selected, observed, 7)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        observation
            .read_listed(selected, other, 64)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    for name in ["../selected", "selected/", "sub/selected", ".", ""] {
        assert_eq!(
            observation
                .read_listed(OsStr::new(name), observed, 64)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    assert!(observation.read_listed(&link.name, observed, 64).is_err());
    let alias = root.list(Path::new("alias")).unwrap();
    assert!(
        alias
            .observation()
            .read_listed(selected, observed, 64)
            .is_err()
    );

    struct AppendOnWrite {
        source: fs::File,
        copied: Vec<u8>,
    }
    impl io::Write for AppendOnWrite {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            io::Write::write_all(&mut self.source, b"+")?;
            io::Write::write(&mut self.copied, bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut growing = AppendOnWrite {
        source: fs::OpenOptions::new()
            .append(true)
            .open(sub.join(selected))
            .unwrap(),
        copied: Vec::new(),
    };
    assert_eq!(
        observation
            .copy_listed(selected, observed, 8, &mut growing)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(growing.copied, b"observed");

    fs::rename(sub.join("other"), sub.join(selected)).unwrap();
    assert_eq!(
        observation
            .read_listed(selected, observed, 64)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
}

#[test]
fn directory_continuations_reject_changed_or_relocated_authority() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    for name in ["a", "b", "c"] {
        fs::write(root.join("sub").join(name), []).unwrap();
    }
    let owner = ConfinedDirectory::open(&root).unwrap();
    let mut cursor = owner.list(Path::new("sub")).unwrap();
    assert!(!cursor.next_page(1, 100).unwrap().complete);
    fs::write(root.join("sub/new"), []).unwrap();
    assert_eq!(
        cursor.next_page(1, 100).err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    let mut cursor = owner.list(Path::new("sub")).unwrap();
    cursor.next_page(1, 100).unwrap();
    fs::rename(root.join("sub"), root.join("moved")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    assert_eq!(
        cursor.next_page(1, 100).err().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    let mut cursor = owner.list(Path::new(".")).unwrap();
    let retired = root.with_extension("retired");
    fs::rename(&root, &retired).unwrap();
    fs::create_dir(&root).unwrap();
    assert_eq!(
        cursor.next_page(1, 100).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::remove_dir(&root).unwrap();
    fs::rename(&retired, &root).unwrap();
}

#[test]
fn canonical_capture_binds_aliases_and_hard_links_to_regular_file_bytes() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    fs::write(root.join("plain"), b"inside").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    symlink("../plain", root.join("nested/alias")).unwrap();
    fs::hard_link(root.join("plain"), root.join("hard")).unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    let plain = directory.read_canonical(Path::new("plain"), 6).unwrap();
    let alias = directory
        .read_canonical(Path::new("nested/alias"), 6)
        .unwrap();
    let hard = directory.read_canonical(Path::new("hard"), 6).unwrap();
    assert_eq!(plain.path, Path::new("plain"));
    assert_eq!(alias.path, plain.path);
    assert_eq!(alias.identity, plain.identity);
    assert_eq!(hard.identity, plain.identity);
    assert_eq!(hard.bytes, b"inside");
    symlink("loop", root.join("loop")).unwrap();
    symlink(root.join("plain"), root.join("absolute")).unwrap();
    symlink("plain/", root.join("slash")).unwrap();
    symlink("plain/.", root.join("dot")).unwrap();
    symlink("nested/alias/", root.join("indirect-slash")).unwrap();
    for path in [
        "loop",
        "absolute",
        "plain/",
        "plain/.",
        "slash",
        "dot",
        "indirect-slash",
    ] {
        assert!(
            directory.read_canonical(Path::new(path), 100).is_err(),
            "accepted {path:?}"
        );
    }
    assert!(directory.read_unaliased(Path::new("plain/."), 100).is_err());
    symlink("nested/.", root.join("nested-directory")).unwrap();
    let through_directory = directory
        .read_canonical(Path::new("nested-directory/alias"), 6)
        .unwrap();
    assert_eq!(through_directory.path, plain.path);
    assert_eq!(through_directory.identity, plain.identity);
    assert_eq!(through_directory.bytes, plain.bytes);
    assert!(directory.read_canonical(Path::new("plain"), 5).is_err());
    assert!(
        directory
            .read_canonical(Path::new("../outside"), 100)
            .is_err()
    );
    assert!(directory.read_canonical(Path::new("nested"), 100).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn canonical_capture_can_traverse_search_only_directory() {
    let fixture = TestRun::new().unwrap();
    let root = fs::canonicalize(fixture.root()).unwrap();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("file"), b"inside").unwrap();
    let directory = ConfinedDirectory::open(&root).unwrap();
    let permissions = fs::metadata(&nested).unwrap().permissions();
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o100)).unwrap();
    let capture = directory.read_canonical(Path::new("nested/file"), 6);
    fs::set_permissions(&nested, permissions).unwrap();
    assert_eq!(capture.unwrap().bytes, b"inside");
}
