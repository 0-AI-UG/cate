use super::*;

fn linked_checkout(primary: &Path, destination: &Path) {
    git(
        primary,
        &[
            "worktree",
            "add",
            "--detach",
            destination.to_str().unwrap(),
            "HEAD",
        ],
    );
}

fn request(registration: &str) -> skill::WorktreeSkillRequest {
    skill::WorktreeSkillRequest {
        registration: FilePath::Utf8(registration.into()),
        target: skill::BundledSkillTarget {
            id: "cate/mirror".into(),
            provider: AgentProvider::Codex,
        },
    }
}

#[test]
#[ignore = "gap: skill-mirror-keeps-ownership-after-local-edit"]
fn updating_a_locally_edited_mirror_relinquishes_ownership_without_overwriting() {
    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &[("mirror", "v1\n")]);
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let linked = fixture.root().join("mirror-checkout");
        reconcile_legacy_seed(&config).await;
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let request = request("mirror-checkout");
        output::<skill::InstallBundled>(peer.call::<skill::InstallBundled>(&request.target).await);
        linked_checkout(workspace, &linked);
        assert_eq!(
            output::<skill::SyncWorktree>(peer.call::<skill::SyncWorktree>(&request).await),
            skill::WorktreeSkillSync::Copied
        );
        let relative = Path::new(".codex/skills/mirror");
        let mirror = linked.join(relative);
        let marker = mirror.join(".cate-skill-mirror.json");
        assert!(marker.is_file());
        fs::write(mirror.join("SKILL.md"), b"local edit").unwrap();
        fs::write(workspace.join(relative).join("SKILL.md"), b"v2\n").unwrap();
        let result = peer.call::<skill::SyncWorktree>(&request).await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        assert_eq!(fs::read(mirror.join("SKILL.md")).unwrap(), b"local edit");
        assert!(
            !marker.exists(),
            "a locally edited mirror must relinquish ownership after sync: {result:?}"
        );
        assert!(matches!(result, Reply::Ok(_)), "{result:?}");
    });
}

#[test]
#[ignore = "gap: skill-mirror-rejects-preexisting-unowned-copy"]
fn syncing_an_unowned_preexisting_skill_preserves_it_without_a_mirror_error() {
    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &[("mirror", "v1\n")]);
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let linked = fixture.root().join("mirror-checkout");
        let mirror = linked.join(".codex/skills/mirror");
        linked_checkout(workspace, &linked);
        fs::create_dir_all(&mirror).unwrap();
        fs::write(mirror.join("SKILL.md"), b"pre-existing").unwrap();
        reconcile_legacy_seed(&config).await;
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let request = request("mirror-checkout");
        output::<skill::InstallBundled>(peer.call::<skill::InstallBundled>(&request.target).await);

        let result = peer.call::<skill::SyncWorktree>(&request).await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        assert_eq!(fs::read(mirror.join("SKILL.md")).unwrap(), b"pre-existing");
        assert!(!mirror.join(".cate-skill-mirror.json").exists());
        assert!(matches!(result, Reply::Ok(_)), "{result:?}");
    });
}

#[test]
#[ignore = "gap: skill-mirror-missing-source-returns-error"]
fn a_worktree_sync_without_source_ownership_is_a_quiet_noop() {
    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let linked = fixture.root().join("mirror-checkout");
        linked_checkout(workspace, &linked);
        reconcile_legacy_seed(&config).await;
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let result = peer
            .call::<skill::SyncWorktree>(&request("mirror-checkout"))
            .await;
        assert!(!workspace.join(".cate/skills.json").exists());
        assert!(!linked.join(".cate").exists());
        assert!(!linked.join(".codex").exists());
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            output::<skill::SyncWorktree>(result),
            skill::WorktreeSkillSync::Unchanged
        );
    });
}

#[test]
#[ignore = "gap: skill-mirror-ownership-is-visible-in-git"]
fn generated_worktree_mirror_ownership_is_ignored_by_git() {
    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &[("mirror", "v1\n")]);
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let linked = fixture.root().join("mirror-checkout");
        reconcile_legacy_seed(&config).await;
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let request = request("mirror-checkout");
        output::<skill::InstallBundled>(peer.call::<skill::InstallBundled>(&request.target).await);
        linked_checkout(workspace, &linked);
        output::<skill::SyncWorktree>(peer.call::<skill::SyncWorktree>(&request).await);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let marker = ".codex/skills/mirror/.cate-skill-mirror.json";
        assert!(linked.join(marker).is_file());
        assert!(!linked.join(".cate/skills.json").exists());
        let ignored = super::super::git_bytes(&linked, &["check-ignore", "--", marker]);
        assert_eq!(String::from_utf8_lossy(&ignored).trim(), marker);
    });
}

