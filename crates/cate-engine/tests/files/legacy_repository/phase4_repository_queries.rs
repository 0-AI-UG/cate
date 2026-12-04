use super::*;
use serde_json::{Value, json};

#[test]
#[ignore = "gap: repository-all-ignored-query"]
fn scoped_git_ignore_query_distinguishes_ignored_and_mixed_path_batches() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let root = fixture.root().to_path_buf();
        fs::write(root.join(".gitignore"), "dist/\n").unwrap();
        assert_eq!(
            git_bytes(
                &root,
                &[
                    "check-ignore",
                    "--",
                    "dist/a.js",
                    "dist/b.js",
                    "src/main.ts"
                ],
            ),
            b"dist/a.js\ndist/b.js\n"
        );

        let cases = [
            (vec![root.join("dist/a.js"), root.join("dist/b.js")], true),
            (
                vec![root.join("dist/a.js"), root.join("src/main.ts")],
                false,
            ),
            (vec![root.join("src/main.ts")], false),
        ];
        let mut replies = Vec::new();
        for (paths, _) in &cases {
            replies.push(
                query(
                    &mut fixture.peer,
                    "vcs.allIgnored",
                    json!({ "cwd": root, "paths": paths }),
                )
                .await,
            );
        }
        fixture.stop().await;

        assert_eq!(
            replies,
            cases.map(|(_, ignored)| Reply::Ok(json!(ignored))),
            "all-ignored, mixed and unignored path batches must stay distinct"
        );
    });
}

#[test]
#[ignore = "gap: repository-scoped-named-remotes"]
fn scoped_git_remotes_publish_distinct_fetch_and_push_urls() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let root = fixture.root().to_path_buf();
        let fetch = "git@github.com:org/repo.git";
        let push = "https://github.com/org/fork.git";
        git(&root, &["remote", "add", "origin", fetch]);
        git(&root, &["remote", "set-url", "--push", "origin", push]);
        assert_eq!(
            git_bytes(&root, &["remote", "get-url", "origin"]),
            format!("{fetch}\n").as_bytes()
        );
        assert_eq!(
            git_bytes(&root, &["remote", "get-url", "--push", "origin"]),
            format!("{push}\n").as_bytes()
        );

        let reply = query(&mut fixture.peer, "vcs.remotes", json!({ "cwd": root })).await;
        fixture.stop().await;
        assert_eq!(
            reply,
            Reply::Ok(json!([{ "name": "origin", "fetchUrl": fetch, "pushUrl": push }])),
            "the scoped repository read should retain both configured URLs"
        );
    });
}

#[test]
#[ignore = "gap: repository-github-blob-url-is-unavailable"]
fn scoped_git_file_url_returns_none_without_a_github_origin() {
    run(async {
        let mut fixture = RepositoryFixture::start().await;
        let root = fixture.root().to_path_buf();
        let path = root.join("src dir/a#b.ts");
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();
        assert!(fixture.status().await.repository_present);

        let missing = query(&mut fixture.peer, "vcs.fileWebUrl", json!({ "path": path })).await;
        git(
            &root,
            &["remote", "add", "origin", "https://gitlab.com/org/repo.git"],
        );
        let non_github = query(&mut fixture.peer, "vcs.fileWebUrl", json!({ "path": path })).await;
        fixture.stop().await;

        assert_eq!(
            [missing, non_github],
            [Reply::Ok(Value::Null), Reply::Ok(Value::Null)]
        );
    });
}

#[test]
#[ignore = "gap: repository-github-blob-url-is-unavailable"]
fn scoped_git_file_url_returns_none_in_a_non_repository_workspace() {
    run(async {
        let (_files, config) = config();
        let path = config.runtime.workspace().join("x.ts");
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(99), false).await;
        let status = output::<repo::Status>(peer.call::<repo::Status>(&()).await);
        assert!(!status.repository_present);

        let reply = query(&mut peer, "vcs.fileWebUrl", json!({ "path": path })).await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(reply, Reply::Ok(Value::Null));
    });
}

async fn query(peer: &mut Peer, method: &str, params: Value) -> Reply {
    peer.next += 1;
    peer.write
        .enqueue(&Frame::Control(Message::Request {
            id: peer.next,
            method: method.into(),
            params,
        }))
        .unwrap();
    peer.write.flush().await.unwrap();
    let (id, reply) = peer.receive().await;
    assert_eq!(id, peer.next);
    reply
}
