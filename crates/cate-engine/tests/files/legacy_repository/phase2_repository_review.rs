use super::*;
use std::os::unix::fs::PermissionsExt;

fn path(relative: &str) -> FilePath {
    FilePath::Utf8(relative.into())
}

fn commit_fixture(root: &Path) {
    git(root, &["add", "--all"]);
    git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            "tracked review files",
        ],
    );
}

#[test]
fn scoped_review_omits_large_patch_data_and_refuses_a_stale_commit_ref() {
    use std::fmt::Write as _;

    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let file = fixture.root().join("tracked.txt");
        fs::write(&file, "base\n").unwrap();
        commit_fixture(fixture.root());

        let mut large = String::new();
        for line in 0..20_100 {
            writeln!(large, "line {line}").unwrap();
        }
        fs::write(&file, large).unwrap();
        let selected = output::<repo::Diff>(
            fixture
                .peer
                .call::<repo::Diff>(&repo::DiffRequest {
                    comparison: repo::Comparison::Working,
                    path: path("tracked.txt"),
                    previous_path: None,
                })
                .await,
        );
        let stale = fixture
            .peer
            .call::<repo::ChangedFiles>(&repo::Comparison::Commit {
                id: "missing-ref".into(),
            })
            .await;
        fixture.stop().await;

        assert_eq!(selected.new, repo::DiffSide::TooLarge);
        assert_eq!(selected.hunks, None);
        let Reply::Error(error) = stale else {
            panic!("a stale commit ref must fail at the comparison boundary: {stale:?}");
        };
        assert_eq!(error.code, cate_protocol::RpcErrorCode::InvalidRequest);
    });
}

#[test]
#[ignore = "gap: repository-review-binary-patch-bytes"]
fn native_review_returns_exact_text_sides_and_the_binary_patch() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        fs::write(fixture.root().join("tracked.txt"), "base\n").unwrap();
        commit_fixture(fixture.root());
        fs::write(fixture.root().join("tracked.txt"), "changed\n").unwrap();
        let compare = |comparison, relative: &str| repo::DiffRequest {
            comparison,
            path: path(relative),
            previous_path: None,
        };
        let difference = ok::<repo::Diff>(
            &mut fixture.peer,
            &compare(repo::Comparison::Working, "tracked.txt"),
        )
        .await;
        assert_eq!(
            difference.old,
            repo::DiffSide::Text {
                text: "base\n".into()
            }
        );
        assert_eq!(
            difference.new,
            repo::DiffSide::Text {
                text: "changed\n".into()
            }
        );
        assert!(!difference.hunks.unwrap().is_empty());

        fs::write(fixture.root().join("binary.dat"), [0, 1, 2, 3]).unwrap();
        git(fixture.root(), &["add", "binary.dat"]);
        let expected = String::from_utf8(git_bytes(
            fixture.root(),
            &["diff", "--cached", "--binary", "--", "binary.dat"],
        ))
        .unwrap();
        assert!(expected.contains("GIT binary patch"));
        let Reply::Ok(actual) = fixture
            .peer
            .call::<repo::Diff>(&compare(repo::Comparison::Staged, "binary.dat"))
            .await
        else {
            panic!("native selected binary diff must be admitted");
        };
        let descriptor = repo::Diff::decode_output(actual.clone()).unwrap();
        assert_eq!(descriptor.old, repo::DiffSide::Missing);
        assert_eq!(descriptor.new, repo::DiffSide::Binary);
        assert_eq!(descriptor.hunks, None);
        fixture.stop().await;
        assert_eq!(
            actual["patch"].as_str(),
            Some(expected.as_str()),
            "the selected binary comparison does not expose its original Git patch"
        );
    });
}

