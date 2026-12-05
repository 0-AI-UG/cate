use super::{
    OpenReviewFile, ReviewAction, ReviewScreen, ReviewSession, ReviewSource, source_label,
};
use cate_client::ReviewDiffRows;
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_model::{
    AgentProvider, Batch, ClientId, DockId, Document, EpochId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, Message, RpcMethod,
    agent_rpc::{
        EditCoverage, EditDiff, EditDiffRequest, EditFile, EditHistory, EditHistoryCursor,
        EditHistoryPage, EditHistoryRequest, MAX_EDIT_HISTORY_PAGE, ReadEditDiff, RecordedEdit,
    },
    file_rpc::FilePath,
    repository_rpc::{ChangeKind, ChangedFile, DiffHunk, DiffSide, FileDiff},
    terminal_rpc::SessionId,
};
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
        provider: AgentProvider::Codex,
        conversation: "fixture".into(),
        turn: None,
        pull_request: None,
        source_title: None,
        matching_commit: None,
        files: (0..21)
            .map(|index| EditFile {
                changed: ChangedFile {
                    path: FilePath::Utf8(format!("file{index}.ts")),
                    previous_path: None,
                    kind: ChangeKind::Added,
                },
                coverage: EditCoverage::Fragment,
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
            page: Some(Arc::new(EditHistoryPage {
                cursor: EditHistoryCursor { epoch, revision: 1 },
                records: vec![record.clone()],
                next: None,
                truncated: false,
                lines: Vec::new(),
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    (panel, client, session, record)
}

#[test]
fn review_history_waits_for_a_reply_without_publishing_an_empty_page() {
    let (panel, mut client, mut session, record) = review();
    let original = session.screen.page.as_ref().unwrap();
    assert_eq!(original.records, [record]);
    assert!(!session.screen.loading);

    session.act(&mut client, &panel, ReviewAction::Refresh);
    assert!(session.screen.loading);
    assert!(session.screen.page.is_none());
    assert!(session.screen.open.is_empty());
    assert!(session.screen.error.is_none());
    assert_eq!(
        client.agent_review().take_request(),
        Some(
            EditHistory::request(
                1,
                &EditHistoryRequest {
                    source: None,
                    before: None,
                    limit: MAX_EDIT_HISTORY_PAGE,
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
    };
    assert_eq!(
        session.screen.page.as_ref().unwrap().records[0].files.len(),
        21
    );
    assert!(session.screen.open.is_empty());
    assert!(client.agent_review().take_request().is_none());

    session.act(&mut client, &panel, ReviewAction::File(request.clone()));
    assert!(session.screen.loading);
    assert!(session.screen.open_file(&request).unwrap().diff.is_none());
    assert_eq!(
        client.agent_review().take_request(),
        Some(ReadEditDiff::request(1, &request).unwrap())
    );
    assert!(client.agent_review().take_request().is_none());

    session.act(&mut client, &panel, ReviewAction::File(request));
    assert!(session.screen.open.is_empty());
    assert!(!session.screen.loading);
    assert_eq!(
        session.screen.page.as_ref().unwrap().records[0].files.len(),
        21
    );
    assert_eq!(
        client.agent_review().take_request(),
        Some(Message::Cancel { id: 1 })
    );
    assert!(client.agent_review().take_request().is_none());
}

#[test]
fn review_page_navigation_switches_to_disjoint_bounded_rows_from_the_captured_diff() {
    let (panel, mut client, mut session, record) = review();
    let file = record.files[0].clone();
    let request = EditDiffRequest {
        record: record.id,
        path: file.changed.path.clone(),
    };
    let first = "first page\n";
    let second = "second page\n";
    let diff = Arc::new(EditDiff {
        file,
        fragment: Some(FileDiff {
            old: DiffSide::Missing,
            new: DiffSide::Text {
                text: format!(
                    "{first}{}{second}{}",
                    "line\n".repeat(199),
                    "line\n".repeat(4799)
                ),
            },
            hunks: Some(vec![DiffHunk {
                old_start: 0,
                old_end: 0,
                new_start: 0,
                new_end: 5000,
            }]),
        }),
    });
    session.screen.open = Arc::new(vec![OpenReviewFile {
        request: request.clone(),
        record: Arc::new(record),
        diff: Some(diff.clone()),
        page: 0,
    }]);
    let rows = ReviewDiffRows::new(diff.fragment.as_ref().unwrap()).unwrap();
    let start = rows.page(session.screen.open_file(&request).unwrap().page);
    assert_eq!(
        (start.total_rows, start.page_count, start.rows.len()),
        (5000, 25, 200)
    );
    assert_eq!(start.rows[0].new.unwrap().text, first);

    session.act(
        &mut client,
        &panel,
        ReviewAction::Rows {
            diff: diff.clone(),
            from: 0,
            to: 1,
        },
    );
    let next = rows.page(session.screen.open_file(&request).unwrap().page);
    assert_eq!(next.rows.len(), 200);
    let line = next.rows[0].new.unwrap();
    assert_eq!((line.number, line.text), (201, second));
    assert!(next.rows.iter().all(|row| row.new.unwrap().text != first));
    assert!(client.agent_review().take_request().is_none());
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
            .page
            .as_ref()
            .unwrap()
            .records
            .iter()
            .all(|edit| edit.source != source)
    );
    session.screen.sources = Arc::new(vec![ReviewSource {
        id: source.clone(),
        label: "Working without edits".into(),
    }]);

    session.act(
        &mut client,
        &review,
        ReviewAction::Source(Some(source.clone())),
    );
    assert_eq!(session.screen.source, Some(source.clone()));
    assert!(session.screen.loading);
    assert_eq!(
        client.agent_review().take_request(),
        Some(
            EditHistory::request(
                1,
                &EditHistoryRequest {
                    source: Some(source),
                    before: None,
                    limit: MAX_EDIT_HISTORY_PAGE,
                },
            )
            .unwrap()
        )
    );
}

#[test]
#[ignore = "gap: review-closed-source-titles"]
fn review_closed_source_uses_the_terminal_title_after_panel_removal() {
    let source = SessionId {
        epoch: EpochId::new("closed-source").unwrap(),
        panel: PanelId::new("terminal").unwrap(),
        generation: 1,
    };
    let title = "Fix checkout races";
    let mut document = Document::default();
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::CreatePanel {
                    id: source.panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: title.into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("terminal-stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(source_label(&document, &source, false), title);
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::RemovePanel {
                    id: source.panel.clone(),
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    assert!(!document.panels.contains_key(&source.panel));

    assert!(
        source_label(&document, &source, true).contains(title),
        "the closed source falls back to its panel ID instead of preserving the recorded title"
    );
}
