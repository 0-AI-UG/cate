use super::*;
use cate_protocol::{
    Message, Reply, RpcErrorCode, VersionInfo, repository_rpc::CommitPreparationRequest,
};
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use tokio::time::Instant;

fn create_review(client: &mut LocalReconnectSession, id: &PanelId) {
    client
        .submit(Batch {
            operations: vec![Operation::CreatePanel {
                id: id.clone(),
                panel: Panel {
                    kind: PanelKind::Review,
                    title: "Shared Review".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main-stack").unwrap(),
                },
            }],
            discard: Default::default(),
        })
        .unwrap();
}

#[tokio::test]
async fn both_native_review_sessions_settle_without_a_git_repository() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let runtime = start_engine(&fixture, &paths).await;
    assert!(!paths.workspace().join(".git").exists());
    let mut a = open(&paths, "review-non-git-a", 93, true).await;
    let mut b = open(&paths, "review-non-git-b", 94, false).await;
    let panel = PanelId::new("shared-non-repository-review").unwrap();
    create_review(&mut b, &panel);
    observe_sequence(&mut b, 1).await;
    observe_sequence(&mut a, 1).await;

    let mut owner_a = ReviewSessions::default();
    let mut owner_b = ReviewSessions::default();
    settle_review(&mut owner_a, &mut a, &panel, |_| true).await;
    settle_review(&mut owner_b, &mut b, &panel, |_| true).await;
    let left = owner_a.screen().panel(&panel).unwrap();
    let right = owner_b.screen().panel(&panel).unwrap();
    assert!(
        left == right,
        "both clients must see the same settled native Review"
    );
    assert_eq!(left.panel.as_ref(), Some(&panel));
    assert!(left.error.is_none());
    assert!(!left.loading);
    let page = left.page.as_ref().unwrap();
    assert!(page.lines.is_empty() && page.records.is_empty() && page.next.is_none());
    assert!(!a.repository_status().await.unwrap().repository_present);
    assert!(!b.repository_status().await.unwrap().repository_present);

    a.stop();
    b.stop();
    stop_engine(runtime).await;
}

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "private Git command {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

async fn review_commit_request(paths: &WorkspacePaths, panel: &PanelId) -> Reply {
    let socket = connect_local(&paths.socket()).await.unwrap();
    let connection = NegotiatedConnection::connect_client(
        socket,
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![95],
            name: "private-review-dispatch-probe".into(),
            features: vec![],
        },
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    let (mut reader, mut writer) = connection.into_parts();
    writer.enqueue(&Frame::Control(Message::Request {
        id: 1,
        method: "session.op".into(),
        params: serde_json::json!({"panelId": panel, "op": {"kind": "commit", "message": "sneaky"}}),
    })).unwrap();
    writer.flush().await.unwrap();
    let Some(Frame::Control(Message::Response { id: 1, reply })) =
        timeout(WAIT, reader.next_frame()).await.unwrap().unwrap()
    else {
        panic!("native workspace did not answer the exact legacy Review action");
    };
    reply
}

#[tokio::test]
async fn the_review_session_has_no_commit_dispatch_even_when_repository_access_is_trusted() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let root = paths.workspace();
    git(root, &["init", "-b", "main"]);
    fs::write(root.join("a.txt"), b"one\n").unwrap();
    git(root, &["add", "--", "a.txt"]);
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
            "baseline",
        ],
    );
    fs::write(root.join("a.txt"), b"two\n").unwrap();
    git(root, &["add", "--", "a.txt"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let staged = git(root, &["diff", "--cached", "--", "a.txt"]);

    let runtime = start_engine(&fixture, &paths).await;
    let mut a = open_with_trust(
        &paths,
        "review-no-commit-a",
        93,
        Some(false),
        TrustState::Untrusted,
    )
    .await;
    let mut b = open_with_trust(
        &paths,
        "review-no-commit-b",
        94,
        None,
        TrustState::Untrusted,
    )
    .await;
    let panel = PanelId::new("shared-review-no-commit").unwrap();
    create_review(&mut a, &panel);
    observe_sequence(&mut a, 1).await;
    observe_sequence(&mut b, 1).await;
    let mut owner_a = ReviewSessions::default();
    let mut owner_b = ReviewSessions::default();
    owner_a.reconcile(Some(&mut a), std::slice::from_ref(&panel), true);
    owner_b.reconcile(Some(&mut b), std::slice::from_ref(&panel), true);
    assert!(!owner_a.screen().panel(&panel).unwrap().available);
    assert!(!owner_b.screen().panel(&panel).unwrap().available);
    assert!(
        matches!(review_commit_request(&paths, &panel).await, Reply::Error(error)
        if error.code == RpcErrorCode::MethodNotFound)
    );

    a.decide_trust(true).unwrap();
    for client in [&mut a, &mut b] {
        timeout(WAIT, async {
            while client.session().trust().unwrap().state() != TrustState::Trusted {
                client.step().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
    settle_review(&mut owner_a, &mut a, &panel, |_| true).await;
    settle_review(&mut owner_b, &mut b, &panel, |_| true).await;
    owner_a.act(&mut a, &panel, ReviewAction::Refresh);
    settle_review(&mut owner_a, &mut a, &panel, |_| true).await;
    let preparation = b
        .repository_prepare_commit(&CommitPreparationRequest { checkout: None })
        .await
        .unwrap();
    assert_eq!(preparation.staged_files, 1);
    assert!(
        matches!(review_commit_request(&paths, &panel).await, Reply::Error(error)
        if error.code == RpcErrorCode::MethodNotFound)
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(git(root, &["diff", "--cached", "--", "a.txt"]), staged);

    a.stop();
    b.stop();
    stop_engine(runtime).await;
}
