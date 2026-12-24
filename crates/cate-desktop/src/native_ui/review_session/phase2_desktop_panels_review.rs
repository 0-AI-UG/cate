use super::{
    DiffState, ReviewAction, ReviewScreen, ReviewSession, ReviewSource, RowKey,
    phase2_shared_review::{observe_sequence, open, start_engine, stop_engine, workspace},
};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_model::{
    AgentProvider, Batch, ClientId, DockId, EpochId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    agent_rpc::{
        EditChanges, EditChangesRequest, EditCheckout, EditCoverage, EditDiff, EditDiffRequest,
        EditFile, EditHistoryCursor, ReadEditChanges, ReadEditDiff, RecordedEdit,
    },
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile, DiffSide, FileDiff},
    terminal_rpc::SessionId,
};
use cate_test_support::TestRun;
use std::{path::PathBuf, sync::Arc};

fn review() -> (PanelId, LocalReconnectSession, ReviewSession, RecordedEdit) {
    let panel = PanelId::new("review").unwrap();
    let epoch = EpochId::new("fixture").unwrap();
    let record = RecordedEdit {
        id: 1,
        source: SessionId {
            epoch: epoch.clone(),
            panel: PanelId::new("terminal").unwrap(),
            generation: 1,
        },
        provider: AgentProvider::Codex.into(),
        conversation: "fixture".into(),
        turn: None,
        pull_request: None,
        source_title: None,
        created_at: None,
        files: (0..21)
            .map(|index| EditFile {
                changed: ChangedFile {
                    path: FilePath::Utf8(format!("file{index}.ts")),
                    previous_path: None,
                    kind: ChangeKind::Added,
                },
                coverage: EditCoverage::Fragment,
                additions: None,
                deletions: None,
                commit: None,
                uncommitted: false,
            })
            .collect(),
    };
    let client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new("review-fixture").unwrap()),
        // Unit-level client fixture. The review queue is inspected without polling the dialer.
        PathBuf::from("review-fixture-unused.sock"),
        ClientDeclaration {
            public_key: vec![1],
            name: "Review fixture".into(),
            features: Vec::new(),
        },
    );
    let session = ReviewSession {
        screen: ReviewScreen {
            panel: Some(panel.clone()),
            records: Arc::new(vec![Arc::new(record.clone())]),
            loaded: true,
            ..Default::default()
        },
        ..Default::default()
    };
    (panel, client, session, record)
}

#[test]
fn a_refresh_keeps_the_list_until_its_reply() {
    let (panel, mut client, mut session, record) = review();
    let shown = [Arc::new(record)];
    assert_eq!(*session.screen.records, shown);
    assert!(!session.screen.loading);

    session.act(&mut client, &panel, ReviewAction::Refresh);
    assert!(session.screen.loading);
    assert!(session.screen.loaded);
    assert_eq!(*session.screen.records, shown);
    assert!(session.screen.error.is_none());
    assert_eq!(
        client.agent_review().take_request(),
        Some(
            ReadEditChanges::request(
                1,
                &EditChangesRequest {
                    checkout: Some(EditCheckout::Primary),
                    after: None,
                    refresh: true,
                },
            )
            .unwrap()
        )
    );
    assert!(client.agent_review().take_request().is_none());
}

#[test]
fn review_lists_all_files_without_loading_diffs_before_expansion() {
    let (panel, mut client, mut session, record) = review();
    let request = EditDiffRequest {
        record: record.id,
        path: FilePath::Utf8("file20.ts".into()),
        page: 0,
    };
    assert_eq!(session.screen.records[0].files.len(), 21);
    assert!(client.agent_review().take_request().is_none());

    let row = session.screen.file_row(&request);
    let edit = RowKey::Edit(request.record, request.path.clone());
    session.act(&mut client, &panel, ReviewAction::Toggle(row.clone()));
    assert!(session.screen.folds.is_open(&row));
    assert_eq!(session.screen.diffs[&edit].state, DiffState::Loading);
    assert_eq!(
        client.agent_review().take_request(),
        Some(ReadEditDiff::request(1, &request).unwrap())
    );
    assert!(client.agent_review().take_request().is_none());

    session.act(&mut client, &panel, ReviewAction::Toggle(row.clone()));
    assert!(!session.screen.folds.is_open(&row));
    assert_eq!(session.screen.records[0].files.len(), 21);
    assert_eq!(
        client.agent_review().take_request(),
        Some(Message::Cancel { id: 1 })
    );
    assert!(client.agent_review().take_request().is_none());
}

