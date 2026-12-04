use super::*;
use serde_json::json;
use std::path::PathBuf;

#[test]
#[ignore = "gap: repository-bounded-descendant-discovery"]
fn repository_discovery_prefers_the_root_checkout_to_its_children() {
    check_discovery(&[".", "nested"], &[], &[(None, &["."])]);
}

#[test]
#[ignore = "gap: repository-bounded-descendant-discovery"]
fn repository_discovery_finds_only_immediate_checkouts_in_a_mixed_workspace() {
    check_discovery(
        &["frontend", "backend"],
        &["docs"],
        &[(None, &["backend", "frontend"])],
    );
}

#[test]
#[ignore = "gap: repository-bounded-descendant-discovery"]
fn repository_discovery_does_not_descend_into_a_checkout_it_found() {
    check_discovery(
        &["frontend", "frontend/vendor"],
        &[],
        &[(None, &["frontend"]), (Some(2), &["frontend"])],
    );
}

#[test]
#[ignore = "gap: repository-bounded-descendant-discovery"]
fn repository_discovery_skips_dependency_and_hidden_directories() {
    check_discovery(
        &["node_modules/somepkg", ".cache/thing"],
        &[],
        &[(None, &[]), (Some(2), &[])],
    );
}

#[test]
#[ignore = "gap: repository-bounded-descendant-discovery"]
fn repository_discovery_returns_an_empty_result_without_checkouts() {
    check_discovery(&[], &["docs", "assets"], &[(None, &[])]);
}

#[test]
#[ignore = "gap: repository-bounded-descendant-discovery"]
fn repository_discovery_respects_the_requested_depth() {
    check_discovery(
        &["group/app"],
        &[],
        &[(Some(1), &[]), (Some(2), &["group/app"])],
    );
}

fn check_discovery(repositories: &[&str], directories: &[&str], cases: &[(Option<u32>, &[&str])]) {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        for folder in directories {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for repository in repositories {
            let path = root.join(repository);
            fs::create_dir_all(&path).unwrap();
            git(&path, &["init", "-b", "main"]);
            let checkout = git_bytes(&path, &["rev-parse", "--show-toplevel"]);
            assert_eq!(Path::new(String::from_utf8_lossy(&checkout).trim()), path);
        }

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
        assert_eq!(status.repository_present, repositories.contains(&"."));

        let mut results = Vec::new();
        for (depth, expected) in cases {
            let params = match depth {
                Some(max_depth) => json!({ "dir": root, "maxDepth": max_depth }),
                None => json!({ "dir": root }),
            };
            peer.next += 1;
            peer.write
                .enqueue(&Frame::Control(Message::Request {
                    id: peer.next,
                    method: "vcs.findRepos".into(),
                    params,
                }))
                .unwrap();
            peer.write.flush().await.unwrap();
            let (id, reply) = peer.receive().await;
            assert_eq!(id, peer.next);
            results.push((depth, expected, reply));
        }
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let mut mismatches = Vec::new();
        for (depth, expected, reply) in results {
            match reply {
                Reply::Ok(value) => {
                    let mut paths: Vec<PathBuf> = serde_json::from_value(value).unwrap();
                    paths.sort_unstable();
                    let expected: Vec<_> = expected.iter().map(|entry| root.join(entry)).collect();
                    if paths != expected {
                        mismatches.push(format!(
                            "depth {depth:?}: expected {expected:?}, found {paths:?}"
                        ));
                    }
                }
                Reply::Error(error) => {
                    mismatches.push(format!("depth {depth:?}: {error:?}"));
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "the admitted runtime must discover Git checkouts inside its workspace: {}",
            mismatches.join("; ")
        );
    });
}
