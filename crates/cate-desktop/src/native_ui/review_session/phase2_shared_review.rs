#[path = "phase2_agent_review.rs"]
mod phase2_agent_review;
#[path = "phase2_shared_review_access.rs"]
mod phase2_shared_review_access;

use super::{ReviewAction, ReviewScreen, ReviewSessions};
use cate_client::{DocumentConnectionState, LayoutHistoryDirection, TrustState};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{ClientDeclaration, agent_rpc::EditDiffRequest};
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command, time::Duration};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(8);

pub(super) fn workspace(fixture: &TestRun) -> WorkspacePaths {
    let root = fixture.root().join("Canvas Fixture");
    fs::create_dir(&root).unwrap();
    WorkspacePaths::new(&root, &DataPaths::new(&fixture.root().join("d")).unwrap()).unwrap()
}

pub(super) async fn start_engine(fixture: &TestRun, paths: &WorkspacePaths) -> FixtureProcess {
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a compatible fixture engine");
    let mut runtime = FixtureProcess::spawn(
        Command::new(engine)
            .env_clear()
            .arg("serve")
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .current_dir(fixture.root()),
    )
    .unwrap();
    let ready = runtime.read_json("").await.unwrap();
    assert_eq!(ready["runtime_id"], paths.runtime_id());
    runtime
}

/// Opens or closes the row of the file that `file` names.
pub(super) fn toggle_file(
    review: &mut ReviewSessions,
    client: &mut LocalReconnectSession,
    panel: &PanelId,
    file: &EditDiffRequest,
) {
    let row = review.screen().panel(panel).unwrap().file_row(file);
    review.act(client, panel, ReviewAction::Toggle(row));
}

pub(super) async fn stop_engine(mut runtime: FixtureProcess) {
    let pid = Pid::from_raw(runtime.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(runtime.wait().await.unwrap().success());
}

pub(super) async fn open(
    paths: &WorkspacePaths,
    name: &str,
    key: u8,
    grant: bool,
) -> LocalReconnectSession {
    open_with_trust(paths, name, key, grant.then_some(true), TrustState::Trusted).await
}

async fn open_with_trust(
    paths: &WorkspacePaths,
    name: &str,
    key: u8,
    decision: Option<bool>,
    expected: TrustState,
) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        paths.socket(),
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    timeout(WAIT, async {
        if let Some(trusted) = decision {
            while client.session().core().state() != DocumentConnectionState::Live
                || client.session().trust().unwrap().state() != TrustState::AwaitingDecision
            {
                client.step().await.unwrap();
            }
            client.decide_trust(trusted).unwrap();
        }
        while client.session().core().state() != DocumentConnectionState::Live
            || !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != expected
        {
            client.step().await.unwrap();
        }
    })
    .await
    .expect("desktop client must reach trusted live workspace");
    client
}