#[test]
fn every_open_file_gets_its_diff_and_a_failed_one_fails_alone() {
    let (panel, mut client, mut session, record) = review();
    let requests: Vec<_> = record
        .files
        .iter()
        .map(|file| EditDiffRequest {
            record: record.id,
            path: file.changed.path.clone(),
            page: 0,
        })
        .collect();
    for request in &requests {
        let row = session.screen.file_row(request);
        session.act(&mut client, &panel, ReviewAction::Toggle(row));
    }
    let failed = &requests[3];
    for read in 1..=requests.len() {
        let Some(Message::Request { id, .. }) = client.agent_review().take_request() else {
            panic!("only {read} of the open files are read");
        };
        let (edit, _) = session.in_flight.clone().unwrap();
        let RowKey::Edit(_, path) = &edit else {
            panic!("{edit:?} is no edit");
        };
        let fails = *path == failed.path;
        let reply = if fails {
            Reply::Error(RpcError {
                code: RpcErrorCode::Internal,
                message: "no diff".into(),
            })
        } else {
            let mut files = record.files.iter();
            let diff = EditDiff {
                file: files
                    .find(|file| file.changed.path == *path)
                    .unwrap()
                    .clone(),
                page: 0,
                pages: 1,
                sections: Vec::new(),
                fragment: None,
            };
            ReadEditDiff::reply(&diff).unwrap()
        };
        client.agent_review().receive(id, reply);
        session.take_reply(&mut client, &panel);
        let state = &session.screen.diffs[&edit].state;
        assert_eq!(matches!(state, DiffState::Failed), fails);
        assert_eq!(matches!(state, DiffState::Shown(_)), !fails);
    }
    assert!(session.screen.error.is_none());
    assert_eq!(session.screen.open_edits().len(), 21);

    let edit = RowKey::Edit(failed.record, failed.path.clone());
    session.act(&mut client, &panel, ReviewAction::Reload(edit.clone()));
    assert_eq!(session.screen.diffs[&edit].state, DiffState::Loading);
    assert_eq!(
        client.agent_review().take_request(),
        Some(ReadEditDiff::request(22, failed).unwrap())
    );
}

#[test]
fn review_page_navigation_switches_to_disjoint_bounded_rows_from_the_captured_diff() {
    let (panel, mut client, mut session, record) = review();
    let file = record.files[0].clone();
    let request = EditDiffRequest {
        record: record.id,
        path: file.changed.path.clone(),
        page: 0,
    };
    let diff = Arc::new(EditDiff {
        file,
        page: 0,
        pages: 25,
        sections: Vec::new(),
        fragment: Some(FileDiff {
            old: DiffSide::Missing,
            new: DiffSide::Text {
                text: "line\n".repeat(200),
            },
            hunks: None,
        }),
    });
    let edit = RowKey::Edit(request.record, request.path.clone());
    let row = session.screen.file_row(&request);
    Arc::make_mut(&mut session.screen.folds).toggle(row);
    session.set_diff(edit.clone(), 0, DiffState::Shown(diff));
    session.act(
        &mut client,
        &panel,
        ReviewAction::DiffPage {
            edit: edit.clone(),
            page: 1,
        },
    );
    // The next rows are read then, and only those.
    let next = EditDiffRequest { page: 1, ..request };
    assert_eq!(
        client.agent_review().take_request(),
        Some(ReadEditDiff::request(1, &next).unwrap())
    );
    assert!(client.agent_review().take_request().is_none());
    let open = &session.screen.diffs[&edit];
    assert_eq!((open.page, &open.state), (1, &DiffState::Loading));
}

