#![cfg(unix)]

use cate_client::{
    AgentReviewQuery, AgentReviewReply, DocumentConnectionIssue, DocumentConnectionState,
    TrustState,
};
use cate_desktop::{DocumentTransportError, LocalDocumentSession, LocalReconnectSession};
use cate_engine::EngineConfig;
use cate_model::{
    Batch, CanvasId, ClientId, DockId, NodeId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, Rect, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentSnapshot, RpcErrorCode,
    agent_rpc::{EditHistoryPage, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE},
    repository_rpc::{CommitPreparationRequest, CreateCommitRequest},
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

const WAIT: Duration = Duration::from_secs(8);

struct SharedReview {
    _fixture: TestRun,
    root: PathBuf,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
}

impl SharedReview {
    async fn start(repository: bool) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("alpha.ts"), "export const alpha = 1;\n").unwrap();
        if repository {
            git(&root, &["init", "-b", "trunk"]);
            git(&root, &["add", "--", "alpha.ts"]);
            git(
                &root,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "Review baseline",
                ],
            );
        }
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let a = connect(&config, "review-a", 91).await;
        let b = connect(&config, "review-b", 92).await;
        Self {
            _fixture: fixture,
            root: config.runtime.workspace().to_owned(),
            a,
            b,
            stop,
            server,
        }
    }

    async fn seed(&mut self, kind: PanelKind) {
        self.a
            .submit(Batch {
                operations: vec![
                    Operation::CreatePanel {
                        id: PanelId::new("canvas-shell").unwrap(),
                        panel: Panel {
                            canvas: Some(canvas()),
                            ..panel(PanelKind::Canvas, "Canvas")
                        },
                        target: PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("main").unwrap(),
                        },
                    },
                    Operation::CreatePanel {
                        id: review_panel(),
                        panel: panel(kind, "Shared Review"),
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas(),
                            node: NodeId::new("review-node").unwrap(),
                            stack: DockId::new("review-stack").unwrap(),
                            rect: Rect {
                                x: 80.0,
                                y: 80.0,
                                width: 580.0,
                                height: 420.0,
                            },
                        },
                    },
                ],
                discard: Default::default(),
            })
            .unwrap();
        await_sequence(&mut self.a, 1).await;
        await_sequence(&mut self.b, 1).await;
    }

    async fn assert_empty_review(&mut self) {
        let a = selected_review(&mut self.a).await;
        let b = selected_review(&mut self.b).await;
        assert_eq!(a, b);
        assert_eq!(a.cursor.epoch, confirmed(&self.a).epoch);
        assert!(a.records.is_empty());
        assert!(a.lines.is_empty());
        assert!(a.next.is_none());
        assert!(!a.incomplete);
    }

    async fn finish(self) {
        drop(self.a);
        drop(self.b);
        self.stop.send(()).unwrap();
        timeout(WAIT, self.server).await.unwrap().unwrap();
    }
}

fn canvas() -> CanvasId {
    CanvasId::new("review-canvas").unwrap()
}
fn review_panel() -> PanelId {
    PanelId::new("shared-review").unwrap()
}

