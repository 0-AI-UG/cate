#![cfg(unix)]
// Native transport contract fixtures, not substitutes for engine persistence,
// resource admission or native window coverage.
use cate_client::DocumentConnectionState as State;
use cate_desktop::{
    DocumentTransportError, DocumentTransportProgress as Progress, LocalDocumentSession,
};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::*;
use cate_protocol::{
    BulkDescriptor, BulkHandle, BulkTicket, ClientDeclaration, DocumentAck, DocumentEvent,
    DocumentFeedItem, DocumentPollReply, DocumentRpcResult, DocumentSnapshot, DocumentSubscribed,
    Message, Reply, VersionInfo, document_rpc as rpc,
};
use cate_test_support::{FixtureProcess, TestRun};
use cate_transport::{
    BulkChannel, BulkTransferLimits, Frame, FrameReader, FrameWriter, LocalListener,
    NegotiatedConnection,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, pending},
    io,
    path::Path,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::oneshot,
    time::{Instant, timeout},
};
fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), test)
                .await
                .expect("native client deadline");
        });
}
fn socket_fixture() -> (TestRun, LocalListener) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let listener = LocalListener::bind(&fixture.root().join("client.sock")).unwrap();
    (fixture, listener)
}
fn declaration() -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![3],
        name: "native client fixture".into(),
        features: vec![],
    }
}
fn session() -> LocalDocumentSession {
    LocalDocumentSession::new(ClientId::new("client").unwrap())
}

async fn start_workspace_fixture(root: &Path) -> (WorkspacePaths, FixtureProcess) {
    let project = root.join("p");
    std::fs::create_dir(&project).unwrap();
    let data = root.join("d");
    let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
    let runtime = serve_workspace_fixture(root, &paths).await;
    (paths, runtime)
}

#[test]
fn browser_connector_relays_an_authenticated_page_dial_through_the_workspace() {
    use cate_desktop::{LocalReconnectSession, PageConnector};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, _runtime) = start_workspace_fixture(fixture.root()).await;
        let mut workspace = LocalReconnectSession::new(session(), paths.socket(), declaration());
        timeout(Duration::from_secs(5), async {
            while workspace.session().core().state() != State::Live {
                workspace.step().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("workspace failed to go live: {:?}", workspace.failure()));
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = target.local_addr().unwrap().port();
        let request = b"GET /frame HTTP/1.1\r\nHost: preview.localhost\r\n\r\n";
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npage";
        let origin = tokio::spawn(async move {
            let (mut socket, _) = target.accept().await.unwrap();
            let mut received = [0; 128];
            socket
                .read_exact(&mut received[..request.len()])
                .await
                .unwrap();
            assert_eq!(&received[..request.len()], request);
            socket.write_all(response).await.unwrap();
            assert_eq!(socket.read(&mut received).await.unwrap(), 0);
        });

        let token = [0x4d; 32];
        let mut connector = PageConnector::bind("127.0.0.1:0".parse().unwrap(), token)
            .await
            .unwrap();
        let mut renderer = TcpStream::connect(connector.endpoint()).await.unwrap();
        let host = b"preview.localhost";
        let [high, low] = port.to_be_bytes();
        renderer.write_all(&token).await.unwrap();
        renderer
            .write_all(&[b'C', b'B', b'P', b'1', 1, high, low, host.len() as u8])
            .await
            .unwrap();
        renderer.write_all(host).await.unwrap();
        let dial = timeout(Duration::from_secs(3), connector.next_request())
            .await
            .expect("read browser dial")
            .unwrap();
        assert_eq!(dial.port().get(), port);
        workspace.authorize_browser_loopback(dial).await;
        assert_eq!(renderer.read_u8().await.unwrap(), 0);
        renderer.write_all(request).await.unwrap();
        let mut received = [0; 128];
        timeout(
            Duration::from_secs(3),
            renderer.read_exact(&mut received[..response.len()]),
        )
        .await
        .expect("relay HTTP response")
        .unwrap();
        assert_eq!(&received[..response.len()], response);

        drop(connector);
        assert_eq!(renderer.read(&mut received).await.unwrap(), 0);
        timeout(Duration::from_secs(3), origin)
            .await
            .expect("retire the origin socket")
            .unwrap();
        assert_eq!(workspace.session().core().state(), State::Live);
    });
}

async fn serve_workspace_fixture(root: &Path, paths: &WorkspacePaths) -> FixtureProcess {
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("use cargo xtask test");
    let mut runtime = FixtureProcess::spawn(
        std::process::Command::new(engine)
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .current_dir(root),
    )
    .unwrap();
    assert_eq!(
        runtime.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );
    runtime
}

async fn stop_workspace_fixture(mut runtime: FixtureProcess) {
    use rustix::process::{Pid, Signal, kill_process};
    let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(runtime.wait().await.unwrap().success());
}

#[test]
fn desktop_scrollback_setting_is_shared_through_the_workspace_settings_service() {
    use cate_client::TrustState;
    use cate_desktop::LocalReconnectSession;
    use cate_protocol::runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsFeed};
    use serde_json::{Value, json};

    async fn connect(
        paths: &WorkspacePaths,
        name: &str,
        key: u8,
        grant_trust: bool,
    ) -> LocalReconnectSession {
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new(name).unwrap()),
            paths.socket(),
            ClientDeclaration {
                public_key: vec![key],
                ..declaration()
            },
        );
        client.enable_trust().unwrap();
        if grant_trust {
            while client.session().core().state() != State::Live
                || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
            {
                client.step().await.unwrap();
            }
            client.decide_trust(true).unwrap();
        }
        while !client.session().workspace_ready() {
            client.step().await.unwrap();
        }
        client
    }

    async fn reply(client: &mut LocalReconnectSession) -> WorkspaceSettingsFeed {
        loop {
            if let Some((reply, _)) = client.take_workspace_settings_reply() {
                return reply.unwrap();
            }
            client.step().await.unwrap();
        }
    }

    async fn scrollback(client: &mut LocalReconnectSession) -> Value {
        assert!(client.observe_workspace_settings(None));
        let WorkspaceSettingsFeed::Snapshot { values, .. } = reply(client).await else {
            panic!("a fresh observation answers with a snapshot")
        };
        values["terminalScrollback"].clone()
    }

    async fn set_scrollback(client: &mut LocalReconnectSession, lines: Value) {
        assert!(client.set_workspace_setting(&WorkspaceSettingChange {
            key: "terminalScrollback".into(),
            value: lines.clone(),
        }));
        let WorkspaceSettingsFeed::Change { patch, .. } = reply(client).await else {
            panic!("an edit answers with its change")
        };
        assert_eq!(patch["terminalScrollback"], lines);
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let mut left = connect(&paths, "scrollback-left", 3, true).await;
        let mut right = connect(&paths, "scrollback-right", 4, false).await;
        // The catalog default before anyone edits it.
        assert_eq!(scrollback(&mut left).await, json!(2000));
        assert_eq!(scrollback(&mut right).await, json!(2000));
        set_scrollback(&mut left, json!(500)).await;
        assert_eq!(scrollback(&mut right).await, json!(500));
        set_scrollback(&mut right, json!(700)).await;
        assert_eq!(scrollback(&mut left).await, json!(700));
        // Out of the catalog's bounds: refused, the stored value stays.
        assert!(right.set_workspace_setting(&WorkspaceSettingChange {
            key: "terminalScrollback".into(),
            value: json!(50),
        }));
        loop {
            if let Some((reply, _)) = right.take_workspace_settings_reply() {
                assert!(reply.is_err());
                break;
            }
            right.step().await.unwrap();
        }
        assert_eq!(scrollback(&mut left).await, json!(700));
        left.stop();
        right.stop();
        stop_workspace_fixture(runtime).await;

        let runtime = serve_workspace_fixture(fixture.root(), &paths).await;
        let mut left = connect(&paths, "scrollback-left", 3, false).await;
        assert_eq!(scrollback(&mut left).await, json!(700));
        left.stop();
        stop_workspace_fixture(runtime).await;
    }));
}

fn repository_git(root: &Path, args: &[&str]) -> Vec<u8> {
    let result = std::process::Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn repository_commit(root: &Path, title: &str) {
    repository_git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-m",
            title,
        ],
    );
}

async fn trusted_repository_session(paths: &WorkspacePaths) -> cate_desktop::LocalReconnectSession {
    use cate_client::TrustState;
    let mut client =
        cate_desktop::LocalReconnectSession::new(session(), paths.socket(), declaration());
    client.enable_trust().unwrap();
    while client.session().core().state() != State::Live
        || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
    {
        client.step().await.unwrap();
    }
    client.decide_trust(true).unwrap();
    while !client.session().workspace_ready() {
        client.step().await.unwrap();
    }
    client
}

#[test]
fn desktop_combined_review_reads_both_patches_and_applies_each_exact_plan() {
    use cate_protocol::{file_rpc::FilePath, repository_rpc as repo};

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let root = paths.workspace();
        let note = root.join("note");
        repository_git(root, &["init", "-b", "main"]);
        std::fs::write(&note, "base\n").unwrap();
        repository_git(root, &["add", "--", "note"]);
        repository_commit(root, "base");
        let mut client = trusted_repository_session(&paths).await;
        let path = FilePath::Utf8("note".into());
        let inventory = repo::CombinedStatusRequest {
            checkout: None,
            ignore_whitespace: false,
            after: None,
        };
        let text = |value: &str| repo::DiffSide::Text { text: value.into() };

        for action in [repo::IndexEdit::Stage, repo::IndexEdit::Unstage] {
            std::fs::write(&note, "staged\n").unwrap();
            repository_git(root, &["add", "--", "note"]);
            std::fs::write(&note, "base\n").unwrap();
            let status = client.repository_combined_status(&inventory).await.unwrap();
            assert!(status.valid());
            let [row] = status.rows.as_slice() else {
                panic!("expected one partially staged row");
            };
            assert_eq!(row.index_path, path);
            assert!(row.staged.is_some() && row.working.is_some());
            assert_eq!(
                row.net,
                Some(repo::DiffLineCounts {
                    additions: 0,
                    deletions: 0
                })
            );
            let request = repo::CombinedDiffRequest {
                checkout: None,
                staged: row.staged.clone(),
                working: row.working.clone(),
            };
            let diff = client.repository_combined_diff(&request).await.unwrap();
            assert!(diff.valid_for(&request));
            let staged = diff.staged.unwrap();
            let working = diff.working.unwrap();
            assert_eq!(
                (&staged.old, &staged.new),
                (&text("base\n"), &text("staged\n"))
            );
            assert_eq!(
                (&working.old, &working.new),
                (&text("staged\n"), &text("base\n"))
            );
            assert_eq!(
                diff.net,
                Some(repo::DiffLineCounts {
                    additions: 0,
                    deletions: 0
                })
            );
            let mut chosen = None;
            for (edit, expected) in [
                (repo::IndexEdit::Stage, &working),
                (repo::IndexEdit::Unstage, &staged),
            ] {
                let request = repo::IndexEditRequest {
                    checkout: None,
                    path: path.clone(),
                    previous_path: None,
                    edit,
                };
                let plan = client
                    .repository_prepare_index_edit(&request)
                    .await
                    .unwrap();
                assert_eq!(&plan.diff, expected);
                assert_eq!(plan.request, request);
                if edit == action {
                    chosen = Some(plan);
                }
            }
            client
                .repository_apply_index_edit(&chosen.unwrap())
                .await
                .unwrap();
            assert_eq!(repository_git(root, &["show", ":note"]), b"base\n");
            assert_eq!(std::fs::read(&note).unwrap(), b"base\n");
            assert!(
                client
                    .repository_combined_status(&inventory)
                    .await
                    .unwrap()
                    .rows
                    .is_empty()
            );
        }
        client.stop();
        stop_workspace_fixture(runtime).await;
    });
}

#[test]
fn desktop_discard_retains_staged_bytes_and_refuses_the_old_observation() {
    use cate_client::DocumentConnectionIssue;
    use cate_protocol::{RpcErrorCode, file_rpc::FilePath, repository_rpc as repo};

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let root = paths.workspace();
        let note = root.join("note.txt");
        let index = root.join(".git/index");
        repository_git(root, &["init", "-b", "main"]);
        std::fs::write(&note, "base\n").unwrap();
        repository_git(root, &["add", "--", "note.txt"]);
        repository_commit(root, "base");
        std::fs::write(&note, "staged\n").unwrap();
        repository_git(root, &["add", "--", "note.txt"]);
        let before_index = std::fs::read(&index).unwrap();
        std::fs::write(&note, "working\n").unwrap();

        let mut client = trusted_repository_session(&paths).await;
        let request = repo::DiscardRequest {
            checkout: None,
            path: FilePath::Utf8("note.txt".into()),
        };
        let stale = client.repository_prepare_discard(&request).await.unwrap();
        assert_eq!(stale.request, request);
        assert_eq!(std::fs::read(&note).unwrap(), b"working\n");
        std::fs::write(&note, "later\n").unwrap();
        assert!(matches!(
            client.repository_apply_discard(&stale).await,
            Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
                if error.code == RpcErrorCode::Conflict
        ));
        assert_eq!(std::fs::read(&note).unwrap(), b"later\n");

        let plan = client.repository_prepare_discard(&request).await.unwrap();
        assert_eq!(
            plan.diff.old,
            repo::DiffSide::Text {
                text: "staged\n".into()
            }
        );
        assert_eq!(
            plan.diff.new,
            repo::DiffSide::Text {
                text: "later\n".into()
            }
        );
        client.repository_apply_discard(&plan).await.unwrap();
        assert_eq!(std::fs::read(&note).unwrap(), b"staged\n");
        assert_eq!(std::fs::read(&index).unwrap(), before_index);
        let status = client.repository_status().await.unwrap();
        assert_eq!(status.changes.len(), 1);
        assert_eq!(status.changes[0].area, repo::ChangeArea::Staged);
        assert_eq!(status.changes[0].path, request.path);

        std::fs::remove_file(&note).unwrap();
        let restore = client.repository_prepare_discard(&request).await.unwrap();
        assert_eq!(
            restore.diff.old,
            repo::DiffSide::Text {
                text: "staged\n".into()
            }
        );
        assert_eq!(restore.diff.new, repo::DiffSide::Missing);
        assert!(!note.exists());
        std::fs::write(&note, "recreated independently\n").unwrap();
        assert!(matches!(
            client.repository_apply_discard(&restore).await,
            Err(DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)))
                if error.code == RpcErrorCode::Conflict
        ));
        assert_eq!(std::fs::read(&note).unwrap(), b"recreated independently\n");

        std::fs::remove_file(&note).unwrap();
        let restore = client.repository_prepare_discard(&request).await.unwrap();
        client.repository_apply_discard(&restore).await.unwrap();
        assert_eq!(std::fs::read(&note).unwrap(), b"staged\n");
        assert_eq!(std::fs::read(&index).unwrap(), before_index);

        client.stop();
        stop_workspace_fixture(runtime).await;
    });
}