#[cfg(target_os = "macos")]
#[test]
fn a_refused_mirror_exchange_preserves_the_previous_tree_until_retry() {
    use std::{os::unix::fs::MetadataExt, path::PathBuf, process::Command};

    fn set_immutable(dir: &Path, enabled: bool) -> std::process::Output {
        Command::new("/usr/bin/chflags")
            .arg(if enabled { "uchg" } else { "nouchg" })
            .arg(dir)
            .output()
            .unwrap()
    }
    struct Immutable(PathBuf);
    impl Drop for Immutable {
        fn drop(&mut self) {
            let output = set_immutable(&self.0, false);
            assert!(output.status.success(), "{:?}", output.stderr);
        }
    }

    run(async {
        let (fixture, config) = config();
        let config = with_skills(&fixture, config, &[("mirror", "v1\n")]);
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let linked = fixture.root().join("mirror-checkout");
        reconcile_legacy_seed(&config).await;
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let request = request("mirror-checkout");
        output::<skill::InstallBundled>(peer.call::<skill::InstallBundled>(&request.target).await);
        linked_checkout(workspace, &linked);
        assert_eq!(
            output::<skill::SyncWorktree>(peer.call::<skill::SyncWorktree>(&request).await),
            skill::WorktreeSkillSync::Copied
        );
        let relative = Path::new(".codex/skills/mirror");
        let mirror = linked.join(relative);
        let entry = mirror.join("SKILL.md");
        let marker = mirror.join(".cate-skill-mirror.json");
        let previous = fs::read(&marker).unwrap();
        let inode = fs::metadata(&mirror).unwrap().ino();
        assert_eq!(fs::read(&entry).unwrap(), b"v1\n");
        fs::write(workspace.join(relative).join("SKILL.md"), b"v2\n").unwrap();

        // The existing mirror stays readable, and its parent still permits stages.
        // macOS denies atomic exchanges involving the immutable directory itself.
        let flag = set_immutable(&mirror, true);
        assert!(flag.status.success(), "{:?}", flag.stderr);
        let immutable = Immutable(mirror.clone());
        let failed = peer.call::<skill::SyncWorktree>(&request).await;
        rejected(failed, RpcErrorCode::Internal);
        assert_eq!(fs::metadata(&mirror).unwrap().ino(), inode);
        assert_eq!(fs::read(&entry).unwrap(), b"v1\n");
        assert_eq!(fs::read(&marker).unwrap(), previous);
        let entries = fs::read_dir(mirror.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(entries, [mirror.file_name().unwrap()]);

        drop(immutable);
        assert_eq!(
            output::<skill::SyncWorktree>(peer.call::<skill::SyncWorktree>(&request).await),
            skill::WorktreeSkillSync::Updated
        );
        assert_eq!(fs::read(&entry).unwrap(), b"v2\n");
        assert_ne!(fs::read(&marker).unwrap(), previous);
        assert_eq!(
            output::<skill::SyncWorktree>(peer.call::<skill::SyncWorktree>(&request).await),
            skill::WorktreeSkillSync::Unchanged
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: skill-mirror-self-checkout-rejected"]
fn mirroring_the_source_worktree_returns_unchanged_without_writing_a_mirror() {
    run(async {
        let (fixture, primary) = config();
        let root = primary.runtime.workspace();
        init_git(root);
        let source = fixture.root().join("s");
        let sibling = fixture.root().join("q");
        linked_checkout(root, &source);
        let config = EngineConfig::new(&source.join("."), &fixture.root().join("d")).unwrap();
        let config = with_skills(&fixture, config, &[("mirror", "original\n")]);
        reconcile_legacy_seed(&config).await;
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(69), false).await;
        let own = request("s");
        output::<skill::InstallBundled>(peer.call::<skill::InstallBundled>(&own.target).await);
        linked_checkout(root, &sibling);
        let relative = Path::new(".codex/skills/mirror");
        let source = source.join(relative);
        let marker = source.join(".cate-skill.json");
        let previous = fs::read(&marker).unwrap();
        assert_eq!(
            output::<skill::SyncWorktree>(peer.call::<skill::SyncWorktree>(&request("q")).await),
            skill::WorktreeSkillSync::Copied
        );
        assert_eq!(
            fs::read(sibling.join(relative).join("SKILL.md")).unwrap(),
            b"original\n"
        );

        let result = peer.call::<skill::SyncWorktree>(&own).await;
        assert_eq!(fs::read(source.join("SKILL.md")).unwrap(), b"original\n");
        assert_eq!(fs::read(&marker).unwrap(), previous);
        assert!(!source.join(".cate-skill-mirror.json").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            output::<skill::SyncWorktree>(result),
            skill::WorktreeSkillSync::Unchanged
        );
    });
}
