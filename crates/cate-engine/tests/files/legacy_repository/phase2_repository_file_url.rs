use super::*;
use serde_json::json;

#[test]
#[ignore = "gap: repository-github-blob-url-is-unavailable"]
fn github_file_link_encodes_the_current_branch_and_each_path_segment() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let root = fixture.root();
        git(root, &["checkout", "-b", "feature/x"]);
        git(
            root,
            &["remote", "add", "origin", "git@github.com:org/repo.git"],
        );
        let relative = "src dir/a#b.ts";
        let path = root.join(relative);
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, "export const example = 1;\n").unwrap();
        assert_eq!(
            String::from_utf8(git_bytes(root, &["branch", "--show-current"]))
                .unwrap()
                .trim(),
            "feature/x"
        );
        assert_eq!(
            String::from_utf8(git_bytes(root, &["remote", "get-url", "origin"]))
                .unwrap()
                .trim(),
            "git@github.com:org/repo.git"
        );
        let status = fixture.status().await;
        assert!(status.repository_present && status.head.is_some());
        assert!(
            status
                .changes
                .iter()
                .any(|change| change.path == FilePath::Utf8(relative.into()))
        );

        fixture.peer.next += 1;
        fixture
            .peer
            .write
            .enqueue(&Frame::Control(Message::Request {
                id: fixture.peer.next,
                method: "vcs.fileWebUrl".into(),
                params: json!({"path": path}),
            }))
            .unwrap();
        fixture.peer.write.flush().await.unwrap();
        let (id, reply) = fixture.peer.receive().await;
        assert_eq!(id, fixture.peer.next);
        fixture.stop().await;
        assert_eq!(
            reply,
            Reply::Ok(
                json!({"url": "https://github.com/org/repo/blob/feature%2Fx/src%20dir/a%23b.ts"})
            ),
            "the admitted workspace Git owner must resolve the link without opening it"
        );
    });
}