#[test]
fn desktop_review_reads_and_watches_the_selected_linked_checkout() {
    use cate_client::RepositoryReview;
    use cate_protocol::{file_rpc::FilePath, repository_rpc as repo};

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let root = paths.workspace();
        let linked = fixture.root().join("topic");
        repository_git(root, &["init", "-b", "main"]);
        std::fs::write(root.join("note"), "base\n").unwrap();
        repository_git(root, &["add", "--", "note"]);
        repository_commit(root, "base");
        repository_git(
            root,
            &["worktree", "add", "-b", "topic", linked.to_str().unwrap()],
        );
        std::fs::write(root.join("note"), "primary\n").unwrap();
        std::fs::write(linked.join("note"), "linked\n").unwrap();

        let mut client = trusted_repository_session(&paths).await;
        let mut inventory = client.repository_worktrees().await.unwrap();
        let observed = inventory.linked.remove(0);
        let checkout = repo::WorktreeRepositorySelection {
            registration: observed.registration,
            observation: observed.observation.unwrap(),
        };
        client
            .repository_adopt_worktree(&repo::AdoptWorktreeRequest {
                registration: checkout.registration.clone(),
                observation: checkout.observation.clone(),
            })
            .await
            .unwrap();
        let initial = client
            .watch_worktree_repository(&repo::WorktreeWatchRequest {
                checkout: checkout.clone(),
                after: None,
            })
            .await
            .unwrap();
        let repo::WorktreeWatchResult::Changed { cursor, .. } = initial else {
            panic!("initial linked status")
        };

        let mut review = RepositoryReview::default();
        assert!(review.set_comparison(repo::Comparison::Working));
        assert!(
            client
                .step_worktree_review(&mut review, &checkout)
                .await
                .unwrap()
        );
        let note = FilePath::Utf8("note".into());
        assert_eq!(review.files()[0].path, note);
        assert!(review.expand(&note));
        assert!(
            client
                .step_worktree_review(&mut review, &checkout)
                .await
                .unwrap()
        );
        assert_eq!(
            review.diff(&note).unwrap().new,
            repo::DiffSide::Text {
                text: "linked\n".into()
            }
        );

        std::fs::write(linked.join("note"), "second\n").unwrap();
        let changed = client
            .watch_worktree_repository(&repo::WorktreeWatchRequest {
                checkout: checkout.clone(),
                after: Some(cursor.clone()),
            })
            .await
            .unwrap();
        let repo::WorktreeWatchResult::Changed { cursor: next, .. } = changed else {
            panic!("linked content update")
        };
        assert_eq!(next.status, cursor.status);
        assert_ne!(next.content, cursor.content);
        assert!(review.invalidate_working_comparison(false));
        assert!(
            client
                .step_worktree_review(&mut review, &checkout)
                .await
                .unwrap()
        );
        assert_eq!(
            review.diff(&note).unwrap().new,
            repo::DiffSide::Text {
                text: "second\n".into()
            }
        );

        std::fs::write(linked.join("note"), "base  \n").unwrap();
        let mut primary_filtered = RepositoryReview::default();
        assert!(primary_filtered.set_comparison(repo::Comparison::Working));
        assert!(
            client
                .step_filtered_repository_review(&mut primary_filtered, None)
                .await
                .unwrap()
        );
        assert_eq!(primary_filtered.files()[0].path, note);

        let mut linked_filtered = RepositoryReview::default();
        assert!(linked_filtered.set_comparison(repo::Comparison::Working));
        assert!(
            client
                .step_filtered_repository_review(&mut linked_filtered, Some(&checkout))
                .await
                .unwrap()
        );
        assert!(linked_filtered.inventory_ready());
        assert!(linked_filtered.files().is_empty());

        repository_git(&linked, &["add", "--", "note"]);
        repository_commit(&linked, "Linked spacing");
        let added = FilePath::Utf8("unique".into());
        std::fs::write(linked.join("unique"), "linked committed text\n").unwrap();
        repository_git(&linked, &["add", "--", "unique"]);
        repository_commit(&linked, "Linked content");
        let history_request = repo::HistoryRequest {
            limit: 1,
            cursor: None,
        };
        let primary = client.repository_history(&history_request).await.unwrap();
        assert_eq!(primary.commits[0].title, "base");
        let mut linked_request = repo::WorktreeHistoryRequest {
            checkout: checkout.clone(),
            history: history_request,
        };
        let first = client
            .repository_worktree_history(&linked_request)
            .await
            .unwrap();
        assert_ne!(first.head, primary.head);
        assert_eq!(first.commits[0].title, "Linked content");
        linked_request.history.cursor = first.next.clone();
        assert!(linked_request.history.cursor.is_some());
        let second = client
            .repository_worktree_history(&linked_request)
            .await
            .unwrap();
        assert_eq!(second.commits[0].title, "Linked spacing");

        let mut commit_review = RepositoryReview::default();
        assert!(commit_review.set_comparison(repo::Comparison::Commit {
            id: first.commits[0].hash.clone(),
        }));
        assert!(
            client
                .step_worktree_review(&mut commit_review, &checkout)
                .await
                .unwrap()
        );
        assert_eq!(commit_review.files()[0].path, added);
        assert!(commit_review.expand(&added));
        assert!(
            client
                .step_worktree_review(&mut commit_review, &checkout)
                .await
                .unwrap()
        );
        let diff = commit_review.diff(&added).unwrap();
        assert_eq!(diff.old, repo::DiffSide::Missing);
        assert_eq!(
            diff.new,
            repo::DiffSide::Text {
                text: "linked committed text\n".into()
            }
        );

        let spacing = repo::Comparison::Commit {
            id: second.commits[0].hash.clone(),
        };
        assert!(commit_review.set_comparison(spacing.clone()));
        assert!(
            client
                .step_worktree_review(&mut commit_review, &checkout)
                .await
                .unwrap()
        );
        assert_eq!(commit_review.files()[0].path, note);
        let mut filtered = RepositoryReview::default();
        assert!(filtered.set_comparison(spacing));
        assert!(
            client
                .step_filtered_repository_review(&mut filtered, Some(&checkout))
                .await
                .unwrap()
        );
        assert!(filtered.inventory_ready() && filtered.files().is_empty());

        std::fs::write(root.join("note"), "base\t\n").unwrap();
        std::fs::write(root.join("primary-only"), "primary committed text\n").unwrap();
        repository_git(root, &["add", "--", "note", "primary-only"]);
        repository_commit(root, "Primary branch tip");
        let branches = client
            .repository_worktree_branches(&checkout)
            .await
            .unwrap();
        assert_eq!(
            branches.current,
            Some(FilePath::Utf8("refs/heads/topic".into()))
        );
        assert_eq!(branches.head, first.head);
        let main = branches
            .branches
            .iter()
            .find(|branch| branch.name == FilePath::Utf8("refs/heads/main".into()))
            .unwrap();
        let request = repo::WorktreeBranchComparisonRequest {
            checkout: checkout.clone(),
            comparison: repo::BranchComparisonRequest {
                base: branches.head.unwrap(),
                target: main.commit.clone(),
            },
        };
        let branch = client
            .repository_worktree_branch_comparison(&request)
            .await
            .unwrap();
        assert_eq!(Some(branch.old.clone()), primary.head);
        assert_eq!(branch.new, main.commit);
        let comparison = repo::Comparison::Commits {
            old: branch.old,
            new: branch.new,
        };
        assert!(commit_review.set_comparison(comparison.clone()));
        assert!(
            client
                .step_worktree_review(&mut commit_review, &checkout)
                .await
                .unwrap()
        );
        assert_eq!(commit_review.files().len(), 2);
        assert!(commit_review.files().iter().any(|file| file.path == note));
        let primary_only = FilePath::Utf8("primary-only".into());
        let mut branch_review = RepositoryReview::default();
        assert!(branch_review.set_comparison(comparison));
        assert!(
            client
                .step_filtered_repository_review(&mut branch_review, Some(&checkout))
                .await
                .unwrap()
        );
        assert_eq!(branch_review.files().len(), 1);
        assert_eq!(branch_review.files()[0].path, primary_only);
        assert!(branch_review.expand(&primary_only));
        assert!(
            client
                .step_filtered_repository_review(&mut branch_review, Some(&checkout))
                .await
                .unwrap()
        );
        let diff = branch_review.diff(&primary_only).unwrap();
        assert_eq!(diff.old, repo::DiffSide::Missing);
        assert_eq!(
            diff.new,
            repo::DiffSide::Text {
                text: "primary committed text\n".into()
            }
        );

        repository_commit(&linked, "Advances linked HEAD");
        assert!(matches!(
            client.repository_worktree_history(&linked_request).await,
            Err(DocumentTransportError::Controller(cate_client::DocumentConnectionIssue::Remote(error)))
                if error.code == cate_protocol::RpcErrorCode::Conflict
        ));
        linked_request.history.cursor = None;
        let observation = &mut linked_request.checkout.observation;
        let replacement = if observation.starts_with('0') {
            "1"
        } else {
            "0"
        };
        observation.replace_range(..1, replacement);
        assert!(
            client
                .repository_worktree_branches(&linked_request.checkout)
                .await
                .is_err()
        );
        let mut stale_branch = request;
        stale_branch.checkout = linked_request.checkout.clone();
        assert!(
            client
                .repository_worktree_branch_comparison(&stale_branch)
                .await
                .is_err()
        );
        assert!(
            client
                .repository_worktree_history(&linked_request)
                .await
                .is_err()
        );

        drop(client);
        stop_workspace_fixture(runtime).await;
    });
}

#[test]
fn real_workspace_editor_observers_converge_and_disconnect_independently() {
    use cate_client::{EditorCommand, EditorFailure, EditorValue, EditorWatchUpdate};
    use cate_protocol::{
        RpcErrorCode,
        file_rpc::{FilePath, text},
    };

    async fn command(client: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
        loop {
            client
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap();
            let result = loop {
                if let Some(result) = client.take_editor_result(cate_desktop::FilesView::new(1)) {
                    break result;
                }
                client.step().await.unwrap();
            };
            match result.outcome {
                Ok(value) => return value,
                Err(EditorFailure::Remote(error))
                    if error.code == RpcErrorCode::Conflict
                        && error.message == "text owner busy" =>
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(error) => panic!("editor command failed: {error:?}"),
            }
        }
    }

    async fn watch_head(client: &mut LocalDocumentSession) -> text::Head {
        loop {
            if let Some(update) = client.take_editor_update(cate_desktop::FilesView::new(1)) {
                let EditorWatchUpdate::Head(head) = update else {
                    panic!("editor watch ended before observing the edit");
                };
                return *head;
            }
            client.step().await.unwrap();
        }
    }

    fn append(head: &text::Head, insert: &str) -> EditorCommand {
        EditorCommand::Edit(text::Edit {
            buffer: head.buffer,
            edit: TextEdit {
                expected: head.version.clone(),
                start: head.bytes,
                delete_bytes: 0,
                insert: insert.into(),
            },
        })
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let file = paths.workspace().join("shared.txt");
        std::fs::write(&file, "|base|").unwrap();
        let endpoint = paths.socket();
        let open = EditorCommand::Open(text::Open {
            path: FilePath::Utf8("shared.txt".into()),
        });
        let mut left = LocalDocumentSession::new(ClientId::new("editor-left").unwrap());
        let mut right = LocalDocumentSession::new(ClientId::new("editor-right").unwrap());
        left.connect(&endpoint, declaration()).await.unwrap();
        live(&mut left).await;
        right
            .connect(
                &endpoint,
                ClientDeclaration {
                    public_key: vec![4],
                    ..declaration()
                },
            )
            .await
            .unwrap();
        live(&mut right).await;
        let Some(left_head) = command(&mut left, open.clone()).await.into_head() else {
            panic!("left editor did not open");
        };
        let Some(right_head) = command(&mut right, open).await.into_head() else {
            panic!("right editor did not open");
        };
        assert_eq!(left_head, right_head);
        left.watch_editor(
            cate_desktop::FilesView::new(1),
            left_head.buffer,
            Some(left_head.clone()),
        )
        .unwrap();
        right
            .watch_editor(
                cate_desktop::FilesView::new(1),
                right_head.buffer,
                Some(right_head),
            )
            .unwrap();

        let Some(edited) = command(&mut left, append(&left_head, " 界"))
            .await
            .into_head()
        else {
            panic!("left editor did not commit its edit");
        };
        assert_eq!(watch_head(&mut left).await, edited);
        assert_eq!(watch_head(&mut right).await, edited);
        let buffer = text::Buffer {
            buffer: edited.buffer,
        };
        let EditorValue::Capture(capture) =
            command(&mut right, EditorCommand::Capture(buffer.clone())).await
        else {
            panic!("right editor did not capture the committed edit");
        };
        assert_eq!(capture.head, edited);
        assert_eq!(capture.text, "|base| 界");

        let Some(replaced) = command(
            &mut right,
            EditorCommand::Replace(text::Replace {
                buffer: edited.buffer,
                replace: TextReplace {
                    expected: edited.version.clone(),
                    query: "|".into(),
                    replacement: "🙂!".into(),
                    whole_word: false,
                    ignore_case: false,
                    regex: false,
                    target: TextReplaceTarget::All,
                },
            }),
        )
        .await
        .into_head() else {
            panic!("peer did not commit both replacements");
        };
        assert_eq!(watch_head(&mut left).await, replaced);
        assert_eq!(watch_head(&mut right).await, replaced);
        let EditorValue::Capture(updated) =
            command(&mut left, EditorCommand::Capture(buffer.clone())).await
        else {
            panic!("left editor did not capture the peer replacements");
        };
        assert_eq!(updated.head, replaced);
        assert_eq!(updated.text, "🙂!base🙂! 界");
        let selection = rebase_text_selection(1..5, &capture.text, &updated.text);
        assert_eq!(selection, 5..9);
        assert_eq!(&updated.text[selection], "base");
        assert_eq!(
            rebase_text_selection(3..3, &capture.text, &updated.text),
            7..7
        );

        while left.step().await.unwrap() != Progress::Sent {}
        assert!(left.stop_editor_watch(cate_desktop::FilesView::new(1)));
        assert!(!left.stop_editor_watch(cate_desktop::FilesView::new(1)));
        let Some(next) = command(&mut right, append(&replaced, " 🙂"))
            .await
            .into_head()
        else {
            panic!("right editor did not keep its attachment");
        };
        assert_eq!(next.buffer, left_head.buffer);
        assert_eq!(watch_head(&mut right).await, next);
        while left.step().await.unwrap() != Progress::EditorReceived {}
        assert!(
            left.take_editor_update(cate_desktop::FilesView::new(1))
                .is_none()
        );
        assert_eq!(left.core().state(), State::Live);
        left.watch_editor(cate_desktop::FilesView::new(1), next.buffer, None)
            .unwrap();
        assert_eq!(watch_head(&mut left).await, next);

        left.disconnect();
        let Some(last) = command(&mut right, append(&next, " again"))
            .await
            .into_head()
        else {
            panic!("right editor did not survive the left client's disconnect");
        };
        assert_eq!(watch_head(&mut right).await, last);
        let EditorValue::Capture(capture) =
            command(&mut right, EditorCommand::Capture(buffer)).await
        else {
            panic!("right editor did not capture the follow-up edit");
        };
        assert_eq!(capture.head, last);
        assert_eq!(capture.text, "🙂!base🙂! 界 🙂 again");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "|base|");
        right.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}

#[test]
fn native_directory_watch_refreshes_a_multi_page_listing_after_an_external_create() {
    use cate_protocol::file_rpc::{FilePath, MAX_DIRECTORY_ENTRIES};

    async fn page(client: &mut LocalDocumentSession) -> cate_client::DirectoryPage {
        loop {
            assert_eq!(
                client.take_directory_failure(cate_desktop::FilesView::new(1)),
                None
            );
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                return page;
            }
            client.step().await.unwrap();
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        for index in 0..=MAX_DIRECTORY_ENTRIES {
            std::fs::write(paths.workspace().join(format!("fixture-{index}.txt")), b"").unwrap();
        }
        let mut client = session();
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        let folder = FilePath::Utf8(".".into());
        client.set_directory_watch_enabled(cate_desktop::FilesView::new(1), true);
        let first = client
            .open_directory(cate_desktop::FilesView::new(1), folder.clone())
            .unwrap();
        let first_page = page(&mut client).await;
        assert_eq!(first_page.listing, first);
        assert!(first_page.page.complete);
        assert_eq!(first_page.page.page, 2);
        assert_eq!(first_page.page.entries.len(), MAX_DIRECTORY_ENTRIES + 1);

        std::fs::write(
            paths.workspace().join("external.txt"),
            b"created externally",
        )
        .unwrap();
        while client
            .directories(cate_desktop::FilesView::new(1))
            .unwrap()
            .invalidated_listing()
            != Some(first)
        {
            assert_eq!(
                client.take_directory_failure(cate_desktop::FilesView::new(1)),
                None
            );
            client.step().await.unwrap();
        }

        let second = client
            .open_directory(cate_desktop::FilesView::new(1), folder)
            .unwrap();
        let external = FilePath::UnixBytes(b"external.txt".to_vec());
        let refreshed = page(&mut client).await;
        assert_eq!(refreshed.listing, second);
        assert!(
            refreshed
                .page
                .entries
                .iter()
                .any(|entry| entry.name == external),
            "external file missing"
        );
        assert_eq!(
            client
                .directories(cate_desktop::FilesView::new(1))
                .unwrap()
                .invalidated_listing(),
            None
        );
        assert!(client.close_directory(cate_desktop::FilesView::new(1)));
        stop_workspace_fixture(runtime).await;
    }));
}