#[test]
#[ignore = "gap: repository-review-rename-mode-metadata"]
fn staged_native_rename_review_preserves_executable_mode_and_rename_metadata() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let original = fixture.root().join("old.txt");
        fs::write(&original, b"unchanged rename contents\n").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o644)).unwrap();
        commit_fixture(fixture.root());
        let renamed = fixture.root().join("new.txt");
        fs::rename(original, &renamed).unwrap();
        fs::set_permissions(&renamed, fs::Permissions::from_mode(0o755)).unwrap();
        git(fixture.root(), &["add", "-A"]);
        let patch = String::from_utf8(git_bytes(
            fixture.root(),
            &["diff", "--cached", "--find-renames"],
        ))
        .unwrap();
        let expected: Vec<_> = patch
            .lines()
            .filter(|line| {
                [
                    "similarity index ",
                    "rename from ",
                    "rename to ",
                    "old mode ",
                    "new mode ",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix))
            })
            .collect();
        assert_eq!(
            expected.len(),
            5,
            "Git fixture must actually have all five metadata lines: {patch}"
        );
        let changed = ok::<repo::ChangedFiles>(&mut fixture.peer, &repo::Comparison::Staged).await;
        let [row] = changed.files.as_slice() else {
            panic!("native status must retain the exact staged rename: {changed:?}");
        };
        assert_eq!(row.kind, repo::ChangeKind::Renamed);
        assert_eq!(row.path, path("new.txt"));
        assert_eq!(row.previous_path, Some(path("old.txt")));
        let request = repo::DiffRequest {
            comparison: repo::Comparison::Staged,
            path: row.path.clone(),
            previous_path: row.previous_path.clone(),
        };
        let Reply::Ok(raw) = fixture.peer.call::<repo::Diff>(&request).await else {
            panic!("native status must allow the corresponding selected comparison");
        };
        let selected = repo::Diff::decode_output(raw.clone()).unwrap();
        assert_eq!(selected.old, selected.new);
        fixture.stop().await;
        let metadata: Vec<_> = raw["metadata"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(
            metadata, expected,
            "native review does not emit the rename and mode metadata"
        );
    });
}

#[test]
#[ignore = "gap: repository-review-explicit-complete-patch"]
fn a_requested_patch_export_contains_both_tracked_and_untracked_changes() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        fs::write(fixture.root().join("tracked.txt"), "base\n").unwrap();
        commit_fixture(fixture.root());
        fs::write(fixture.root().join("tracked.txt"), "changed\n").unwrap();
        fs::write(fixture.root().join("new.txt"), "new\n").unwrap();
        for (name, expected) in [("tracked.txt", "changed\n"), ("new.txt", "new\n")] {
            let difference = ok::<repo::Diff>(
                &mut fixture.peer,
                &repo::DiffRequest {
                    comparison: repo::Comparison::Working,
                    path: path(name),
                    previous_path: None,
                },
            )
            .await;
            assert_eq!(
                difference.new,
                repo::DiffSide::Text {
                    text: expected.to_owned()
                }
            );
        }
        fixture.peer.next += 1;
        let id = fixture.peer.next;
        let params = serde_json::json!({"cwd": fixture.root(), "spec": {"kind": "uncommitted"}});
        fixture
            .peer
            .write
            .enqueue(&Frame::Control(Message::Request {
                id,
                method: "vcs.applyCommand".into(),
                params,
            }))
            .unwrap();
        fixture.peer.write.flush().await.unwrap();
        let (responded, reply) = fixture.peer.receive().await;
        assert_eq!(responded, id);
        assert_eq!(
            fs::read_to_string(fixture.root().join("tracked.txt")).unwrap(),
            "changed\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.root().join("new.txt")).unwrap(),
            "new\n"
        );
        fixture.stop().await;
        let Reply::Ok(command) = reply else {
            panic!("explicit patch export was refused after both native diffs passed: {reply:?}");
        };
        let command = command.as_str().unwrap();
        for part in ["git -C", "apply <<", "+changed", "+new"] {
            assert!(
                command.contains(part),
                "requested patch export omits {part}: {command}"
            );
        }
    });
}