#[test]
fn review_can_request_a_terminal_source_without_recorded_edits() {
    let (review, mut client, mut session, record) = review();
    let source = SessionId {
        panel: PanelId::new("working-without-edits").unwrap(),
        ..record.source.clone()
    };
    assert!(
        session
            .screen
            .records
            .iter()
            .all(|edit| edit.source != source)
    );
    session.screen.sources = Arc::new(vec![ReviewSource {
        panel: source.panel.clone(),
        label: "Working without edits".into(),
    }]);

    session.act(
        &mut client,
        &review,
        ReviewAction::Source(Some(source.panel.clone())),
    );
    assert_eq!(session.screen.source, Some(source.panel.clone()));
    // The whole history is here: picking a terminal reads nothing.
    assert!(!session.screen.loading);
    assert_eq!(session.screen.shown().count(), 0);
    assert!(client.agent_review().take_request().is_none());
}

#[tokio::test]
async fn review_closed_source_uses_the_terminal_title_after_panel_removal() {
    let fixture = TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
    let paths = workspace(&fixture);
    let runtime = start_engine(&fixture, &paths).await;
    let mut client = open(&paths, "review-closed-title", 110, true).await;
    let (review_panel, _, _, mut record) = review();
    let terminal = record.source.panel.clone();
    let title = "Fix checkout races";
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
    let stack = DockId::new("main-stack").unwrap();
    client
        .submit(Batch {
            operations: vec![
                create(
                    review_panel.clone(),
                    PanelKind::Review,
                    "Agent changes",
                    PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: stack.clone(),
                    },
                ),
                create(
                    terminal.clone(),
                    PanelKind::Terminal,
                    title,
                    PlacementTarget::Tab { stack, index: 1 },
                ),
            ],
            discard: Default::default(),
        })
        .unwrap();
    observe_sequence(&mut client, 1).await;
    client
        .submit(Batch {
            operations: vec![Operation::RemovePanel {
                id: terminal.clone(),
            }],
            discard: Default::default(),
        })
        .unwrap();
    observe_sequence(&mut client, 2).await;
    let snapshot = client.session().core().projection().unwrap().confirmed();
    assert!(!snapshot.document.panels.contains_key(&terminal));
    let epoch = snapshot.epoch.clone();

    record.source.epoch = epoch.clone();
    record.source_title = Some(title.into());
    record.files.truncate(1);
    let closed = record.source.clone();
    let other = SessionId {
        panel: PanelId::new("other").unwrap(),
        ..closed.clone()
    };
    let history = |revision, records| {
        ReadEditChanges::reply(&EditChanges {
            cursor: EditHistoryCursor {
                epoch: epoch.clone(),
                revision,
            },
            records,
            removed: Vec::new(),
            more: false,
        })
        .unwrap()
    };
    let take_history = |client: &mut LocalReconnectSession| {
        let Some(Message::Request { id, method, params }) = client.agent_review().take_request()
        else {
            panic!("expected Review history request");
        };
        assert_eq!(method, ReadEditChanges::SPEC.name);
        assert_eq!(ReadEditChanges::decode_params(params).unwrap().after, None);
        id
    };

    let mut review = ReviewSession::default();
    review.reconcile(Some(&mut client), &review_panel, true);
    let initial = take_history(&mut client);
    let other_record = RecordedEdit {
        id: 2,
        source: other.clone(),
        source_title: Some("Other edits".into()),
        ..record.clone()
    };
    client
        .agent_review()
        .receive(initial, history(2, vec![other_record, record]));
    review.reconcile(Some(&mut client), &review_panel, true);

    review.act(
        &mut client,
        &review_panel,
        ReviewAction::Source(Some(other.panel.clone())),
    );
    let screen = review.screen();
    assert_eq!(screen.source.as_ref(), Some(&other.panel));
    assert!(screen.shown().all(|edit| edit.source == other));
    assert_eq!(screen.shown().count(), 1);
    let row = screen
        .sources
        .iter()
        .find(|row| row.panel == closed.panel)
        .unwrap();
    assert_eq!(row.label, "Fix checkout races");
    let selected = row.panel.clone();
    review.act(
        &mut client,
        &review_panel,
        ReviewAction::Source(Some(selected)),
    );
    let screen = review.screen();
    assert!(screen.shown().all(|edit| edit.source == closed));
    assert_eq!(screen.shown().count(), 1);

    client.stop();
    stop_engine(runtime).await;
}