#[test]
fn native_bookmark_session_observes_mutations_and_resubscribes() {
    use cate_client::BookmarkChange;
    use cate_protocol::browser_data_rpc::{BookmarkDraft, BookmarkUrl};

    async fn bookmark_count(client: &mut LocalDocumentSession, count: usize) {
        loop {
            let bookmarks = client.bookmarks().unwrap();
            assert!(
                bookmarks.feed_failure().is_none(),
                "{:?}",
                bookmarks.feed_failure()
            );
            if bookmarks
                .snapshot()
                .is_some_and(|snapshot| snapshot.bookmarks.len() == count)
            {
                return;
            }
            client.step().await.unwrap();
        }
    }

    async fn committed(client: &mut LocalDocumentSession) {
        loop {
            if let Some(result) = client.take_bookmark_change_result() {
                result.unwrap();
                return;
            }
            client.step().await.unwrap();
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;

        let mut client = session();
        assert!(client.enable_bookmarks());
        assert!(!client.enable_bookmarks());
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        bookmark_count(&mut client, 0).await;
        let target = BookmarkUrl {
            url: "https://example.test/bookmark".into(),
        };
        assert!(
            client.submit_bookmark_change(BookmarkChange::Add(BookmarkDraft {
                url: target.url.clone(),
                title: "Shared bookmark".into(),
            }))
        );
        committed(&mut client).await;
        bookmark_count(&mut client, 1).await;
        assert_eq!(
            client.bookmarks().unwrap().snapshot().unwrap().bookmarks[0].url,
            target.url
        );

        client.disconnect();
        assert!(client.bookmarks().unwrap().snapshot().is_none());
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        bookmark_count(&mut client, 1).await;
        assert_eq!(
            client.bookmarks().unwrap().snapshot().unwrap().bookmarks[0].url,
            target.url
        );
        assert!(client.submit_bookmark_change(BookmarkChange::Remove(target)));
        committed(&mut client).await;
        bookmark_count(&mut client, 0).await;
        client.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}

/// Two main windows show one Browser tab as separate clients. The window
/// that drives the page keeps its lease: the other window can neither claim
/// nor release it, and can drive the page once the first window closes.
#[test]
fn a_second_window_cannot_take_or_release_the_page_another_window_drives() {
    use cate_client::{BrowserDataFailure, PageDriverCommand, PageDriverResult};
    use cate_protocol::browser_history_rpc::DrivenVisit;

    async fn result(
        client: &mut LocalDocumentSession,
    ) -> Result<PageDriverResult, BrowserDataFailure> {
        loop {
            if let Some(result) = client.take_browser_page_driver_result() {
                return result;
            }
            client.step().await.unwrap();
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let mut driver = declaration();
        driver.features.push("pageDriver".into());
        let mut first = LocalDocumentSession::new(ClientId::new("window-0").unwrap());
        let mut second = LocalDocumentSession::new(ClientId::new("window-1").unwrap());
        first
            .connect(&paths.socket(), driver.clone())
            .await
            .unwrap();
        second
            .connect(&paths.socket(), driver.clone())
            .await
            .unwrap();
        live(&mut first).await;
        live(&mut second).await;
        let panel = PanelId::new("shared-browser").unwrap();
        first
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::from([(
                            "url".into(),
                            json!("https://example.test/shared"),
                        )]),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let target = loop {
            if let Some(target) = first.browser_page_target(&panel, 1) {
                break target;
            }
            first.step().await.unwrap();
        };
        while second.browser_page_target(&panel, 1).as_ref() != Some(&target) {
            second.step().await.unwrap();
        }

        assert!(first.submit_browser_page_driver_command(PageDriverCommand::Claim(target.clone())));
        let PageDriverResult::Claimed(lease) = result(&mut first).await.unwrap() else {
            panic!("missing page lease")
        };
        assert!(
            second.submit_browser_page_driver_command(PageDriverCommand::Claim(target.clone()))
        );
        assert!(
            matches!(result(&mut second).await, Err(BrowserDataFailure::Remote(error))
                if error.code == cate_protocol::RpcErrorCode::Conflict)
        );
        // Releasing another window's lease leaves it with that window.
        assert!(
            second.submit_browser_page_driver_command(PageDriverCommand::Release(lease.clone()))
        );
        assert_eq!(result(&mut second).await, Ok(PageDriverResult::Released));
        assert!(
            first.submit_browser_page_driver_command(PageDriverCommand::RecordVisit(DrivenVisit {
                lease,
                title: "Still driven".into(),
            }))
        );
        assert_eq!(
            result(&mut first).await,
            Ok(PageDriverResult::VisitRecorded)
        );

        // Closing the driving window frees the page for the other one.
        first.disconnect();
        let lease = loop {
            assert!(
                second.submit_browser_page_driver_command(PageDriverCommand::Claim(target.clone()))
            );
            match result(&mut second).await {
                Ok(PageDriverResult::Claimed(lease)) => break lease,
                Err(BrowserDataFailure::Remote(error))
                    if error.code == cate_protocol::RpcErrorCode::Conflict =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                other => panic!("unexpected claim result {other:?}"),
            }
        };
        assert_eq!(lease.target, target);
        second.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}

#[test]
fn native_page_driver_session_claims_records_and_releases_a_tab() {
    use cate_client::{BrowserDataFailure, PageDriverCommand, PageDriverResult};
    use cate_protocol::browser_history_rpc::{DrivenVisit, HistoryQuery};

    async fn result(
        client: &mut LocalDocumentSession,
    ) -> Result<PageDriverResult, BrowserDataFailure> {
        loop {
            if let Some(result) = client.take_browser_page_driver_result() {
                return result;
            }
            client.step().await.unwrap();
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let mut client = session();
        let mut driver = declaration();
        driver.features.push("pageDriver".into());
        client
            .connect(&paths.socket(), driver.clone())
            .await
            .unwrap();
        live(&mut client).await;
        let panel = PanelId::new("desktop-driven-page").unwrap();
        let url = "https://example.test/desktop-visit";
        client
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::from([("url".into(), json!(url))]),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let target = loop {
            if let Some(target) = client.browser_page_target(&panel, 1) {
                break target;
            }
            client.step().await.unwrap();
        };
        assert!(client.query_browser_history(HistoryQuery {
            query: String::new(),
            limit: 5
        }));
        assert!(
            client.submit_browser_page_driver_command(PageDriverCommand::Claim(target.clone()))
        );
        let PageDriverResult::Claimed(lease) = result(&mut client).await.unwrap() else {
            panic!("missing page lease")
        };
        assert_eq!(lease.target, target);
        let visit = DrivenVisit {
            lease: lease.clone(),
            title: "Desktop visit".into(),
        };
        assert!(
            client
                .submit_browser_page_driver_command(PageDriverCommand::RecordVisit(visit.clone()))
        );
        assert_eq!(
            result(&mut client).await,
            Ok(PageDriverResult::VisitRecorded)
        );
        loop {
            if let Some(page) = client.browser_history().page()
                && let Some(entry) = page.unwrap().first()
            {
                assert_eq!(entry.url, url);
                assert_eq!(entry.title, visit.title);
                assert_eq!(entry.visit_count, 1);
                break;
            }
            client.step().await.unwrap();
        }
        assert!(client.submit_browser_page_driver_command(PageDriverCommand::Release(lease)));
        assert_eq!(result(&mut client).await, Ok(PageDriverResult::Released));
        assert!(
            client
                .submit_browser_page_driver_command(PageDriverCommand::RecordVisit(visit.clone()))
        );
        assert!(
            matches!(result(&mut client).await, Err(BrowserDataFailure::Remote(error))
            if error.code == cate_protocol::RpcErrorCode::Unauthorized)
        );

        assert!(
            client.submit_browser_page_driver_command(PageDriverCommand::Claim(target.clone()))
        );
        let PageDriverResult::Claimed(lease) = result(&mut client).await.unwrap() else {
            panic!("missing renewed page lease")
        };
        client
            .report_browser_page_title(&lease, Some("Current page title".into()))
            .unwrap();
        let target = loop {
            if let Some(target) = client.browser_page_target(&panel, 1)
                && target.sequence > lease.target.sequence
            {
                let confirmed = client.core().projection().unwrap().confirmed();
                assert_eq!(
                    target.tab_at(confirmed).unwrap().title.as_deref(),
                    Some("Current page title")
                );
                break target;
            }
            client.step().await.unwrap();
        };
        assert!(client.report_browser_page_title(&lease, None).is_err());
        assert!(
            client.submit_browser_page_driver_command(PageDriverCommand::Claim(target.clone()))
        );
        let PageDriverResult::Claimed(lease) = result(&mut client).await.unwrap() else {
            panic!("missing page lease for the new revision")
        };
        assert!(
            client.submit_browser_page_driver_command(PageDriverCommand::RecordVisit(
                DrivenVisit {
                    lease,
                    title: "Discarded visit".into(),
                }
            ))
        );
        client.disconnect();
        assert_eq!(
            client.take_browser_page_driver_result(),
            Some(Err(BrowserDataFailure::NotSent))
        );
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        assert!(!client.submit_browser_page_driver_command(PageDriverCommand::Claim(target)));
        loop {
            if let Some(page) = client.browser_history().page() {
                let page = page.unwrap();
                assert_eq!(page.len(), 1);
                assert_eq!(page[0].title, visit.title);
                assert_eq!(page[0].visit_count, 1);
                break;
            }
            client.step().await.unwrap();
        }
        client.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}

#[test]
fn native_history_session_searches_refreshes_and_restores_queries() {
    use cate_client::HistoryChange;
    use cate_protocol::{
        browser_data_rpc::{BrowserPage, BrowserUrl},
        browser_history_rpc::HistoryQuery,
    };

    async fn history_size(client: &mut LocalDocumentSession, count: usize) {
        loop {
            if let Some(page) = client.browser_history().page()
                && page.unwrap().len() == count
            {
                return;
            }
            client.step().await.unwrap();
        }
    }

    async fn committed(client: &mut LocalDocumentSession) {
        loop {
            if let Some(result) = client.take_browser_history_result() {
                result.unwrap();
                return;
            }
            client.step().await.unwrap();
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let mut client = session();
        assert!(client.query_browser_history(HistoryQuery {
            query: "visited".into(),
            limit: 5
        }));
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        history_size(&mut client, 0).await;
        let url = "https://example.test/history";
        assert!(
            client.submit_browser_history_change(HistoryChange::Record(BrowserPage {
                url: url.into(),
                title: "Visited page".into(),
            }))
        );
        committed(&mut client).await;
        history_size(&mut client, 1).await;
        assert_eq!(
            client.browser_history().page().unwrap().unwrap()[0].url,
            url
        );

        let path = paths.directory().join("browser/history.json");
        let original = std::fs::read_to_string(&path).unwrap();
        let staged = path.with_extension("edit");
        std::fs::copy(&path, &staged).unwrap();
        std::fs::write(&staged, original.replace("Visited page", "Different title")).unwrap();
        std::fs::rename(&staged, &path).unwrap();
        history_size(&mut client, 0).await;
        std::fs::copy(&path, &staged).unwrap();
        std::fs::write(&staged, original).unwrap();
        std::fs::rename(&staged, &path).unwrap();
        history_size(&mut client, 1).await;

        client.disconnect();
        assert!(client.browser_history().page().is_none());
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        history_size(&mut client, 1).await;
        assert!(
            client.submit_browser_history_change(HistoryChange::Remove(BrowserUrl {
                url: url.into()
            }))
        );
        committed(&mut client).await;
        history_size(&mut client, 0).await;

        client.disconnect();
        stop_workspace_fixture(runtime).await;
        assert!(client.browser_history().active_query().is_some());

        let second = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(second.root()).await;
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        assert!(client.browser_history().active_query().is_none());
        assert!(client.query_browser_history(HistoryQuery {
            query: String::new(),
            limit: 5
        }));
        history_size(&mut client, 0).await;
        client.stop_browser_history_query();
        assert!(client.browser_history().page().is_none());
        client.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}

fn snapshot() -> DocumentSnapshot {
    DocumentSnapshot {
        epoch: EpochId::new("epoch").unwrap(),
        sequence: 0,
        durable_through: 0,
        document: Document::default(),
        client_counters: BTreeMap::new(),
        retired_counters: 0,
        editor_reveals: Default::default(),
        warnings: vec![],
        persistence_problem: None,
    }
}
async fn request<R: AsyncRead + Unpin>(
    reader: &mut FrameReader<R>,
) -> (u64, String, serde_json::Value) {
    let Some(Frame::Control(Message::Request { id, method, params })) =
        reader.next_frame().await.unwrap()
    else {
        panic!("expected request")
    };
    (id, method, params)
}
#[test]
fn native_workspace_sessions_publish_and_read_completed_browser_downloads() {
    use cate_client::{BrowserDataFailure, PageDriverCommand, PageDriverResult};
    use cate_protocol::{
        RpcErrorCode,
        browser_data_rpc::{BrowserDownload, BrowserPageTarget, PageDriverLease},
    };

    async fn claim(
        client: &mut LocalDocumentSession,
        target: BrowserPageTarget,
    ) -> PageDriverLease {
        assert!(client.submit_browser_page_driver_command(PageDriverCommand::Claim(target)));
        loop {
            if let Some(result) = client.take_browser_page_driver_result() {
                let PageDriverResult::Claimed(lease) = result.unwrap() else {
                    panic!("missing page lease for download");
                };
                return lease;
            }
            client.step().await.unwrap();
        }
    }

    async fn rejected(client: &mut LocalDocumentSession, code: RpcErrorCode) {
        loop {
            client.step().await.unwrap();
            if let Some(result) = client.take_browser_download_publication() {
                assert!(
                    matches!(&result, Err(BrowserDataFailure::Remote(error)) if error.code == code),
                    "unexpected grant result: {result:?}"
                );
                return;
            }
        }
    }

    async fn list(client: &mut LocalDocumentSession) -> Vec<BrowserDownload> {
        assert!(client.refresh_browser_downloads());
        loop {
            if let Some(entries) = client.browser_downloads() {
                return entries.unwrap().to_vec();
            }
            client.step().await.unwrap();
        }
    }

    async fn watched(client: &mut LocalDocumentSession, count: usize) -> Vec<BrowserDownload> {
        loop {
            if let Some(entries) = client.browser_downloads() {
                let entries = entries.unwrap();
                if entries.len() == count {
                    return entries.to_vec();
                }
            }
            client.step().await.unwrap();
        }
    }

    async fn transfer_with_progress<T>(
        client: &mut LocalDocumentSession,
        kind: cate_desktop::BrowserDownloadTransferKind,
        total: u64,
        mut outcome: impl FnMut(&mut LocalDocumentSession) -> Option<T>,
    ) -> T {
        let mut progress = client.subscribe_browser_download_progress();
        let mut previous = 0;
        loop {
            if let Some(result) = outcome(client) {
                assert!(previous > 0 && previous <= total);
                assert!(progress.borrow().is_none());
                return result;
            }
            tokio::select! {
                biased;
                changed = progress.changed() => {
                    changed.unwrap();
                    if let Some(event) = *progress.borrow_and_update() {
                        assert_eq!(event.kind, kind);
                        assert_eq!(event.total_bytes, total);
                        assert!((previous..=total).contains(&event.transferred_bytes));
                        previous = event.transferred_bytes;
                    }
                }
                completed = client.step() => { completed.unwrap(); }
            }
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;
        let endpoint = paths.socket();
        let mut client = session();
        let mut driver = declaration();
        driver.features.push("pageDriver".into());
        assert!(!client.refresh_browser_downloads());
        client.connect(&endpoint, driver.clone()).await.unwrap();
        live(&mut client).await;
        assert!(client.watch_browser_downloads());
        assert!(watched(&mut client, 0).await.is_empty());

        let bytes = vec![0xCE; cate_protocol::MAX_CONTROL_BYTES + 1];
        let mut source = LocalDocumentSession::new(ClientId::new("download-source").unwrap());
        let mut source_declaration = driver.clone();
        source_declaration.public_key[0] += 1;
        source
            .connect(&endpoint, source_declaration.clone())
            .await
            .unwrap();
        live(&mut source).await;
        let url = "https://example.test/download";
        let filename = "artifact.bin";
        assert!(!source.publish_browser_download(url.into(), "../artifact.bin".into(), Vec::new()));
        assert!(source.publish_browser_download(url.into(), filename.into(), bytes.clone()));
        while source.step().await.unwrap() != Progress::BrowserDownloadsReceived {}
        source.disconnect();
        source.connect(&endpoint, source_declaration).await.unwrap();
        live(&mut source).await;
        assert_eq!(
            source.take_browser_download_publication(),
            Some(Err(BrowserDataFailure::NotSent)),
        );
        assert!(watched(&mut client, 0).await.is_empty());

        let path = fixture.root().join("browser-source.bin");
        std::fs::write(&path, &bytes).unwrap();
        let cancelled_upload = cate_desktop::prepare_browser_download_file(
            std::fs::File::open(&path).unwrap(),
            url.into(),
            filename.into(),
        )
        .await
        .unwrap();
        assert!(
            source
                .publish_browser_download_file(cancelled_upload)
                .is_ok()
        );
        while source.step().await.unwrap() != Progress::BrowserDownloadUploaded {}
        assert!(source.cancel_browser_download_transfer());
        assert!(!source.cancel_browser_download_transfer());
        assert_eq!(
            source.take_browser_download_publication(),
            Some(Err(BrowserDataFailure::Cancelled))
        );
        assert!(list(&mut source).await.is_empty());
        assert_eq!(source.core().state(), State::Live);

        let changed = cate_desktop::prepare_browser_download_file(
            std::fs::File::open(&path).unwrap(),
            url.into(),
            filename.into(),
        )
        .await
        .unwrap();
        std::fs::write(&path, vec![0xBA; bytes.len()]).unwrap();
        assert!(source.publish_browser_download_file(changed).is_ok());
        loop {
            source.step().await.unwrap();
            if let Some(result) = source.take_browser_download_publication() {
                assert_eq!(result, Err(BrowserDataFailure::NotSent));
                break;
            }
        }
        assert!(list(&mut source).await.is_empty());

        std::fs::write(&path, &bytes).unwrap();
        let prepared = cate_desktop::prepare_browser_download_file(
            std::fs::File::open(&path).unwrap(),
            url.into(),
            filename.into(),
        )
        .await
        .unwrap();
        std::fs::rename(&path, fixture.root().join("renamed-source.bin")).unwrap();
        std::fs::write(&path, b"replacement at the old path").unwrap();
        assert!(source.publish_browser_download_file(prepared).is_ok());
        assert!(!source.publish_browser_download(url.into(), filename.into(), Vec::new()));
        let saved = loop {
            source.step().await.unwrap();
            if let Some(result) = source.take_browser_download_publication() {
                break result.unwrap();
            }
        };
        assert_eq!(saved.url, url);
        assert_eq!(saved.filename, filename);
        assert_eq!(saved.length, bytes.len() as u64);
        assert_eq!(saved.sha256, <[u8; 32]>::from(Sha256::digest(&bytes)));

        assert_eq!(
            watched(&mut client, 1).await.as_slice(),
            std::slice::from_ref(&saved)
        );
        let progress = client.subscribe_browser_download_progress();
        let cancelled = fixture.root().join("cancelled.bin");
        assert!(client.save_browser_download_to(&saved.id, cancelled.clone()));
        assert!(!client.open_browser_download(&saved.id));
        while client.step().await.unwrap() != Progress::BrowserDownloadsReceived {}
        assert_eq!(
            progress.borrow().unwrap().kind,
            cate_desktop::BrowserDownloadTransferKind::Save,
        );
        assert!(client.cancel_browser_download_transfer());
        assert!(progress.borrow().is_none());
        assert!(matches!(
            client.take_browser_download_save(),
            Some(Err(cate_desktop::BrowserDownloadSaveError::Cancelled))
        ));
        assert!(!cancelled.exists());
        assert!(client.take_browser_download().is_none());
        assert!(client.refresh_browser_downloads());
        assert_eq!(watched(&mut client, 1).await, vec![saved.clone()]);
        assert_eq!(client.core().state(), State::Live);

        client.disconnect();
        assert!(client.browser_downloads().is_none());
        assert!(!client.open_browser_download(&saved.id));
        client.connect(&endpoint, driver.clone()).await.unwrap();
        assert!(client.browser_downloads().is_none());
        live(&mut client).await;

        assert_eq!(watched(&mut client, 1).await, vec![saved.clone()]);
        let interrupted = fixture.root().join("interrupted.bin");
        assert!(client.save_browser_download_to(&saved.id, interrupted.clone()));
        while client.step().await.unwrap() != Progress::BrowserDownloadsReceived {}
        client.disconnect();
        client.connect(&endpoint, driver).await.unwrap();
        live(&mut client).await;
        assert!(matches!(
            client.take_browser_download_save(),
            Some(Err(cate_desktop::BrowserDownloadSaveError::Interrupted {
                publication_started: false,
            }))
        ));
        assert!(!interrupted.exists());

        assert_eq!(
            watched(&mut client, 1).await.as_slice(),
            std::slice::from_ref(&saved)
        );
        assert!(client.open_browser_download(&saved.id));
        let payload = loop {
            client.step().await.unwrap();
            if let Some(result) = client.take_browser_download() {
                break result.unwrap();
            }
        };
        assert_eq!(payload.record, saved);
        assert_eq!(payload.bytes, bytes);
        let destination = fixture.root().join("exported.bin");
        cate_desktop::save_browser_download(payload, destination.clone())
            .await
            .unwrap();
        assert_eq!(std::fs::read(destination).unwrap(), bytes);
        let streamed = fixture.root().join("streamed.bin");
        assert!(client.save_browser_download_to(&saved.id, streamed.clone()));
        loop {
            client.step().await.unwrap();
            if let Some(result) = client.take_browser_download_save() {
                result.unwrap();
                break;
            }
        }
        assert!(client.take_browser_download().is_none());
        assert_eq!(std::fs::read(&streamed).unwrap(), bytes);
        assert!(client.save_browser_download_to(&saved.id, streamed.clone()));
        loop {
            client.step().await.unwrap();
            if let Some(result) = client.take_browser_download_save() {
                assert!(matches!(result,
                    Err(cate_desktop::BrowserDownloadSaveError::BeforePublication(error))
                        if error.kind() == io::ErrorKind::AlreadyExists));
                break;
            }
        }
        assert_eq!(std::fs::read(&streamed).unwrap(), bytes);
        assert_eq!(watched(&mut client, 1).await, vec![saved.clone()]);
        assert_eq!(list(&mut source).await, vec![saved.clone()]);
        assert!(source.remove_browser_download(&saved.id));
        assert!(!source.remove_browser_download(&saved.id));
        loop {
            source.step().await.unwrap();
            if let Some(result) = source.take_browser_download_removal() {
                result.unwrap();
                break;
            }
        }
        assert!(watched(&mut client, 0).await.is_empty());
        assert!(!client.open_browser_download(&saved.id));
        assert!(list(&mut source).await.is_empty());
        let panel = PanelId::new("download-browser").unwrap();
        source
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: BTreeMap::new(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("main").unwrap(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let before_navigation = loop {
            if let Some(origin) = source.browser_download_origin(&panel, 1) {
                break origin;
            }
            source.step().await.unwrap();
        };
        let stale_lease = claim(&mut source, before_navigation.clone()).await;
        source
            .submit(Batch {
                operations: vec![Operation::EditBrowser {
                    id: panel.clone(),
                    operation: BrowserTabOperation::Navigate {
                        tab: 1,
                        expected_navigation: before_navigation.navigation,
                        url: url.into(),
                    },
                }],
                discard: Default::default(),
            })
            .unwrap();
        let origin = loop {
            if let Some(origin) = source.browser_download_origin(&panel, 1)
                && origin.navigation != before_navigation.navigation
            {
                break origin;
            }
            source.step().await.unwrap();
        };
        let stale = cate_desktop::prepare_browser_download_file(
            std::fs::File::open(fixture.root().join("renamed-source.bin")).unwrap(),
            url.into(),
            filename.into(),
        )
        .await
        .unwrap();
        assert!(
            source
                .publish_browser_download_file(stale.with_page_lease(stale_lease))
                .is_ok()
        );
        rejected(&mut source, RpcErrorCode::Conflict).await;
        assert!(list(&mut source).await.is_empty());
        let lease = claim(&mut source, origin.clone()).await;
        let foreign = cate_desktop::prepare_browser_download_file(
            std::fs::File::open(fixture.root().join("renamed-source.bin")).unwrap(),
            url.into(),
            filename.into(),
        )
        .await
        .unwrap();
        assert!(
            client
                .publish_browser_download_file(foreign.with_page_lease(lease.clone()))
                .is_ok()
        );
        rejected(&mut client, RpcErrorCode::Unauthorized).await;

        use cate_protocol::{BULK_CHUNK_BYTES, browser_data_rpc::MAX_DOWNLOAD_BYTES};
        use std::io::Write;
        let large_path = fixture.root().join("large-source.bin");
        let mut large = std::fs::File::create(&large_path).unwrap();
        let chunk = vec![0xD3; BULK_CHUNK_BYTES];
        for _ in 0..MAX_DOWNLOAD_BYTES / BULK_CHUNK_BYTES as u64 {
            large.write_all(&chunk).unwrap();
        }
        drop(large);
        let prepared = cate_desktop::prepare_browser_download_file(
            std::fs::File::open(&large_path).unwrap(),
            url.into(),
            "large.bin".into(),
        )
        .await
        .unwrap();
        assert!(
            source
                .publish_browser_download_file(prepared.with_page_lease(lease))
                .is_ok()
        );
        while source.step().await.unwrap() != Progress::BrowserDownloadsReceived {}
        while client.browser_download_origin(&panel, 1).as_ref() != Some(&origin) {
            client.step().await.unwrap();
        }
        client
            .submit(Batch {
                operations: vec![Operation::EditBrowser {
                    id: panel.clone(),
                    operation: BrowserTabOperation::Close { tab: 1 },
                }],
                discard: Default::default(),
            })
            .unwrap();
        while client.browser_download_origin(&panel, 1).is_some() {
            client.step().await.unwrap();
        }
        let large_record = transfer_with_progress(
            &mut source,
            cate_desktop::BrowserDownloadTransferKind::Upload,
            MAX_DOWNLOAD_BYTES,
            LocalDocumentSession::take_browser_download_publication,
        )
        .await
        .unwrap();
        assert_eq!(large_record.length, MAX_DOWNLOAD_BYTES);
        assert_eq!(large_record.origin, Some(origin));
        assert_eq!(watched(&mut client, 1).await, vec![large_record.clone()]);
        assert!(!client.open_browser_download(&large_record.id));
        let large_export = fixture.root().join("large-export.bin");
        assert!(client.save_browser_download_to(&large_record.id, large_export.clone()));
        transfer_with_progress(
            &mut client,
            cate_desktop::BrowserDownloadTransferKind::Save,
            MAX_DOWNLOAD_BYTES,
            LocalDocumentSession::take_browser_download_save,
        )
        .await
        .unwrap();
        assert!(client.take_browser_download().is_none());
        assert_eq!(
            cate_foundation::sha256_reader(std::fs::File::open(&large_export).unwrap()).unwrap(),
            (large_record.length, large_record.sha256)
        );
        client.stop_watching_browser_downloads();
        client.disconnect();
        source.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}

async fn reply<W: AsyncWrite + Unpin>(
    writer: &mut FrameWriter<W>,
    id: u64,
    value: impl serde::Serialize,
) {
    writer
        .enqueue(&Frame::Control(Message::Response {
            id,
            reply: Reply::Ok(serde_json::to_value(value).unwrap()),
        }))
        .unwrap();
    writer.flush().await.unwrap();
}
async fn accept(listener: &LocalListener) -> NegotiatedConnection<tokio::net::UnixStream> {
    NegotiatedConnection::accept(
        listener.accept().await.unwrap(),
        VersionInfo::default(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap()
}
async fn live(client: &mut LocalDocumentSession) {
    for _ in 0..12 {
        if client.core().state() == State::Live {
            return;
        }
        client.step().await.unwrap();
    }
    panic!("snapshot not installed");
}

#[test]
fn editor_watch_retries_capacity_through_the_native_control_timer() {
    use cate_client::EditorWatchUpdate;
    use cate_protocol::{
        RpcError, RpcErrorCode, RpcMethod,
        file_rpc::{WatchText, text},
    };

    run(async {
        let (fixture, listener) = socket_fixture();
        let buffer = TextBufferId::new([1; 16]).unwrap();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::SUBSCRIBE);
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (_, method, _) = request(&mut read).await;
            assert_eq!(method, rpc::POLL);
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, WatchText::SPEC.name);
            assert_eq!(
                WatchText::decode_params(params.clone()).unwrap().buffer,
                buffer
            );
            write
                .enqueue(&Frame::Control(Message::Response {
                    id,
                    reply: Reply::Error(RpcError {
                        code: RpcErrorCode::ResourceExhausted,
                        message: "watch capacity".into(),
                    }),
                }))
                .unwrap();
            write.flush().await.unwrap();
            assert!(
                timeout(Duration::from_millis(25), read.next_frame())
                    .await
                    .is_err()
            );
            let (retry, method, repeated) = request(&mut read).await;
            assert_ne!(retry, id);
            assert_eq!(method, WatchText::SPEC.name);
            assert_eq!(repeated, params);
            reply(
                &mut write,
                retry,
                text::WatchReply::Changed(Box::new(text::Head {
                    buffer,
                    version: TextVersion {
                        heads: vec![[1; 32]],
                    },
                    bytes: 0,
                    baseline: text::DiskVersion {
                        bytes: 0,
                        sha256: [0; 32],
                    },
                    disk_observation: text::DiskObservation::Present,
                    dirty: false,
                    external: None,
                    read_only: false,
                    persistence_blocked: false,
                    save_counter: 0,
                    pending_save: None,
                })),
            )
            .await;
            assert!(read.next_frame().await.unwrap().is_none());
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client
            .watch_editor(cate_desktop::FilesView::new(1), buffer, None)
            .unwrap();
        loop {
            client.step().await.unwrap();
            if let Some(update) = client.take_editor_update(cate_desktop::FilesView::new(1)) {
                assert!(matches!(update, EditorWatchUpdate::Head(head) if head.buffer == buffer));
                break;
            }
        }
        client.disconnect();
        server.await.unwrap();
    });
}

fn create() -> Batch {
    Batch {
        operations: vec![Operation::CreatePanel {
            id: PanelId::new("panel").unwrap(),
            panel: Panel {
                kind: PanelKind::Surface,
                title: "fixture".into(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: DockId::new("main").unwrap(),
            },
        }],
        discard: Default::default(),
    }
}

#[test]
fn native_session_drives_inline_snapshot_edit_ack_and_events_and_retains_offline_edits() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            assert_eq!(connection.peer_client(), Some(&declaration()));
            let (mut read, mut write) = connection.into_parts();
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::SUBSCRIBE);
            let subscription = params["subscription"].as_u64().unwrap();
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription,
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (poll, method, _) = request(&mut read).await;
            assert_eq!(method, rpc::POLL);
            let (apply, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::APPLY);
            let mutation: cate_protocol::DocumentMutation = serde_json::from_value(params).unwrap();
            reply(
                &mut write,
                poll,
                DocumentPollReply {
                    subscription,
                    cursor: 1,
                    item: DocumentFeedItem::Event(DocumentEvent::Applied {
                        epoch: mutation.epoch.clone(),
                        sequence: 1,
                        key: mutation.key.clone(),
                        batch: mutation.batch,
                    }),
                },
            )
            .await;
            reply(
                &mut write,
                apply,
                DocumentRpcResult::Value(DocumentAck {
                    epoch: mutation.epoch,
                    sequence: 1,
                    durable_through: 1,
                    replayed: false,
                }),
            )
            .await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.submit(create()).unwrap();
        for _ in 0..12 {
            if client.core().projection().unwrap().confirmed().sequence == 1
                && client.core().projection().unwrap().pending().count() == 0
            {
                break;
            }
            client.step().await.unwrap();
        }
        assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
        assert_eq!(client.core().projection().unwrap().pending().count(), 0);
        client
            .submit(Batch {
                operations: vec![Operation::SetTitle {
                    id: PanelId::new("panel").unwrap(),
                    title: "offline".into(),
                }],
                discard: Default::default(),
            })
            .unwrap();
        client.disconnect();
        assert_eq!(client.core().state(), State::Disconnected);
        assert_eq!(client.core().projection().unwrap().pending().count(), 1);
        server.await.unwrap();
    });
}
struct GatedSource {
    bytes: io::Cursor<Vec<u8>>,
    entered: Option<oneshot::Sender<()>>,
    open: Option<oneshot::Receiver<()>>,
}
impl AsyncRead for GatedSource {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        if let Some(open) = &mut self.open {
            if Pin::new(open).poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.open = None;
        }
        Pin::new(&mut self.bytes).poll_read(cx, buffer)
    }
}
#[test]
fn cancelled_step_preserves_the_actual_bulk_socket_and_verified_snapshot_progress() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let (entered, mut observed) = oneshot::channel();
        let (open, opened) = oneshot::channel();
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            let (mut read, mut write) = connection.into_parts();
            let (id, _, params) = request(&mut read).await;
            let mut state = snapshot();
            state.document.apply_batch(&create(), |_| Ok(())).unwrap();
            state
                .document
                .panels
                .get_mut(&PanelId::new("panel").unwrap())
                .unwrap()
                .fields
                .insert("payload".into(), json!("x".repeat(600_000)));
            state.sequence = 1;
            state.durable_through = 1;
            state
                .client_counters
                .insert(ClientId::new("source").unwrap(), 1);
            let payload = serde_json::to_vec(&DocumentSubscribed {
                subscription: params["subscription"].as_u64().unwrap(),
                snapshot: state,
            })
            .unwrap();
            let descriptor = BulkDescriptor {
                id: 1,
                length: payload.len() as u64,
                sha256: Sha256::digest(&payload).into(),
            };
            let handle = BulkHandle {
                ticket: BulkTicket::from_bytes([9; 16]),
                descriptor: descriptor.clone(),
            };
            reply(
                &mut write,
                id,
                DocumentRpcResult::<DocumentSubscribed>::Bulk(handle.clone()),
            )
            .await;
            let bulk = accept(&listener).await;
            assert_eq!(bulk.peer_bulk(), Some(&handle));
            let (bulk_read, bulk_write) = bulk.into_parts();
            BulkChannel::from_parts(bulk_read, bulk_write)
                .unwrap()
                .send(
                    GatedSource {
                        bytes: io::Cursor::new(payload),
                        entered: Some(entered),
                        open: Some(opened),
                    },
                    descriptor,
                    BulkTransferLimits {
                        max_bytes: rpc::MAX_DOCUMENT_BULK_BYTES,
                        idle_timeout: Duration::from_secs(3),
                    },
                    pending(),
                )
                .await
                .unwrap();
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        loop {
            tokio::select! {result=&mut observed=>{result.unwrap();break;},result=client.step()=>{result.unwrap();}}
        }
        assert_eq!(client.core().state(), State::Synchronizing);
        assert!(client.core().projection().is_none());
        // The transfer's source has observed real Ready/credit on the native socket.
        // Cancelling another step must keep that same transfer alive.
        assert!(
            timeout(Duration::from_millis(20), client.step())
                .await
                .is_err()
        );
        open.send(()).unwrap();
        live(&mut client).await;
        assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
        assert_eq!(
            client
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document
                .panels[&PanelId::new("panel").unwrap()]
                .fields["payload"]
                .as_str()
                .unwrap()
                .len(),
            600_000
        );
        client.disconnect();
        server.await.unwrap();
    });
}
#[test]
fn declared_rpc_deadline_cancels_and_retries_the_same_subscription_with_new_rpc_id() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let (entered, observed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            let (mut read, mut write) = connection.into_parts();
            let (first, _, params) = request(&mut read).await;
            entered.send(()).unwrap();
            assert!(
                matches!(read.next_frame().await.unwrap(),Some(Frame::Control(Message::Cancel{id}))if id==first)
            );
            let (second, method, retry) = request(&mut read).await;
            assert!(second > first);
            assert_eq!(method, rpc::SUBSCRIBE);
            assert_eq!(params, retry);
            let subscribed = DocumentRpcResult::Value(DocumentSubscribed {
                subscription: params["subscription"].as_u64().unwrap(),
                snapshot: snapshot(),
            });
            reply(&mut write, first, &subscribed).await;
            reply(&mut write, second, subscribed).await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        assert_eq!(client.step().await.unwrap(), Progress::Sent);
        observed.await.unwrap();
        // Native negotiation and first request are complete; only the injected
        // controller deadline uses a simulated clock, not native I/O timing.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(client.step().await.unwrap(), Progress::Deadline);
        tokio::time::resume();
        live(&mut client).await;
        client.disconnect();
        server.await.unwrap();
    });
}
#[test]
fn incompatible_or_closed_native_connections_never_leave_a_live_controller() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let mut version = VersionInfo::default();
            version.compatibility -= 1;
            let _ = NegotiatedConnection::accept(
                listener.accept().await.unwrap(),
                version,
                Instant::now() + Duration::from_secs(3),
            )
            .await
            .unwrap();
        });
        let mut client = session();
        assert!(matches!(
            client
                .connect(&fixture.root().join("client.sock"), declaration())
                .await,
            Err(DocumentTransportError::Incompatible(_))
        ));
        assert_eq!(client.core().state(), State::Disconnected);
        server.await.unwrap();
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            drop(accept(&listener).await);
        });
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        for _ in 0..3 {
            if client.step().await.is_err() {
                break;
            }
        }
        assert_eq!(client.core().state(), State::Disconnected);
        server.await.unwrap();
    });
}