fn panel(kind: PanelKind, title: &str) -> Panel {
    Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed with {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

async fn connect(config: &EngineConfig, name: &str, key: u8) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    await_trust(&mut client, TrustState::Trusted).await;
    client
}

fn confirmed(client: &LocalReconnectSession) -> &DocumentSnapshot {
    client.session().core().projection().unwrap().confirmed()
}

async fn await_trust(client: &mut LocalReconnectSession, expected: TrustState) {
    timeout(WAIT, async {
        while client.session().core().state() != DocumentConnectionState::Live
            || !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != expected
        {
            client.step().await.unwrap();
        }
    })
    .await
    .unwrap();
}

async fn await_sequence(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(WAIT, async {
        while confirmed(client).sequence < sequence {
            client.step().await.unwrap();
            assert!(
                client.session().core().issue().is_none(),
                "document edit failed with {:?}",
                client.session().core().issue()
            );
        }
    })
    .await
    .unwrap();
    assert_eq!(confirmed(client).sequence, sequence);
}

async fn selected_review(client: &mut LocalReconnectSession) -> EditHistoryPage {
    let id = review_panel();
    assert_eq!(
        confirmed(client).document.panels[&id].kind,
        PanelKind::Review
    );
    client.agent_review().submit(
        &id,
        AgentReviewQuery::History(EditHistoryRequest {
            checkout: None,
            source: None,
            before: None,
            limit: MAX_EDIT_HISTORY_PAGE,
        }),
    );
    let reply = timeout(WAIT, async {
        loop {
            if let Some(result) = client.agent_review().take_reply(&id) {
                break result.unwrap();
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected selected panel's agent-history result");
    let AgentReviewReply::History(page) = reply else {
        panic!("expected a settled Review history page");
    };
    page
}

#[tokio::test]
async fn both_clients_select_the_same_review_panel_and_read_its_empty_recorded_history_in_git() {
    let mut review = SharedReview::start(true).await;
    review.seed(PanelKind::Review).await;
    assert!(
        review
            .a
            .repository_status()
            .await
            .unwrap()
            .repository_present
    );
    review.assert_empty_review().await;
    review.finish().await;
}

#[tokio::test]
async fn peer_picks_review_for_the_same_surface_in_a_non_repository_and_both_read_empty_history() {
    let mut review = SharedReview::start(false).await;
    review.seed(PanelKind::Surface).await;
    let id = review_panel();
    let before = confirmed(&review.b).document.placements().unwrap()[&id].clone();
    assert_eq!(
        confirmed(&review.b).document.panels[&id].kind,
        PanelKind::Surface
    );
    assert!(
        !review
            .b
            .repository_status()
            .await
            .unwrap()
            .repository_present
    );
    review
        .b
        .submit(Batch {
            operations: vec![Operation::ReplacePanel {
                id: id.clone(),
                panel: panel(PanelKind::Review, "Agent Review"),
            }],
            discard: Default::default(),
        })
        .unwrap();
    await_sequence(&mut review.b, 2).await;
    await_sequence(&mut review.a, 2).await;
    for client in [&review.a, &review.b] {
        assert_eq!(
            confirmed(client).document.placements().unwrap()[&id],
            before
        );
        assert_eq!(
            confirmed(client).document.panels[&id].kind,
            PanelKind::Review
        );
    }
    review.assert_empty_review().await;
    review.finish().await;
}

#[tokio::test]
async fn a_selected_review_does_not_authorize_committing_staged_changes_after_trust_is_withdrawn() {
    let mut review = SharedReview::start(true).await;
    review.seed(PanelKind::Review).await;
    review.assert_empty_review().await;
    fs::write(review.root.join("alpha.ts"), "export const alpha = 2;\n").unwrap();
    git(&review.root, &["add", "--", "alpha.ts"]);
    let head = git(&review.root, &["rev-parse", "HEAD"]);
    let diff = git(&review.root, &["diff", "--cached", "--", "alpha.ts"]);
    let preparation = review
        .a
        .repository_prepare_commit(&CommitPreparationRequest { checkout: None })
        .await
        .unwrap();
    assert_eq!(preparation.staged_files, 1);
    let request = CreateCommitRequest {
        preparation,
        message: "Attempted while reviewing".into(),
    };
    assert!(request.valid());

    review.b.decide_trust(false).unwrap();
    await_trust(&mut review.b, TrustState::Untrusted).await;
    await_trust(&mut review.a, TrustState::Untrusted).await;
    let refused = review
        .a
        .repository_create_commit(&request)
        .await
        .unwrap_err();
    assert!(
        matches!(refused, DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error)) if error.code == RpcErrorCode::Unauthorized)
    );
    assert_eq!(git(&review.root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&review.root, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(
        git(&review.root, &["diff", "--cached", "--", "alpha.ts"]),
        diff
    );
    review.finish().await;
}
