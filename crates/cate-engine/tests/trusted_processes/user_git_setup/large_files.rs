//! Stage of what Cate does not read itself: files over 16 MiB and links. The
//! user's Git stores them, as `git add` does.
use super::*;
use std::os::unix::fs::symlink;

const LARGE: usize = 16 * 1024 * 1024 + 1;

fn stage(path: &str) -> IndexEditRequest {
    IndexEditRequest {
        checkout: None,
        path: FilePath::Utf8(path.into()),
        previous_path: None,
        edit: IndexEdit::Stage,
    }
}

#[test]
fn a_file_over_16_mib_is_staged_as_git_add_does() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        let file = workspace.root.join("large.bin");
        fs::write(&file, vec![b'a'; LARGE]).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        // One it knows and one it does not know yet.
        for content in [b'a', b'b'] {
            fs::write(&file, vec![content; LARGE]).unwrap();
            let request = stage("large.bin");
            let plan = call::<PrepareIndexEdit>(&mut workspace.peer, &request).await;
            assert_eq!(plan.diff.new, DiffSide::TooLarge);
            call::<ApplyIndexEdit>(&mut workspace.peer, &plan).await;
            let expected = workspace.git(&["hash-object", "large.bin"]);
            let staged = workspace.git(&["ls-files", "--stage", "large.bin"]);
            assert_eq!(staged, format!("100755 {} 0\tlarge.bin\n", expected.trim()));
            workspace.git(&["cat-file", "-e", expected.trim()]);
        }
        assert_eq!(workspace.git(&["status", "--short"]), "A  large.bin\n");
        workspace.git(&["fsck", "--strict"]);
        workspace.stop().await;
    });
}

#[test]
fn a_large_file_that_changed_or_that_git_refuses_is_not_staged() {
    run(async {
        let mut workspace = Workspace::start("[include]\n\tpath = filters\n", true).await;
        let file = workspace.root.join("large.bin");
        let index = workspace.root.join(".git/index");
        fs::write(&file, vec![b'a'; LARGE]).unwrap();
        let before = fs::read(&index).unwrap();
        let request = stage("large.bin");
        let plan = call::<PrepareIndexEdit>(&mut workspace.peer, &request).await;
        fs::write(&file, vec![b'b'; LARGE]).unwrap();
        refused::<ApplyIndexEdit>(&mut workspace.peer, &plan).await;
        assert_eq!(fs::read(&index).unwrap(), before);

        // Its filter edits the file while Git stores it, then one fails.
        let script = |line: &str| {
            install_program(&workspace.home.join("bin"), "mark-large", line);
        };
        fs::write(
            workspace.home.join("filters"),
            "[filter \"large\"]\n\tclean = mark-large\n\trequired = true\n",
        )
        .unwrap();
        let attributes = workspace.root.join(".git/info/attributes");
        fs::write(attributes, "large.bin filter=large\n").unwrap();
        for line in [
            format!("cat > /dev/null; echo more >> '{}'; echo x", file.display()),
            "exit 1".to_owned(),
        ] {
            script(&line);
            let plan = call::<PrepareIndexEdit>(&mut workspace.peer, &request).await;
            refused::<ApplyIndexEdit>(&mut workspace.peer, &plan).await;
            assert_eq!(fs::read(&index).unwrap(), before);
        }
        assert!(!workspace.root.join(".git/index.lock").exists());
        workspace.stop().await;
    });
}

#[test]
fn a_link_is_staged_as_a_link() {
    run(async {
        let mut workspace = Workspace::start("", true).await;
        symlink("/outside/of/it", workspace.root.join("link")).unwrap();
        let plan = call::<PrepareIndexEdit>(&mut workspace.peer, &stage("link")).await;
        call::<ApplyIndexEdit>(&mut workspace.peer, &plan).await;
        assert!(
            workspace
                .git(&["ls-files", "--stage", "link"])
                .starts_with("120000 ")
        );
        assert_eq!(
            workspace.git(&["cat-file", "blob", ":link"]),
            "/outside/of/it"
        );
        workspace.stop().await;
    });
}

#[test]
fn an_untrusted_workspace_stages_no_large_file() {
    run(async {
        let mut workspace = Workspace::start("", false).await;
        fs::write(workspace.root.join("large.bin"), vec![b'a'; LARGE]).unwrap();
        refused::<PrepareIndexEdit>(&mut workspace.peer, &stage("large.bin")).await;
        assert_eq!(workspace.git(&["ls-files"]), "notes.txt\n");
        workspace.stop().await;
    });
}