#[test]
fn resynchronizing_or_disconnecting_disposes_the_actual_abandoned_bulk_stream() {
    run(async {
        for resync in [false, true] {
            let (fixture, listener) = socket_fixture();
            let (entered, mut observed) = oneshot::channel();
            let (_open, opened) = oneshot::channel();
            let (closed, observed_closed) = oneshot::channel();
            let server = tokio::spawn(async move {
                let connection = accept(&listener).await;
                let (mut read, mut write) = connection.into_parts();
                let (id, _, params) = request(&mut read).await;
                let payload = serde_json::to_vec(&DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                })
                .unwrap();
                let descriptor = BulkDescriptor {
                    id: 1,
                    length: payload.len() as u64,
                    sha256: Sha256::digest(&payload).into(),
                };
                let handle = BulkHandle {
                    ticket: BulkTicket::from_bytes([8; 16]),
                    descriptor: descriptor.clone(),
                };
                reply(
                    &mut write,
                    id,
                    DocumentRpcResult::<DocumentSubscribed>::Bulk(handle),
                )
                .await;
                let bulk = accept(&listener).await;
                let (bulk_read, bulk_write) = bulk.into_parts();
                let result = BulkChannel::from_parts(bulk_read, bulk_write)
                    .unwrap()
                    .send(
                        GatedSource {
                            bytes: io::Cursor::new(payload),
                            entered: Some(entered),
                            open: Some(opened),
                        },
                        descriptor,
                        BulkTransferLimits {
                            max_bytes: rpc::MAX_DOCUMENT_BULK_BYTES,
                            idle_timeout: Duration::from_secs(3),
                        },
                        pending(),
                    )
                    .await;
                assert!(result.is_err(), "peer must close its abandoned stream");
                closed.send(()).unwrap();
                while read.next_frame().await.unwrap().is_some() {}
            });
            let mut client = session();
            client
                .connect(&fixture.root().join("client.sock"), declaration())
                .await
                .unwrap();
            loop {
                tokio::select! {result=&mut observed=>{result.unwrap();break;},result=client.step()=>{result.unwrap();}}
            }
            if resync {
                client.resynchronize().unwrap();
                assert_eq!(client.step().await.unwrap(), Progress::Sent);
                // Prove resync itself closes bulk, before disconnecting control.
                observed_closed.await.unwrap();
                client.disconnect();
            } else {
                client.disconnect();
                observed_closed.await.unwrap();
            }
            server.await.unwrap();
            assert_eq!(client.core().state(), State::Disconnected);
        }
    });
}