pub(super) async fn observe_sequence(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(WAIT, async {
        loop {
            let core = client.session().core();
            assert!(
                core.issue().is_none(),
                "document mutation failed with {:?}",
                core.issue()
            );
            if core
                .projection()
                .is_some_and(|projection| projection.confirmed().sequence == sequence)
            {
                return;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("desktop must observe the next document sequence");
}

async fn settle_review(
    review: &mut ReviewSessions,
    client: &mut LocalReconnectSession,
    panel: &PanelId,
    ready: impl Fn(&ReviewScreen) -> bool,
) {
    timeout(WAIT, async {
        loop {
            review.reconcile(Some(client), std::slice::from_ref(panel), true);
            let screen = review.screen().panel(panel).unwrap();
            assert!(
                screen.error.is_none(),
                "unexpected Review error {:?}",
                screen.error
            );
            if !screen.loading && screen.page.is_some() && ready(screen) {
                return;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("selected Review pane must settle with the expected runtime history");
}

#[tokio::test]
#[ignore = "gap: shared-review-filter-restored-after-undo"]
async fn undoing_a_shared_review_close_restores_its_selected_source_to_both_clients() {
    review_source_survives_close(ReviewRestore::LayoutUndo).await;
}

#[tokio::test]
#[ignore = "gap: shared-review-filter-lost-on-document-reopen"]
async fn recreating_a_shared_review_from_its_record_restores_the_selected_source() {
    review_source_survives_close(ReviewRestore::DocumentInverse).await;
}

enum ReviewRestore {
    LayoutUndo,
    DocumentInverse,
}

async fn review_source_survives_close(restore: ReviewRestore) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    phase2_shared_review_access::git(paths.workspace(), &["init", "-b", "main"]);
    fs::write(paths.workspace().join("a.txt"), b"one\n").unwrap();
    let runtime = start_engine(&fixture, &paths).await;

    let mut a = open(&paths, "review-close-a", 93, true).await;
    let mut b = open(&paths, "review-close-b", 94, false).await;
    let panel = PanelId::new("review-filter").unwrap();
    let terminal = PanelId::new("keep-me").unwrap();
    let stack = DockId::new("main-dock").unwrap();
    let create = |id, kind, title: &str, target| Operation::CreatePanel {
        id,
        panel: Panel {
            kind,
            title: title.into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target,
    };
    a.submit(Batch {
        operations: vec![
            create(
                panel.clone(),
                PanelKind::Review,
                "Review",
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            ),
            create(
                terminal.clone(),
                PanelKind::Terminal,
                "Keep me",
                PlacementTarget::Tab {
                    stack: stack.clone(),
                    index: 1,
                },
            ),
        ],
        discard: Default::default(),
    })
    .unwrap();
    observe_sequence(&mut a, 1).await;
    observe_sequence(&mut b, 1).await;
    let mut review_a = ReviewSessions::default();
    let mut review_b = ReviewSessions::default();
    let has_source = |screen: &ReviewScreen| screen.sources.len() == 1;
    settle_review(&mut review_a, &mut a, &panel, has_source).await;
    settle_review(&mut review_b, &mut b, &panel, has_source).await;
    let source = review_a.screen().panel(&panel).unwrap().sources[0]
        .panel
        .clone();
    assert_eq!(source, terminal);
    review_a.act(&mut a, &panel, ReviewAction::Source(Some(source.clone())));
    settle_review(&mut review_a, &mut a, &panel, has_source).await;
    assert_eq!(
        review_a.screen().panel(&panel).unwrap().source.as_ref(),
        Some(&source)
    );
    let before = a.session().core().projection().unwrap().confirmed().clone();

    a.submit(Batch {
        operations: vec![Operation::RemovePanel { id: panel.clone() }],
        discard: Default::default(),
    })
    .unwrap();
    observe_sequence(&mut a, before.sequence + 1).await;
    observe_sequence(&mut b, before.sequence + 1).await;
    review_a.reconcile(Some(&mut a), &[], true);
    review_b.reconcile(Some(&mut b), &[], true);
    assert!(review_a.screen().panel(&panel).is_none());
    assert!(review_b.screen().panel(&panel).is_none());

    match restore {
        ReviewRestore::LayoutUndo => {
            a.submit_layout_history(LayoutHistoryDirection::Undo).expect(
                "closing Review must register a layout undo action before its source can be restored",
            );
        }
        ReviewRestore::DocumentInverse => {
            // The legacy case also submits the inverse document change explicitly.
            // Restore the exact record and dock position to test the filter independently.
            a.submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: before.document.panels[&panel].clone(),
                    target: PlacementTarget::Tab { stack, index: 0 },
                }],
                discard: Default::default(),
            })
            .unwrap();
        }
    }
    for client in [&mut a, &mut b] {
        observe_sequence(client, before.sequence + 2).await;
        assert_eq!(
            client
                .session()
                .core()
                .projection()
                .unwrap()
                .confirmed()
                .document,
            before.document
        );
    }
    settle_review(&mut review_a, &mut a, &panel, has_source).await;
    settle_review(&mut review_b, &mut b, &panel, has_source).await;
    let after_a = review_a.screen().panel(&panel).unwrap().source.clone();
    let after_b = review_b.screen().panel(&panel).unwrap().source.clone();
    a.stop();
    b.stop();
    stop_engine(runtime).await;
    assert_eq!(
        (after_a, after_b),
        (Some(source.clone()), Some(source)),
        "rolling back the panel close must restore its selected Review source in both sessions"
    );
}

#[tokio::test]
#[ignore = "gap: shared-review-file-reveal-projection"]
async fn opening_a_real_recorded_edit_reveals_its_path_to_the_other_review_client() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let runtime = start_engine(&fixture, &paths).await;
    let panel = PanelId::new("shared-review-file").unwrap();
    let mut seed = open(&paths, "review-history-setup", 95, true).await;
    seed.submit(Batch {
        operations: vec![Operation::CreatePanel {
            id: panel.clone(),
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
    observe_sequence(&mut seed, 1).await;
    seed.stop();
    stop_engine(runtime).await;

    let history_seed = std::env::var_os("CATE_TEST_REVIEW_HISTORY_SEED")
        .expect("inject the agent-edit fixture test binary");
    let seeded = Command::new(history_seed)
        .env_clear()
        .env("CATE_TEST_DESKTOP_FIXTURE_ROOT", fixture.root())
        .args([
            "--ignored",
            "--exact",
            "agent_edit_history::seed_native_desktop_review_history",
        ])
        .current_dir(fixture.root())
        .output()
        .unwrap();
    assert!(
        seeded.status.success(),
        "isolated Review fixture failed with {}\n{}",
        String::from_utf8_lossy(&seeded.stdout),
        String::from_utf8_lossy(&seeded.stderr)
    );

    let runtime = start_engine(&fixture, &paths).await;
    let mut a = open(&paths, "review-file-a", 96, false).await;
    let mut b = open(&paths, "review-file-b", 97, false).await;
    let mut review_a = ReviewSessions::default();
    let mut review_b = ReviewSessions::default();
    let has_history = |screen: &ReviewScreen| {
        screen
            .page
            .as_ref()
            .is_some_and(|page| !page.records.is_empty())
    };
    settle_review(&mut review_a, &mut a, &panel, has_history).await;
    settle_review(&mut review_b, &mut b, &panel, has_history).await;
    let original = review_a
        .screen()
        .panel(&panel)
        .unwrap()
        .page
        .clone()
        .unwrap();
    assert_eq!(
        review_b.screen().panel(&panel).unwrap().page.as_ref(),
        Some(&original)
    );
    let record = &original.records[0];
    let file = &record.files[0];
    let request = EditDiffRequest {
        record: record.id,
        path: file.changed.path.clone(),
        page: 0,
    };
    let row = review_b.screen().panel(&panel).unwrap().file_row(&request);
    assert!(!review_b.screen().panel(&panel).unwrap().folds.is_open(&row));
    toggle_file(&mut review_a, &mut a, &panel, &request);
    settle_review(&mut review_a, &mut a, &panel, |screen| {
        screen.shown_diff(&request).is_some()
    })
    .await;
    let opened = review_a
        .screen()
        .panel(&panel)
        .unwrap()
        .shown_diff(&request)
        .unwrap();
    assert_eq!(opened.file, *file);
    assert!(opened.fragment.is_some());

    let revealed = timeout(WAIT, async {
        loop {
            review_b.reconcile(Some(&mut b), std::slice::from_ref(&panel), true);
            let screen = review_b.screen().panel(&panel).unwrap();
            assert!(screen.error.is_none());
            if screen.folds.is_open(&row) {
                break;
            }
            review_b.observe(&mut b);
            b.step().await.unwrap();
        }
    })
    .await
    .is_ok();
    assert_eq!(b.session().core().state(), DocumentConnectionState::Live);
    let document = &b
        .session()
        .core()
        .projection()
        .unwrap()
        .confirmed()
        .document;
    assert!(!document.panels[&panel].fields.contains_key("focusedFile"));
    a.stop();
    b.stop();
    stop_engine(runtime).await;
    assert!(
        revealed,
        "the peer loaded the same recorded history but did not reveal the edit that A opened"
    );
}
