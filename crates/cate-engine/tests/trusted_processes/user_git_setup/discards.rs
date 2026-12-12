//! Discard for every kind of change Git restores, and untracked files, which
//! go to the trash of the fixture's home.
use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

#[cfg(target_os = "macos")]
const TRASH: &str = ".Trash";
#[cfg(not(target_os = "macos"))]
const TRASH: &str = ".local/share/Trash/files";

impl Workspace {
    async fn discard(&mut self, path: &str) {
        let plan = call::<PrepareDiscard>(&mut self.peer, &discard(path)).await;
        call::<ApplyDiscard>(&mut self.peer, &plan).await;
    }

    fn status(&self) -> String {
        self.git(&["status", "--porcelain", "--untracked-files=all"])
    }

    /// Nothing of an attempt stays in Git's folder.
    fn assert_clean_git_folder(&self) {
        for entry in fs::read_dir(self.root.join(".git")).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(!name.to_str().unwrap().starts_with("cate-"), "{name:?}");
        }
    }
}

#[test]
fn discard_restores_every_kind_of_tracked_change() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let root = workspace.root.clone();
        let large = vec![b'a'; 17 * 1024 * 1024];
        fs::write(root.join("binary"), b"\0stored").unwrap();
        fs::write(root.join("large"), &large).unwrap();
        fs::write(root.join("mode"), "same\n").unwrap();
        fs::write(root.join("replaced"), "file\n").unwrap();
        symlink("binary", root.join("link")).unwrap();
        workspace.git(&["add", "--all"]);
        workspace.git(&["commit", "--quiet", "-m", "Kinds"]);

        fs::write(root.join("binary"), b"\0edited").unwrap();
        fs::write(root.join("large"), vec![b'b'; 18 * 1024 * 1024]).unwrap();
        fs::set_permissions(root.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(root.join("replaced")).unwrap();
        symlink("large", root.join("replaced")).unwrap();
        fs::remove_file(root.join("link")).unwrap();
        symlink("mode", root.join("link")).unwrap();
        for name in ["binary", "large", "link", "mode", "replaced"] {
            assert!(workspace.status().contains(name), "{name}");
            workspace.discard(name).await;
            assert!(!workspace.status().contains(name), "{name}");
        }
        assert_eq!(workspace.status(), "");
        assert_eq!(fs::read(root.join("binary")).unwrap(), b"\0stored");
        assert_eq!(fs::read(root.join("large")).unwrap(), large);
        assert_eq!(
            fs::read_link(root.join("link")).unwrap(),
            Path::new("binary")
        );
        assert!(root.join("replaced").symlink_metadata().unwrap().is_file());
        workspace.assert_clean_git_folder();
        workspace.stop().await;
    });
}

#[test]
fn discard_recreates_a_file_whose_folder_is_gone() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let folder = workspace.root.join("a");
        fs::create_dir_all(folder.join("b")).unwrap();
        fs::write(folder.join("b/file"), "stored\n").unwrap();
        workspace.git(&["add", "--all"]);
        fs::remove_dir_all(&folder).unwrap();
        workspace.discard("a/b/file").await;
        assert_eq!(fs::read(folder.join("b/file")).unwrap(), b"stored\n");
        workspace.stop().await;
    });
}

#[test]
fn discard_never_follows_a_folder_replaced_by_a_link() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let root = workspace.root.clone();
        fs::create_dir(root.join("a")).unwrap();
        fs::write(root.join("a/file"), "stored\n").unwrap();
        workspace.git(&["add", "--all"]);
        let outside = workspace.home.join("outside");
        fs::rename(root.join("a"), &outside).unwrap();
        fs::write(outside.join("file"), "outside\n").unwrap();
        symlink(&outside, root.join("a")).unwrap();
        refused::<PrepareDiscard>(&mut workspace.peer, &discard("a/file")).await;
        assert_eq!(fs::read(outside.join("file")).unwrap(), b"outside\n");
        workspace.stop().await;
    });
}

#[test]
fn discarding_untracked_files_moves_them_to_the_trash() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let root = workspace.root.clone();
        let trash = workspace.home.join(TRASH);
        fs::create_dir(root.join("sub")).unwrap();
        symlink("notes.txt", root.join("link")).unwrap();
        for (name, content) in [("new.txt", "one"), ("sub/new.txt", "two")] {
            fs::write(root.join(name), content).unwrap();
            let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard(name)).await;
            assert_eq!(plan.diff.old, DiffSide::Missing);
            // Only what was confirmed goes.
            fs::write(root.join(name), "newer").unwrap();
            let error = refused::<ApplyDiscard>(&mut workspace.peer, &plan).await;
            assert_eq!(error.code, RpcErrorCode::Conflict);
            assert_eq!(fs::read(root.join(name)).unwrap(), b"newer");
            fs::write(root.join(name), content).unwrap();
            workspace.discard(name).await;
            assert!(!root.join(name).exists());
        }
        workspace.discard("link").await;
        assert_eq!(fs::read(trash.join("new.txt")).unwrap(), b"one");
        assert_eq!(fs::read(trash.join("new (2).txt")).unwrap(), b"two");
        assert_eq!(fs::read_link(trash.join("link")).unwrap(), Path::new(NOTES));
        assert_eq!(workspace.status(), "");
        workspace.assert_clean_git_folder();
        workspace.stop().await;
    });
}

#[test]
fn an_untracked_file_stays_when_the_trash_refuses_it() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let trash = workspace.home.join(TRASH);
        fs::create_dir_all(trash.parent().unwrap()).unwrap();
        fs::write(&trash, "not a folder").unwrap();
        let file = workspace.root.join("new.txt");
        fs::write(&file, "kept").unwrap();
        let plan = call::<PrepareDiscard>(&mut workspace.peer, &discard("new.txt")).await;
        refused::<ApplyDiscard>(&mut workspace.peer, &plan).await;
        assert_eq!(fs::read(&file).unwrap(), b"kept");
        workspace.assert_clean_git_folder();
        workspace.stop().await;
    });
}