#[test]
fn binary_control_headers_are_rejected_without_buffering_their_payload() {
    run(async {
        use tokio::io::AsyncWriteExt;
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (stream_read, mut stream_write) = tokio::io::split(stream);
            let mut reader = FrameReader::new(stream_read);
            assert!(matches!(
                reader.next_frame().await.unwrap(),
                Some(Frame::Control(Message::Hello { .. }))
            ));
            let hello = cate_transport::encode(&Frame::Control(Message::Hello {
                version: cate_protocol::HelloInfo {
                    version: VersionInfo::default(),
                    client: None,
                    bulk: None,

                    caller: None,
                    tunnel: None,
                },
            }))
            .unwrap();
            stream_write.write_all(&hello).await.unwrap();
            stream_write.write_all(&[2, 0, 128, 0, 0]).await.unwrap();
            while reader.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        let error = loop {
            if let Err(error) = client.step().await {
                break error;
            }
        };
        assert!(
            matches!(error,DocumentTransportError::Io(error)if error.kind()==io::ErrorKind::InvalidData)
        );
        assert_eq!(client.core().state(), State::Disconnected);
        server.await.unwrap();
    });
}

#[test]
fn recoverable_session_publishes_keys_before_wire_and_preserves_cancelled_save_and_newer_edits() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let directory = fixture.root().join("recovery");
        let checkpoint = directory.join("document-recovery.json");
        let server_checkpoint = checkpoint.clone();
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            let (mut read, mut write) = connection.into_parts();
            let (id, _, params) = request(&mut read).await;
            let subscription = params["subscription"].as_u64().unwrap();
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription,
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (poll, method, _) = request(&mut read).await;
            assert_eq!(method, rpc::POLL);
            let (apply, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::APPLY);
            let mutation: cate_protocol::DocumentMutation = serde_json::from_value(params).unwrap();
            // The actual private, atomically published file must already contain
            // the allocated operation key when the peer first observes APPLY.
            let saved = std::fs::read(&server_checkpoint).unwrap();
            let restored = cate_client::DocumentConnection::restore(
                ClientId::new("client").unwrap(),
                "workspace",
                &saved,
            )
            .unwrap();
            let projection = restored.projection().unwrap();
            assert_eq!(projection.pending().count(), 2);
            assert_eq!(
                projection.pending().next().unwrap().key.as_ref(),
                Some(&mutation.key)
            );
            assert_eq!(
                projection.visible().panels[&PanelId::new("panel").unwrap()].title,
                "during save"
            );
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&server_checkpoint)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            reply(
                &mut write,
                poll,
                DocumentPollReply {
                    subscription,
                    cursor: 1,
                    item: DocumentFeedItem::Event(DocumentEvent::Applied {
                        epoch: mutation.epoch.clone(),
                        sequence: 1,
                        key: mutation.key,
                        batch: mutation.batch,
                    }),
                },
            )
            .await;
            reply(
                &mut write,
                apply,
                DocumentRpcResult::Value(DocumentAck {
                    epoch: mutation.epoch,
                    sequence: 1,
                    durable_through: 1,
                    replayed: false,
                }),
            )
            .await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = LocalDocumentSession::open_recoverable(
            ClientId::new("client").unwrap(),
            "workspace".into(),
            directory.clone(),
        )
        .await
        .unwrap();
        let second = LocalDocumentSession::open_recoverable(
            ClientId::new("client").unwrap(),
            "workspace".into(),
            directory.clone(),
        )
        .await;
        assert!(
            matches!(second, Err(DocumentTransportError::Recovery(cate_desktop::DocumentRecoveryError::Io(error))) if error.kind()==io::ErrorKind::WouldBlock)
        );
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.submit(create()).unwrap();
        client.persist().await.unwrap();
        // Occupy this runtime's sole blocking worker, so the real queued save
        // cannot complete while its step waiter is cancelled and an edit arrives.
        let (entered, observed) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            entered.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        observed.await.unwrap();
        let mut step = Box::pin(client.step());
        std::future::poll_fn(|cx| match step.as_mut().poll(cx) {
            Poll::Pending => Poll::Ready(()),
            Poll::Ready(result) => panic!("save unexpectedly finished: {result:?}"),
        })
        .await;
        drop(step);
        assert!(matches!(
            client
                .core()
                .projection()
                .unwrap()
                .pending()
                .next()
                .unwrap()
                .state,
            cate_client::EditState::InFlight
        ));
        client
            .submit(Batch {
                operations: vec![Operation::SetTitle {
                    id: PanelId::new("panel").unwrap(),
                    title: "during save".into(),
                }],
                discard: Default::default(),
            })
            .unwrap();
        // The queued worker still holds writer ownership through cancellation.
        assert!(
            cate_foundation::PrivateFileLock::try_acquire(
                &directory.join("document-recovery.lock"),
                cate_foundation::FileLockMode::Exclusive
            )
            .is_err()
        );
        release.send(()).unwrap();
        blocker.await.unwrap();
        assert_eq!(client.step().await.unwrap(), Progress::Checkpointed);
        // The edit accepted while the first save was pending needs its own save.
        assert_eq!(client.step().await.unwrap(), Progress::Checkpointed);
        for _ in 0..20 {
            if client.core().projection().unwrap().confirmed().sequence == 1
                && client.core().projection().unwrap().pending().count() == 1
            {
                break;
            }
            client.step().await.unwrap();
        }
        assert_eq!(client.core().projection().unwrap().confirmed().sequence, 1);
        assert_eq!(client.core().projection().unwrap().pending().count(), 1);
        client.disconnect();
        client.persist().await.unwrap();
        drop(client);
        server.await.unwrap();
        let restored = LocalDocumentSession::open_recoverable(
            ClientId::new("client").unwrap(),
            "workspace".into(),
            directory,
        )
        .await
        .unwrap();
        assert_eq!(restored.core().state(), State::Disconnected);
        let projection = restored.core().projection().unwrap();
        assert!(projection.needs_snapshot());
        assert_eq!(projection.confirmed().sequence, 1);
        assert_eq!(projection.pending().count(), 1);
        assert_eq!(projection.pending().next().unwrap().key, None);
        assert_eq!(
            projection.visible().panels[&PanelId::new("panel").unwrap()].title,
            "during save"
        );
    });
}

#[test]
fn recoverable_session_stops_before_sending_when_an_external_edit_conflicts() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let directory = fixture.root().join("recovery");
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            let (mut read, mut write) = connection.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            assert!(
                read.next_frame().await.unwrap().is_none(),
                "no request may bypass a failed recovery publication"
            );
        });
        let mut client = LocalDocumentSession::open_recoverable(
            ClientId::new("client").unwrap(),
            "workspace".into(),
            directory.clone(),
        )
        .await
        .unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.persist().await.unwrap();
        client.submit(create()).unwrap();
        let file = directory.join("document-recovery.json");
        std::fs::write(&file, b"{}\n").unwrap();
        assert!(matches!(
            client.step().await,
            Err(DocumentTransportError::Recovery(
                cate_desktop::DocumentRecoveryError::Store(cate_foundation::StoreError::Conflict)
            ))
        ));
        assert_eq!(client.core().state(), State::Disconnected);
        assert_eq!(client.core().projection().unwrap().pending().count(), 1);
        assert!(matches!(
            client.persist().await,
            Err(DocumentTransportError::Recovery(
                cate_desktop::DocumentRecoveryError::Stopped
            ))
        ));
        assert_eq!(std::fs::read(&file).unwrap(), b"{}\n");
        server.await.unwrap();
    });
}

#[test]
fn main_windows_take_separate_recovery_slots_and_replay_unconfirmed_edits_first() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let directory = fixture.root().join("recovery");
        let open = || {
            LocalDocumentSession::open_recoverable_window(
                ClientId::new("client").unwrap(),
                "workspace".into(),
                directory.clone(),
            )
        };
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            let (mut read, mut write) = connection.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let first = open().await.unwrap();
        assert!(directory.join("document-recovery.lock").exists());
        // A second window on the same device takes the next slot and identity.
        let mut second = open().await.unwrap();
        let slot = directory.join("window-1");
        assert!(slot.join("document-recovery.lock").exists());
        second
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut second).await;
        second.submit(create()).unwrap();
        second.disconnect();
        second.persist().await.unwrap();
        drop(second);
        server.await.unwrap();
        let saved = std::fs::read(slot.join("document-recovery.json")).unwrap();
        let restored = cate_client::DocumentConnection::restore(
            ClientId::new("client.window-1").unwrap(),
            "workspace",
            &saved,
        )
        .unwrap();
        assert_eq!(restored.projection().unwrap().pending().count(), 1);

        // Its unconfirmed edit is replayed under its own identity by the next
        // window, which takes that slot before the lowest free one.
        let mut held = vec![first];
        let recovered = open().await.unwrap();
        assert_eq!(recovered.core().projection().unwrap().pending().count(), 1);
        held.push(recovered);
        assert!(!directory.join("window-2").exists());
        while held.len() < 8 {
            held.push(open().await.unwrap());
        }
        assert!(directory.join("window-7/document-recovery.lock").exists());
        assert!(matches!(
            open().await,
            Err(DocumentTransportError::Recovery(cate_desktop::DocumentRecoveryError::Io(error)))
                if error.kind() == io::ErrorKind::WouldBlock
        ));
        // Closing the first window frees slot 0 again.
        held.remove(0);
        drop(open().await.unwrap());
    });
}

#[test]
fn recovery_open_refuses_invalid_or_wrong_identity_evidence_without_replacing_it() {
    run(async {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let original =
            cate_client::DocumentProjection::new(ClientId::new("client").unwrap(), snapshot())
                .unwrap()
                .checkpoint("workspace")
                .unwrap();
        for (index, (bytes, scope, name)) in [
            (b"{broken".to_vec(), "workspace", "client"),
            (b"{}".to_vec(), "workspace", "client"),
            (original.clone(), "other", "client"),
            (original.clone(), "workspace", "other"),
        ]
        .into_iter()
        .enumerate()
        {
            let directory = fixture.root().join(index.to_string());
            cate_foundation::prepare_private_directory(&directory).unwrap();
            let file = directory.join("document-recovery.json");
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)
                .unwrap()
                .write_all(&bytes)
                .unwrap();
            assert!(
                LocalDocumentSession::open_recoverable(
                    ClientId::new(name).unwrap(),
                    scope.into(),
                    directory
                )
                .await
                .is_err()
            );
            assert_eq!(std::fs::read(&file).unwrap(), bytes);
        }
        assert!(matches!(
            session().persist().await,
            Err(DocumentTransportError::Recovery(
                cate_desktop::DocumentRecoveryError::NotConfigured
            ))
        ));
    });
}

#[test]
fn pending_recovery_save_does_not_suppress_an_existing_rpc_deadline() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let (poll_observed, observed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let connection = accept(&listener).await;
            let (mut read, mut write) = connection.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (_, method, _) = request(&mut read).await;
            assert_eq!(method, rpc::POLL);
            poll_observed.send(()).unwrap();
            assert!(read.next_frame().await.unwrap().is_none());
        });
        let mut client = LocalDocumentSession::open_recoverable(
            ClientId::new("client").unwrap(),
            "workspace".into(),
            fixture.root().join("recovery"),
        )
        .await
        .unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.persist().await.unwrap();
        assert_eq!(client.step().await.unwrap(), Progress::Sent);
        observed.await.unwrap();
        let (entered, observed) = oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            entered.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        observed.await.unwrap();
        client.submit(create()).unwrap();
        let mut step = Box::pin(client.step());
        std::future::poll_fn(|cx| match step.as_mut().poll(cx) {
            Poll::Pending => Poll::Ready(()),
            Poll::Ready(result) => panic!("save unexpectedly finished: {result:?}"),
        })
        .await;
        drop(step);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(client.step().await.unwrap(), Progress::Deadline);
        tokio::time::resume();
        client.disconnect();
        release.send(()).unwrap();
        blocker.await.unwrap();
        client.persist().await.unwrap();
        assert_eq!(client.core().projection().unwrap().pending().count(), 1);
        server.await.unwrap();
    });
}

struct GatedUploadSink {
    bytes: Vec<u8>,
    entered: Option<oneshot::Sender<()>>,
    gate: Option<oneshot::Receiver<()>>,
}
impl AsyncWrite for GatedUploadSink {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(entered) = self.entered.take() {
            entered.send(()).unwrap();
        }
        if let Some(gate) = &mut self.gate {
            match Pin::new(gate).poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(_) => self.gate = None,
            }
        }
        self.bytes.extend_from_slice(bytes);
        Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
#[test]
fn upload_persists_the_operation_key_before_prepare_and_survives_cancelled_steps() {
    run(async {
        let (fixture, listener) = socket_fixture();
        let recovery = fixture.root().join("upload-recovery");
        let checkpoint = recovery.join("document-recovery.json");
        let (entered, mut started) = oneshot::channel();
        let (open, gate) = oneshot::channel();
        let (released, mut observed_release) = oneshot::channel();
        let server = tokio::spawn(async move {
            let control = accept(&listener).await;
            let (mut read, mut write) = control.into_parts();
            let (subscribe, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::SUBSCRIBE);
            reply(
                &mut write,
                subscribe,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (_, method, _) = request(&mut read).await;
            assert_eq!(method, rpc::POLL);
            let (prepare, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::PREPARE_UPLOAD);
            let reservation: cate_protocol::DocumentUploadRequest =
                serde_json::from_value(params).unwrap();
            let saved = std::fs::read(checkpoint).unwrap();
            let restored = cate_client::DocumentConnection::restore(
                ClientId::new("client").unwrap(),
                "workspace",
                &saved,
            )
            .unwrap();
            let key = restored
                .projection()
                .unwrap()
                .pending()
                .next()
                .unwrap()
                .key
                .clone()
                .unwrap();
            assert_eq!(key.counter, 1);
            let handle = BulkHandle {
                ticket: BulkTicket::from_bytes([33; 16]),
                descriptor: BulkDescriptor {
                    id: 92,
                    length: reservation.length,
                    sha256: reservation.sha256,
                },
            };
            reply(
                &mut write,
                prepare,
                DocumentRpcResult::Value(handle.clone()),
            )
            .await;
            let transfer = accept(&listener).await;
            assert_eq!(transfer.peer_bulk(), Some(&handle));
            let (r, w) = transfer.into_parts();
            let sink = BulkChannel::from_parts(r, w)
                .unwrap()
                .receive(
                    GatedUploadSink {
                        bytes: Vec::new(),
                        entered: Some(entered),
                        gate: Some(gate),
                    },
                    handle.descriptor.clone(),
                    BulkTransferLimits {
                        max_bytes: rpc::MAX_DOCUMENT_UPLOAD_BYTES,
                        idle_timeout: Duration::from_secs(5),
                    },
                    pending(),
                )
                .await
                .unwrap();
            let mutation: cate_protocol::DocumentMutation =
                serde_json::from_slice(&sink.bytes).unwrap();
            assert_eq!(mutation.key, key);
            let (apply, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::APPLY_UPLOAD);
            assert_eq!(
                serde_json::from_value::<BulkHandle>(params).unwrap(),
                handle
            );
            reply(
                &mut write,
                apply,
                DocumentRpcResult::Value(DocumentAck {
                    epoch: snapshot().epoch,
                    sequence: 1,
                    durable_through: 0,
                    replayed: false,
                }),
            )
            .await;
            let (release, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::RELEASE_BULK);
            assert_eq!(
                serde_json::from_value::<BulkHandle>(params).unwrap(),
                handle
            );
            reply(&mut write, release, true).await;
            released.send(()).unwrap();
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = LocalDocumentSession::open_recoverable(
            ClientId::new("client").unwrap(),
            "workspace".into(),
            recovery,
        )
        .await
        .unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        let mut changes = create();
        if let Operation::CreatePanel { panel, .. } = &mut changes.operations[0] {
            panel.fields.insert("data".into(), json!(""));
        }
        let overhead = serde_json::to_vec(&changes).unwrap().len();
        if let Operation::CreatePanel { panel, .. } = &mut changes.operations[0] {
            panel
                .fields
                .insert("data".into(), json!("x".repeat(1024 * 1024 - overhead - 1)));
        }
        client.submit(changes).unwrap();
        loop {
            tokio::select! {result=&mut started=>{result.unwrap();break;},result=client.step()=>{result.unwrap();}}
        }
        loop {
            tokio::select! {biased;result=client.step()=>{result.unwrap();},()=std::future::ready(())=>break}
        }
        open.send(()).unwrap();
        loop {
            tokio::select! {result=&mut observed_release=>{result.unwrap();break;},result=client.step()=>{result.unwrap();}}
        }
        assert!(matches!(
            client
                .core()
                .projection()
                .unwrap()
                .pending()
                .next()
                .unwrap()
                .state,
            cate_client::EditState::Accepted { .. }
        ));
        client.disconnect();
        client.persist().await.unwrap();
        server.await.unwrap();
    });
}

#[test]
fn shared_control_routes_presence_deadlines_and_ignores_old_report_replies_without_disturbing_document_poll()
 {
    run(async {
        use cate_client::PresenceView;
        use cate_protocol::presence_rpc::{
            self as presence, Attention, PresenceCursor, PresenceSnapshot,
        };
        let (fixture, listener) = socket_fixture();
        let (entered, observed) = oneshot::channel();
        let (released, release) = oneshot::channel();
        let server = tokio::spawn(async move {
            let control = accept(&listener).await;
            let (mut read, mut write) = control.into_parts();
            let (id, method, params) = request(&mut read).await;
            assert_eq!((id, method.as_str()), (1, rpc::SUBSCRIBE));
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (id, method, params) = request(&mut read).await;
            assert_eq!((id, method.as_str()), (2, presence::POLL));
            assert_eq!(params, json!({"after":null}));
            let initial = PresenceSnapshot {
                cursor: PresenceCursor {
                    epoch: EpochId::new("epoch").unwrap(),
                    revision: 0,
                },
                connection: 7,
                local_device: "7".repeat(64),
                observed_at_ms: 0,
                entries: vec![],
            };
            reply(&mut write, id, &initial).await;
            let (doc_poll, method, _) = request(&mut read).await;
            assert_eq!((doc_poll, method.as_str()), (3, rpc::POLL));
            let (presence_poll, method, _) = request(&mut read).await;
            assert_eq!((presence_poll, method.as_str()), (4, presence::POLL));
            let (update, method, report) = request(&mut read).await;
            assert_eq!((update, method.as_str()), (5, presence::UPDATE));
            assert_eq!(report["report"], 1);
            entered.send(()).unwrap();
            assert!(
                matches!(read.next_frame().await.unwrap(),Some(Frame::Control(Message::Cancel {id})) if id==update)
            );
            let (retry, method, retried) = request(&mut read).await;
            assert_eq!((retry, method.as_str()), (6, presence::UPDATE));
            assert_eq!(retried, report);
            reply(&mut write, update, serde_json::Value::Null).await; // retired wire ID must reach neither controller
            reply(
                &mut write,
                retry,
                PresenceCursor {
                    epoch: EpochId::new("epoch").unwrap(),
                    revision: 1,
                },
            )
            .await;
            let mut changed = initial;
            changed.cursor.revision = 1;
            changed.observed_at_ms = 10;
            reply(&mut write, presence_poll, changed).await;
            // Keep both logical poll owners alive until the native client has
            // observed recovery. No unexpected document cancellation is allowed.
            release.await.unwrap();
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client.enable_presence().unwrap();
        client
            .publish_presence(
                PresenceView {
                    viewed: BTreeSet::new(),
                    focused: None,
                    attention: Attention::Away,
                },
                false,
            )
            .unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        tokio::pin!(observed);
        loop {
            tokio::select! {result=&mut observed=>{result.unwrap();break;},result=client.step()=>{result.unwrap();}}
        }
        assert!(client.synchronized());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(client.step().await.unwrap(), Progress::Deadline);
        tokio::time::resume();
        while client
            .presence()
            .unwrap()
            .projection()
            .cursor()
            .unwrap()
            .revision
            != 1
        {
            client.step().await.unwrap();
        }
        assert!(client.synchronized());
        assert_eq!(client.core().state(), State::Live);
        released.send(()).unwrap();
        client.disconnect();
        assert!(client.presence().unwrap().projection().snapshot().is_none());
        server.await.unwrap();
    });
}

#[test]
fn document_and_presence_must_validate_the_same_runtime_epoch_before_readiness() {
    run(async {
        use cate_protocol::presence_rpc::{self as presence, PresenceCursor, PresenceSnapshot};
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let control = accept(&listener).await;
            let (mut read, mut write) = control.into_parts();
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::SUBSCRIBE);
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (id, method, _) = request(&mut read).await;
            assert_eq!(method, presence::POLL);
            reply(
                &mut write,
                id,
                PresenceSnapshot {
                    cursor: PresenceCursor {
                        epoch: EpochId::new("wrong-runtime").unwrap(),
                        revision: 0,
                    },
                    connection: 1,
                    local_device: "1".repeat(64),
                    observed_at_ms: 0,
                    entries: vec![],
                },
            )
            .await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client.enable_presence().unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        let error = loop {
            match client.step().await {
                Ok(_) => assert!(!client.synchronized()),
                Err(error) => break error,
            }
        };
        assert!(matches!(
            error,
            DocumentTransportError::Presence(cate_client::PresenceConnectionIssue::MalformedReply)
        ));
        assert_eq!(client.core().state(), State::Disconnected);
        assert!(client.presence().unwrap().projection().snapshot().is_none());
        assert!(
            client.core().projection().is_some(),
            "document recovery evidence remains available"
        );
        server.await.unwrap();
    });
}

#[test]
fn file_download_survives_cancelled_steps_and_releases_on_the_shared_control_connection() {
    run(async {
        use cate_protocol::file_rpc::{self as files, FilePath};
        let (fixture, listener) = socket_fixture();
        let (entered, mut observed) = oneshot::channel();
        let (open, opened) = oneshot::channel();
        let (released, mut release_seen) = oneshot::channel();
        let payload = vec![37; 2 * 1024 * 1024 + 17];
        let expected = payload.clone();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::SUBSCRIBE);
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let file = loop {
                let (id, method, params) = request(&mut read).await;
                if method == files::READ {
                    break (id, params);
                }
                assert_eq!(method, rpc::POLL);
            };
            assert_eq!(file.1["path"]["path"], "file");
            let handle = BulkHandle {
                ticket: BulkTicket::from_bytes([42; 16]),
                descriptor: BulkDescriptor {
                    id: 4,
                    length: payload.len() as u64,
                    sha256: Sha256::digest(&payload).into(),
                },
            };
            reply(&mut write, file.0, &handle).await;
            let bulk = accept(&listener).await;
            assert_eq!(bulk.peer_bulk(), Some(&handle));
            let (bulk_read, bulk_write) = bulk.into_parts();
            BulkChannel::from_parts(bulk_read, bulk_write)
                .unwrap()
                .send(
                    GatedSource {
                        bytes: io::Cursor::new(payload),
                        entered: Some(entered),
                        open: Some(opened),
                    },
                    handle.descriptor.clone(),
                    BulkTransferLimits {
                        max_bytes: u64::from(files::MAX_FILE_READ_BYTES),
                        idle_timeout: Duration::from_secs(3),
                    },
                    pending(),
                )
                .await
                .unwrap();
            loop {
                let (id, method, params) = request(&mut read).await;
                if method == files::RELEASE {
                    assert_eq!(
                        serde_json::from_value::<BulkHandle>(params).unwrap(),
                        handle
                    );
                    reply(&mut write, id, true).await;
                    released.send(()).unwrap();
                    break;
                }
                assert_eq!(method, rpc::POLL);
            }
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        let id = client
            .read_file(FilePath::Utf8("file".into()), files::MAX_FILE_READ_BYTES)
            .unwrap();
        loop {
            tokio::select! { result=&mut observed=>{result.unwrap();break;},result=client.step()=>{result.unwrap();} }
        }
        assert!(
            timeout(Duration::from_millis(20), client.step())
                .await
                .is_err()
        );
        open.send(()).unwrap();
        let result = loop {
            if let Some(result) = client.take_file_result() {
                break result;
            }
            client.step().await.unwrap();
        };
        assert_eq!(result.read, id);
        assert_eq!(result.result.unwrap().bytes, expected);
        assert_eq!(client.core().state(), State::Live);
        loop {
            tokio::select! { result=&mut release_seen=>{result.unwrap();break;},result=client.step()=>{result.unwrap();} }
        }
        client.disconnect();
        server.await.unwrap();
    });
}

#[test]
fn file_deadline_retries_exactly_without_expiring_the_document_and_ignores_late_responses() {
    run(async {
        use cate_protocol::file_rpc::{self as files, FilePath};
        let (fixture, listener) = socket_fixture();
        let (entered, observed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (first, params) = loop {
                let (id, method, params) = request(&mut read).await;
                if method == files::READ {
                    break (id, params);
                }
                assert_eq!(method, rpc::POLL);
            };
            entered.send(()).unwrap();
            assert!(
                matches!(read.next_frame().await.unwrap(),Some(Frame::Control(Message::Cancel { id })) if id==first)
            );
            let (second, method, retry) = request(&mut read).await;
            assert_eq!(method, files::READ);
            assert!(second > first);
            assert_eq!(params, retry);
            let handle = BulkHandle {
                ticket: BulkTicket::from_bytes([43; 16]),
                descriptor: BulkDescriptor {
                    id: 5,
                    length: 3,
                    sha256: Sha256::digest(b"raw").into(),
                },
            };
            reply(&mut write, first, &handle).await;
            reply(&mut write, second, &handle).await;
            let bulk = accept(&listener).await;
            let (br, bw) = bulk.into_parts();
            BulkChannel::from_parts(br, bw)
                .unwrap()
                .send(
                    io::Cursor::new(b"raw"),
                    handle.descriptor,
                    BulkTransferLimits {
                        max_bytes: 3,
                        idle_timeout: Duration::from_secs(3),
                    },
                    pending(),
                )
                .await
                .unwrap();
            let (id, method, _) = request(&mut read).await;
            assert_eq!(method, files::RELEASE);
            reply(&mut write, id, true).await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.read_file(FilePath::Utf8("file".into()), 3).unwrap();
        let mut sent = 0;
        while sent < 2 {
            if client.step().await.unwrap() == Progress::Sent {
                sent += 1;
            }
        }
        observed.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(client.step().await.unwrap(), Progress::FileDeadline);
        tokio::time::resume();
        assert_eq!(client.core().state(), State::Live);
        let result = loop {
            if let Some(result) = client.take_file_result() {
                break result;
            }
            client.step().await.unwrap();
        };
        assert_eq!(result.result.unwrap().bytes, b"raw");
        loop {
            if client.step().await.unwrap() == Progress::FileReceived {
                break;
            }
        }
        client.disconnect();
        server.await.unwrap();
    });
}

#[test]
fn directory_navigation_cancels_retired_pages_and_orders_close_before_latest_path() {
    run(async {
        use cate_client::DirectoryState;
        use cate_protocol::file_rpc::{
            self as files, FileEntry, FileEntryKind, FileListPage, FilePath,
        };
        let (fixture, listener) = socket_fixture();
        let (entered, mut observed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (old, params) = loop {
                let (id, method, params) = request(&mut read).await;
                if method == files::LIST {
                    break (id, params);
                }
                assert_eq!(method, rpc::POLL);
            };
            entered.send(()).unwrap();
            assert!(
                matches!(read.next_frame().await.unwrap(),Some(Frame::Control(Message::Cancel {id})) if id==old)
            );
            let (close, method, closed) = request(&mut read).await;
            assert_eq!(method, files::CLOSE_LISTING);
            assert_eq!(closed["listing"], params["listing"]);
            let page = |listing| FileListPage {
                listing,
                page: 1,
                entries: vec![FileEntry {
                    name: FilePath::UnixBytes(b"file".to_vec()),
                    kind: FileEntryKind::File,
                }],
                complete: true,
            };
            reply(&mut write, old, page(params["listing"].as_u64().unwrap())).await;
            reply(&mut write, close, false).await;
            let (id, method, latest) = request(&mut read).await;
            assert_eq!(method, files::LIST);
            assert_eq!(latest["path"]["path"], "latest");
            reply(&mut write, id, page(latest["listing"].as_u64().unwrap())).await;
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, files::CLOSE_LISTING);
            assert_eq!(params["listing"], latest["listing"]);
            reply(&mut write, id, true).await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client
            .open_directory(
                cate_desktop::FilesView::new(1),
                FilePath::Utf8("old".into()),
            )
            .unwrap();
        loop {
            tokio::select! {result=&mut observed=>{result.unwrap();break;},result=client.step()=>{result.unwrap();}}
        }
        client
            .open_directory(
                cate_desktop::FilesView::new(1),
                FilePath::Utf8("superseded".into()),
            )
            .unwrap();
        let latest = client
            .open_directory(
                cate_desktop::FilesView::new(1),
                FilePath::Utf8("latest".into()),
            )
            .unwrap();
        let page = loop {
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                break page;
            }
            client.step().await.unwrap();
        };
        assert_eq!(page.listing, latest);
        assert_eq!(page.path, FilePath::Utf8("latest".into()));
        assert_eq!(client.core().state(), State::Live);
        client.close_directory(cate_desktop::FilesView::new(1));
        while client
            .directories(cate_desktop::FilesView::new(1))
            .unwrap()
            .state()
            != DirectoryState::Idle
        {
            client.step().await.unwrap();
        }
        client.disconnect();
        server.await.unwrap();
    });
}

#[test]
fn directory_watch_capacity_retries_the_same_listing_through_the_control_timer() {
    use cate_client::DirectoryState;
    use cate_protocol::{
        RpcError, RpcErrorCode,
        file_rpc::{self as files, FileListPage, FileListingNotice, FilePath},
    };

    run(async {
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, rpc::SUBSCRIBE);
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            assert_eq!(request(&mut read).await.1, rpc::POLL);
            let (id, method, params) = request(&mut read).await;
            assert_eq!(method, files::LIST);
            let listing = params["listing"].as_u64().unwrap();
            reply(
                &mut write,
                id,
                FileListPage {
                    listing,
                    page: 1,
                    entries: vec![],
                    complete: true,
                },
            )
            .await;
            let (watch, method, params) = request(&mut read).await;
            assert_eq!(method, files::WATCH_LISTING);
            assert_eq!(params["listing"], listing);
            write
                .enqueue(&Frame::Control(Message::Response {
                    id: watch,
                    reply: Reply::Error(RpcError {
                        code: RpcErrorCode::ResourceExhausted,
                        message: "watch capacity".into(),
                    }),
                }))
                .unwrap();
            write.flush().await.unwrap();
            assert!(
                timeout(Duration::from_millis(25), read.next_frame())
                    .await
                    .is_err()
            );
            let (retry, method, repeated) = request(&mut read).await;
            assert!(retry > watch);
            assert_eq!(method, files::WATCH_LISTING);
            assert_eq!(repeated, params);
            reply(&mut write, retry, FileListingNotice { changed: true }).await;
            assert!(read.next_frame().await.unwrap().is_none());
        });

        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.set_directory_watch_enabled(cate_desktop::FilesView::new(1), true);
        let listing = client
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        let mut paused = false;
        while client
            .directories(cate_desktop::FilesView::new(1))
            .unwrap()
            .invalidated_listing()
            .is_none()
        {
            client.step().await.unwrap();
            assert!(
                client
                    .take_directory_failure(cate_desktop::FilesView::new(1))
                    .is_none()
            );
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                assert_eq!(page.listing, listing);
                assert!(page.page.complete);
            }
            if client
                .directories(cate_desktop::FilesView::new(1))
                .unwrap()
                .watch_retry()
                .is_some()
            {
                assert_eq!(
                    client
                        .directories(cate_desktop::FilesView::new(1))
                        .unwrap()
                        .state(),
                    DirectoryState::Ready { complete: true }
                );
                paused = true;
            }
        }
        assert!(paused);
        assert_eq!(
            client
                .directories(cate_desktop::FilesView::new(1))
                .unwrap()
                .invalidated_listing(),
            Some(listing)
        );
        client.disconnect();
        server.await.unwrap();
    });
}

#[test]
fn directory_deadline_retries_the_exact_page_without_expiring_the_shared_document() {
    run(async {
        use cate_client::DirectoryState;
        use cate_protocol::file_rpc::{self as files, FileListPage, FilePath};
        let (fixture, listener) = socket_fixture();
        let (entered, observed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (first, params) = loop {
                let (id, method, params) = request(&mut read).await;
                if method == files::LIST {
                    break (id, params);
                }
                assert_eq!(method, rpc::POLL);
            };
            entered.send(()).unwrap();
            assert!(
                matches!(read.next_frame().await.unwrap(),Some(Frame::Control(Message::Cancel {id}))if id==first)
            );
            let (second, method, retry) = request(&mut read).await;
            assert_eq!(method, files::LIST);
            assert_eq!(params, retry);
            assert!(second > first);
            let page = FileListPage {
                listing: params["listing"].as_u64().unwrap(),
                page: 1,
                entries: vec![],
                complete: true,
            };
            reply(&mut write, first, &page).await;
            reply(&mut write, second, page).await;
            let (id, method, _) = request(&mut read).await;
            assert_eq!(method, files::CLOSE_LISTING);
            reply(&mut write, id, true).await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        let mut sent = 0;
        while sent < 2 {
            if client.step().await.unwrap() == Progress::Sent {
                sent += 1;
            }
        }
        observed.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(client.step().await.unwrap(), Progress::DirectoryDeadline);
        tokio::time::resume();
        assert_eq!(client.core().state(), State::Live);
        let page = loop {
            if let Some(page) = client.take_directory_page(cate_desktop::FilesView::new(1)) {
                break page;
            }
            client.step().await.unwrap();
        };
        assert!(page.page.complete);
        assert!(page.page.entries.is_empty());
        client.close_directory(cate_desktop::FilesView::new(1));
        while client
            .directories(cate_desktop::FilesView::new(1))
            .unwrap()
            .state()
            != DirectoryState::Idle
        {
            client.step().await.unwrap();
        }
        client.disconnect();
        server.await.unwrap();
    });
}

fn trust_state(
    revision: u64,
    trusted: bool,
    decided: bool,
) -> cate_protocol::trust_rpc::TrustSnapshot {
    cate_protocol::trust_rpc::TrustSnapshot {
        cursor: cate_protocol::trust_rpc::TrustCursor {
            epoch: EpochId::new("epoch").unwrap(),
            revision,
        },
        trusted,
        decided,
        health: cate_protocol::trust_rpc::TrustHealth::Ready,
    }
}
#[test]
fn trust_resolution_gates_workspace_readiness_and_an_explicit_decline_keeps_it_untrusted() {
    run(async {
        use cate_protocol::trust_rpc as trust;
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (id, method, _) = request(&mut read).await;
            assert_eq!(method, trust::SNAPSHOT);
            reply(&mut write, id, trust_state(0, false, false)).await;
            let mut poll = None;
            loop {
                let (id, method, params) = request(&mut read).await;
                if method == trust::POLL {
                    poll = Some(id);
                } else if method == trust::CHANGE {
                    assert_eq!(params["trusted"], false);
                    assert_eq!(params["expected"]["revision"], 0);
                    reply(&mut write, id, trust_state(2, false, true)).await;
                    reply(&mut write, poll.unwrap(), trust_state(2, false, true)).await;
                    break;
                } else {
                    assert_eq!(method, rpc::POLL);
                }
            }
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client.enable_trust().unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        while client.trust().unwrap().state() != cate_client::TrustState::AwaitingDecision {
            client.step().await.unwrap();
        }
        assert!(!client.synchronized());
        assert!(!client.workspace_ready());
        client.decide_trust(false).unwrap();
        while !client.workspace_ready() {
            client.step().await.unwrap();
        }
        assert_eq!(
            client.trust().unwrap().state(),
            cate_client::TrustState::Untrusted
        );
        assert!(!client.take_trust_result().unwrap().result.unwrap().trusted);
        client.disconnect();
        assert!(client.trust().unwrap().snapshot().is_none());
        server.await.unwrap();
    });
}
#[test]
fn busy_trust_snapshots_use_the_owned_retry_timer_without_extra_control_connections() {
    run(async {
        use cate_protocol::{RpcError, RpcErrorCode, trust_rpc as trust};
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (id, method, _) = request(&mut read).await;
            assert_eq!(method, trust::SNAPSHOT);
            write
                .enqueue(&Frame::Control(Message::Response {
                    id,
                    reply: Reply::Error(RpcError {
                        code: RpcErrorCode::ResourceExhausted,
                        message: "busy".into(),
                    }),
                }))
                .unwrap();
            write.flush().await.unwrap();
            loop {
                let (id, method, _) = request(&mut read).await;
                if method == trust::SNAPSHOT {
                    reply(&mut write, id, trust_state(0, false, true)).await;
                    break;
                }
                assert_eq!(method, rpc::POLL);
            }
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client.enable_trust().unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        let mut retried = false;
        while !client.workspace_ready() {
            if client.step().await.unwrap() == Progress::TrustRetry {
                retried = true;
            }
        }
        assert!(retried);
        assert_eq!(
            client.trust().unwrap().state(),
            cate_client::TrustState::Untrusted
        );
        client.disconnect();
        server.await.unwrap();
    });
}
#[test]
fn a_trust_epoch_mismatch_disconnects_without_losing_document_recovery_evidence() {
    run(async {
        use cate_protocol::trust_rpc as trust;
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let (id, method, _) = request(&mut read).await;
            assert_eq!(method, trust::SNAPSHOT);
            let mut state = trust_state(0, true, true);
            state.cursor.epoch = EpochId::new("other-runtime").unwrap();
            reply(&mut write, id, state).await;
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client.enable_trust().unwrap();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        let failure = loop {
            match client.step().await {
                Ok(_) => assert!(!client.workspace_ready()),
                Err(error) => break error,
            }
        };
        assert!(matches!(
            failure,
            DocumentTransportError::Trust(cate_client::TrustConnectionIssue::MalformedReply)
        ));
        assert_eq!(client.core().state(), State::Disconnected);
        assert!(client.core().projection().is_some());
        assert!(client.trust().unwrap().snapshot().is_none());
        server.await.unwrap();
    });
}

fn terminal_catalog_fixture() -> cate_protocol::terminal_rpc::TerminalCatalog {
    use cate_protocol::{terminal_rpc::*, terminal_screen::*};
    TerminalCatalog {
        epoch: EpochId::new("epoch").unwrap(),
        terminals: vec![TerminalInfo {
            cursor: Cursor {
                viewport: 0,
                epoch: EpochId::new("epoch").unwrap(),
                terminal: 7,
                revision: 1,
            },
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            blocked: false,
            exit: None,
            foreground: None,
            clipboard: None,
        }],
    }
}
#[test]
fn terminal_discovery_and_zero_acceptance_use_owned_absolute_timers_across_canceled_steps() {
    run(async {
        use cate_protocol::{RpcError, RpcErrorCode, RpcMethod, terminal_rpc as terminal};
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let mut first_list = None;
            let mut zero_at = None;
            let mut control = 0;
            loop {
                let (id, method, params) = request(&mut read).await;
                if method == rpc::POLL {
                    continue;
                }
                if method == terminal::LIST {
                    if let Some(at) = first_list {
                        assert!(Instant::now().duration_since(at) >= Duration::from_millis(80));
                        reply(&mut write, id, terminal_catalog_fixture()).await;
                    } else {
                        first_list = Some(Instant::now());
                        write
                            .enqueue(&Frame::Control(Message::Response {
                                id,
                                reply: Reply::Error(RpcError {
                                    code: RpcErrorCode::ResourceExhausted,
                                    message: "busy".into(),
                                }),
                            }))
                            .unwrap();
                        write.flush().await.unwrap();
                    }
                    continue;
                }
                assert_eq!(method, terminal::CONTROL);
                let command = terminal::Control::decode_params(params).unwrap();
                control += 1;
                assert_eq!(command.sequence, control);
                let terminal::TerminalAction::Input { bytes } = &command.action else {
                    panic!("unexpected resize")
                };
                let accepted = match control {
                    1 => {
                        assert_eq!(bytes, b"abc");
                        1
                    }
                    2 => {
                        assert_eq!(bytes, b"bc");
                        zero_at = Some(Instant::now());
                        0
                    }
                    3 => {
                        assert_eq!(bytes, b"bc");
                        assert!(zero_at.unwrap().elapsed() >= Duration::from_millis(80));
                        2
                    }
                    _ => panic!("extra control"),
                };
                reply(
                    &mut write,
                    id,
                    terminal::TerminalAck {
                        epoch: command.epoch,
                        sequence: command.sequence,
                        terminal: command.terminal,
                        outcome: terminal::TerminalOutcome::Input { accepted },
                    },
                )
                .await;
                if control == 3 {
                    break;
                }
            }
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.refresh_terminals().unwrap();
        timeout(Duration::from_secs(2), async {
            while client.terminals().catalog().is_none() {
                if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                    event.unwrap();
                }
            }
        })
        .await
        .unwrap();
        let intent = client.terminal_input(7, b"abc".to_vec()).unwrap();
        let result = timeout(Duration::from_secs(2), async {
            loop {
                if let Some(result) = client.take_terminal_result() {
                    break result;
                }
                if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                    event.unwrap();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(result.intent, intent);
        assert_eq!(result.accepted, 3);
        assert_eq!(result.result, Ok(()));
        assert!(!result.uncertain);
        assert_eq!(client.core().state(), State::Live);
        let canceled = client
            .resize_terminal(7, terminal_catalog_fixture().terminals[0].size)
            .unwrap();
        assert!(client.cancel_terminal(canceled));
        assert_eq!(
            client.take_terminal_result().unwrap().result,
            Err(cate_client::TerminalFailure::Canceled)
        );
        client.disconnect();
        server.await.unwrap();
    });
}
#[test]
fn terminal_deadlines_retry_exactly_then_disconnect_unknown_input_without_losing_document() {
    run(async {
        use cate_protocol::{RpcMethod, terminal_rpc as terminal};
        let (fixture, listener) = socket_fixture();
        let (entered, mut observed) = tokio::sync::mpsc::channel(3);
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let mut first = None;
            let mut old = None;
            let mut attempts = 0;
            while let Some(Frame::Control(message)) = read.next_frame().await.unwrap() {
                let Message::Request { id, method, params } = message else {
                    assert!(matches!(message, Message::Cancel { .. }));
                    continue;
                };
                if method == rpc::POLL {
                    continue;
                }
                if method == terminal::LIST {
                    reply(&mut write, id, terminal_catalog_fixture()).await;
                    continue;
                }
                assert_eq!(method, terminal::CONTROL);
                let command = terminal::Control::decode_params(params.clone()).unwrap();
                assert_eq!(command.sequence, 1);
                if let Some(first) = &first {
                    assert_eq!(&params, first);
                } else {
                    first = Some(params);
                }
                if let Some(old) = old {
                    reply(
                        &mut write,
                        old,
                        terminal::TerminalAck {
                            epoch: command.epoch,
                            sequence: 1,
                            terminal: 7,
                            outcome: terminal::TerminalOutcome::Input { accepted: 1 },
                        },
                    )
                    .await;
                }
                old = Some(id);
                attempts += 1;
                entered.send(attempts).await.unwrap();
            }
            assert_eq!(attempts, 3);
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.refresh_terminals().unwrap();
        while client.terminals().catalog().is_none() {
            client.step().await.unwrap();
        }
        client.terminal_input(7, vec![1]).unwrap();
        for attempt in 1..=3 {
            loop {
                tokio::select! {seen=observed.recv()=>{assert_eq!(seen,Some(attempt));break;},event=client.step()=>{event.unwrap();}}
            }
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(6)).await;
            let event = client.step().await;
            tokio::time::resume();
            if attempt < 3 {
                assert_eq!(event.unwrap(), Progress::TerminalDeadline);
                assert_eq!(client.core().state(), State::Live);
            } else {
                assert!(matches!(
                    event,
                    Err(DocumentTransportError::Terminal(
                        cate_client::TerminalConnectionIssue::DeadlineExceeded
                    ))
                ));
            }
        }
        assert_eq!(client.core().state(), State::Disconnected);
        assert!(client.core().projection().is_some());
        let result = client.take_terminal_result().unwrap();
        assert_eq!(result.accepted, 0);
        assert!(result.uncertain);
        assert_eq!(
            result.result,
            Err(cate_client::TerminalFailure::Disconnected)
        );
        server.await.unwrap();
    });
}

fn session_catalog_fixture() -> cate_protocol::terminal_rpc::SessionCatalog {
    use cate_protocol::terminal_rpc::*;
    SessionCatalog {
        epoch: snapshot().epoch,
        sessions: vec![SessionInfo {
            id: SessionId {
                epoch: snapshot().epoch,
                panel: PanelId::new("fixture-terminal").unwrap(),
                generation: 1,
            },
            state: SessionState::Running,
            terminal: Some(7),
            launch_operation: 1,
            stop_operation: 0,
            continue_operation: 0,
            can_continue: false,
            can_resume_agent: false,
        }],
    }
}

#[test]
fn accepted_shell_launch_refreshes_both_catalogs_without_a_canvas_tick() {
    run(async {
        use cate_client::SessionActionOutcome;
        use cate_protocol::{RpcMethod, file_rpc::FilePath, terminal_rpc as terminal};

        let (fixture, listener) = socket_fixture();
        let running = session_catalog_fixture();
        let mut idle = running.clone();
        idle.sessions[0].state = terminal::SessionState::Idle;
        idle.sessions[0].terminal = None;
        idle.sessions[0].launch_operation = 0;
        let observed = idle.sessions[0].id.clone();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let mut started = false;
            while let Some(Frame::Control(Message::Request { id, method, params })) =
                read.next_frame().await.unwrap()
            {
                match method.as_str() {
                    rpc::POLL => {}
                    terminal::SESSIONS => {
                        reply(&mut write, id, if started { &running } else { &idle }).await;
                    }
                    terminal::SHELL => {
                        assert!(!started);
                        started = true;
                        let command = terminal::Shell::decode_params(params).unwrap();
                        reply(
                            &mut write,
                            id,
                            terminal::ShellLaunchReply {
                                resolution: terminal::ShellResolution {
                                    program: FilePath::Utf8("/bin/sh".into()),
                                    source: terminal::ShellSource::Fallback { index: 0 },
                                    preferred_rejection: Some(terminal::ShellRejection::Missing),
                                },
                                launch: terminal::LaunchReply {
                                    session: command.session,
                                    operation: command.operation,
                                    outcome: terminal::LaunchOutcome::Started { terminal: 7 },
                                },
                                login_capture: None,
                            },
                        )
                        .await;
                    }
                    terminal::LIST if started => {
                        reply(&mut write, id, terminal_catalog_fixture()).await;
                    }
                    _ => panic!("unexpected request {method}"),
                }
            }
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let action = client
            .launch_terminal_shell(terminal::ShellLaunchRequest {
                session: observed.clone(),
                operation: 1,
                size: terminal_catalog_fixture().terminals[0].size,
                history_lines: 0,
                palette: terminal::LaunchPalette {
                    ansi: [[0; 3]; 16],
                    foreground: [255; 3],
                    background: [0; 3],
                    cursor: [255; 3],
                },
            })
            .unwrap();
        assert!(client.terminal_sessions().catalog().is_none());
        let result = loop {
            if let Some(result) = client.take_terminal_action_result() {
                break result;
            }
            client.step().await.unwrap();
        };
        assert_eq!(result.action, action);
        assert!(matches!(
            result.result,
            Ok(SessionActionOutcome::Shell {
                outcome: terminal::LaunchOutcome::Started { terminal: 7 },
                ..
            })
        ));
        timeout(Duration::from_secs(3), async {
            while client.terminal_sessions().catalog().is_none()
                || client.terminals().catalog().is_none()
            {
                client.step().await.unwrap();
            }
        })
        .await
        .expect("the launch receipt requests both fresh catalogs");
        let session = &client.terminal_sessions().catalog().unwrap().sessions[0];
        assert_eq!(session.id, observed);
        assert_eq!(session.state, terminal::SessionState::Running);
        assert_eq!(session.terminal, Some(7));
        assert_eq!(
            client.terminals().catalog().unwrap().terminals[0]
                .cursor
                .terminal,
            7
        );
        client.disconnect();
        server.await.unwrap();
    });
}

#[test]
fn session_stop_busy_and_pending_timers_survive_canceled_steps_on_the_shared_connection() {
    run(async {
        use cate_protocol::{RpcError, RpcErrorCode, RpcMethod, terminal_rpc as terminal};
        let (fixture, listener) = socket_fixture();
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let mut previous = None;
            let mut first = None;
            let mut attempts = 0;
            loop {
                let (id, method, params) = request(&mut read).await;
                if method == rpc::POLL {
                    continue;
                }
                if method == terminal::SESSIONS {
                    reply(&mut write, id, session_catalog_fixture()).await;
                    continue;
                }
                assert_eq!(method, terminal::STOP);
                let command = terminal::Stop::decode_params(params.clone()).unwrap();
                if let Some(first) = &first {
                    assert_eq!(first, &params);
                } else {
                    first = Some(params);
                }
                attempts += 1;
                if let Some(at) = previous {
                    assert!(
                        Instant::now().duration_since(at)
                            >= Duration::from_millis(if attempts == 2 { 80 } else { 220 })
                    );
                }
                previous = Some(Instant::now());
                if attempts == 1 {
                    write
                        .enqueue(&Frame::Control(Message::Response {
                            id,
                            reply: Reply::Error(RpcError {
                                code: RpcErrorCode::ResourceExhausted,
                                message: "busy".into(),
                            }),
                        }))
                        .unwrap();
                    write.flush().await.unwrap();
                } else {
                    reply(
                        &mut write,
                        id,
                        terminal::StopReply {
                            session: command.session,
                            operation: command.operation,
                            outcome: if attempts == 2 {
                                terminal::StopOutcome::Pending
                            } else {
                                terminal::StopOutcome::Stopped {
                                    terminal: 7,
                                    exit: cate_protocol::screen_rpc::ScreenExit {
                                        code: Some(0),
                                        signal: None,
                                    },
                                }
                            },
                        },
                    )
                    .await;
                }
                if attempts == 3 {
                    break;
                }
            }
            while read.next_frame().await.unwrap().is_some() {}
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let action = client
            .stop_terminal(terminal::StopRequest {
                session: session_catalog_fixture().sessions.remove(0).id,
                operation: 1,
                discard: true,
            })
            .unwrap();
        let result = timeout(Duration::from_secs(3), async {
            loop {
                if let Some(result) = client.take_terminal_action_result() {
                    break result;
                }
                if let Ok(event) = timeout(Duration::from_millis(2), client.step()).await {
                    assert_ne!(event.unwrap(), Progress::Received);
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(result.action, action);
        assert!(!result.uncertain);
        assert!(matches!(
            result.result,
            Ok(cate_client::SessionActionOutcome::Stop(
                terminal::StopOutcome::Stopped { terminal: 7, .. }
            ))
        ));
        assert_eq!(client.core().state(), State::Live);
        client.disconnect();
        server.await.unwrap();
    });
}

#[test]
fn session_deadlines_preserve_unknown_stop_for_explicit_recovery_and_keep_document_live() {
    run(async {
        use cate_protocol::{RpcMethod, terminal_rpc as terminal};
        let (fixture, listener) = socket_fixture();
        let (entered, mut observed) = tokio::sync::mpsc::channel(3);
        let server = tokio::spawn(async move {
            let (mut read, mut write) = accept(&listener).await.into_parts();
            let (id, _, params) = request(&mut read).await;
            reply(
                &mut write,
                id,
                DocumentRpcResult::Value(DocumentSubscribed {
                    subscription: params["subscription"].as_u64().unwrap(),
                    snapshot: snapshot(),
                }),
            )
            .await;
            let mut attempts = 0;
            let mut first = None;
            let mut old = None;
            while let Some(Frame::Control(message)) = read.next_frame().await.unwrap() {
                let Message::Request { id, method, params } = message else {
                    assert!(matches!(message, Message::Cancel { .. }));
                    continue;
                };
                if method == rpc::POLL {
                    continue;
                }
                if method == terminal::SESSIONS {
                    reply(&mut write, id, session_catalog_fixture()).await;
                    continue;
                }
                assert_eq!(method, terminal::STOP);
                let command = terminal::Stop::decode_params(params.clone()).unwrap();
                if let Some(first) = &first {
                    assert_eq!(&params, first);
                } else {
                    first = Some(params);
                }
                if let Some(old) = old {
                    reply(
                        &mut write,
                        old,
                        terminal::StopReply {
                            session: command.session,
                            operation: command.operation,
                            outcome: terminal::StopOutcome::NoProcess,
                        },
                    )
                    .await;
                }
                old = Some(id);
                attempts += 1;
                entered.send(attempts).await.unwrap();
            }
            assert_eq!(attempts, 3);
        });
        let mut client = session();
        client
            .connect(&fixture.root().join("client.sock"), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        client.refresh_terminal_sessions().unwrap();
        while client.terminal_sessions().catalog().is_none() {
            client.step().await.unwrap();
        }
        let action = client
            .stop_terminal(terminal::StopRequest {
                session: session_catalog_fixture().sessions.remove(0).id,
                operation: 1,
                discard: true,
            })
            .unwrap();
        for attempt in 1..=3 {
            loop {
                tokio::select! { seen=observed.recv()=>{ assert_eq!(seen, Some(attempt)); break; }, event=client.step()=>{event.unwrap();} }
            }
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(6)).await;
            let event = client.step().await;
            tokio::time::resume();
            assert_eq!(event.unwrap(), Progress::SessionDeadline);
            assert_eq!(client.core().state(), State::Live);
        }
        let result = client.take_terminal_action_result().unwrap();
        assert_eq!(result.action, action);
        assert!(result.uncertain);
        assert_eq!(
            result.result,
            Err(cate_client::SessionActionFailure::DeadlineExceeded)
        );
        assert_eq!(client.terminal_sessions().recovery(), Some(action));
        client.disconnect();
        server.await.unwrap();
    });
}

/// Settings → Passwords asks the runtime only while open. A runtime composed
/// without a vault answers that saved passwords are unavailable, which the
/// page shows instead of an empty list, and a reconnect lists again.
#[test]
fn saved_passwords_page_lists_through_the_session_and_shows_unavailable_without_a_vault() {
    use cate_client::SavedLogins;

    async fn shown(client: &mut LocalDocumentSession, expected: SavedLogins) {
        loop {
            if client.saved_passwords().unwrap().logins() == &expected {
                return;
            }
            client.step().await.unwrap();
        }
    }

    run(Box::pin(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let (paths, runtime) = start_workspace_fixture(fixture.root()).await;

        let mut client = session();
        assert!(client.saved_passwords().is_none());
        client.open_saved_passwords();
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        shown(&mut client, SavedLogins::Unavailable).await;

        client.disconnect();
        assert_eq!(
            client.saved_passwords().unwrap().logins(),
            &SavedLogins::Loading
        );
        client
            .connect(&paths.socket(), declaration())
            .await
            .unwrap();
        live(&mut client).await;
        shown(&mut client, SavedLogins::Unavailable).await;

        client.close_saved_passwords();
        assert!(client.saved_passwords().is_none());
        client.disconnect();
        stop_workspace_fixture(runtime).await;
    }));
}
