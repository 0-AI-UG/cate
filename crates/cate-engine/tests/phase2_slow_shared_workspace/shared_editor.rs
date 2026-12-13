use super::*;
use cate_client::{
    DocumentConnectionIssue, DocumentConnectionState, EditorCapture, EditorCommand, EditorFailure,
    EditorValue, EditorWatchUpdate,
};
use cate_model::TextEdit;
use cate_protocol::{
    DocumentCommandError, RpcErrorCode,
    file_rpc::{FilePath, text},
};
use tokio::task::JoinHandle;

#[path = "shared_editor/phase2_editor_session.rs"]
mod phase2_editor_session;

struct Pair {
    _fixture: TestRun,
    root: PathBuf,
    socket: PathBuf,
    a: LocalDocumentSession,
    b: LocalDocumentSession,
    halt: oneshot::Sender<()>,
    serving: JoinHandle<io::Result<()>>,
    proxies: JoinSet<()>,
}

fn declaration(key: u8) -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![key],
        name: format!("Shared Editor fixture {key}"),
        features: vec![],
    }
}

async fn connect(session: &mut LocalDocumentSession, socket: &Path, key: u8) {
    timeout(WAIT, async {
        session.connect(socket, declaration(key)).await.unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
    })
    .await
    .expect("native shared editor client did not connect");
}

impl Pair {
    async fn start(slow: bool) -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("notes.md"), b"base\n").unwrap();
        fs::write(root.join("other.md"), b"other\n").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (halt, stopped) = oneshot::channel();
        let serving = tokio::spawn(async move {
            runtime
                .serve(async { stopped.await.unwrap() })
                .await
                .map(|_| ())
        });
        let socket = config.runtime.socket();
        let mut proxies = JoinSet::new();
        let peer_socket = if slow {
            let delayed = fixture.root().join("editor-slow.sock");
            lagged_socket(&delayed, socket.clone(), &mut proxies);
            delayed
        } else {
            socket.clone()
        };
        let mut a = LocalDocumentSession::new(ClientId::new("shared-editor-a").unwrap());
        let mut b = LocalDocumentSession::new(ClientId::new("shared-editor-b").unwrap());
        tokio::join!(
            connect(&mut a, &socket, 81),
            connect(&mut b, &peer_socket, 82)
        );
        Self {
            _fixture: fixture,
            root,
            socket,
            a,
            b,
            halt,
            serving,
            proxies,
        }
    }

    async fn create_editors(&mut self, second: bool) -> Vec<PanelId> {
        let stack = DockId::new("editor-tabs").unwrap();
        let first = PanelId::new("first-editor").unwrap();
        let mut ids = vec![first.clone()];
        let mut operations = vec![Operation::CreatePanel {
            id: first,
            panel: record("notes.md"),
            target: PlacementTarget::Window {
                window: WindowId::main(),
                stack: stack.clone(),
            },
        }];
        if second {
            let second = PanelId::new("second-editor").unwrap();
            ids.push(second.clone());
            operations.push(Operation::CreatePanel {
                id: second,
                panel: record("notes.md"),
                target: PlacementTarget::Tab { stack, index: 1 },
            });
        }
        submit_editor_layout(&mut self.a, operations);
        self.settle(1).await;
        ids
    }

    async fn settle(&mut self, expected: u64) {
        tokio::join!(
            wait_document(&mut self.a, expected),
            wait_document(&mut self.b, expected)
        );
        assert_eq!(confirmed(&self.a), confirmed(&self.b));
    }

    async fn open_notes(&mut self) -> text::Head {
        let (a, b) = tokio::join!(open(&mut self.a, "notes.md"), open(&mut self.b, "notes.md"));
        assert_eq!(a, b);
        assert!(!a.dirty);
        a
    }

    async fn captures(&mut self, head: &text::Head) -> (EditorCapture, EditorCapture) {
        tokio::join!(capture(&mut self.a, head), capture(&mut self.b, head))
    }

    async fn close(mut self) {
        self.a.disconnect();
        self.b.disconnect();
        self.proxies.shutdown().await;
        self.halt.send(()).unwrap();
        timeout(WAIT, self.serving).await.unwrap().unwrap().unwrap();
    }
}

fn record(file: &str) -> Panel {
    Panel {
        kind: PanelKind::Editor,
        title: "Shared Editor".into(),
        canvas: None,
        worktree: None,
        fields: [(
            "filePath".into(),
            serde_json::to_value(FilePath::Utf8(file.into())).unwrap(),
        )]
        .into(),
    }
}

fn confirmed(session: &LocalDocumentSession) -> &DocumentSnapshot {
    session.core().projection().unwrap().confirmed()
}

fn submit_editor_layout(session: &mut LocalDocumentSession, operations: Vec<Operation>) {
    session
        .submit(Batch {
            operations,
            discard: Default::default(),
        })
        .unwrap();
}

async fn wait_document(session: &mut LocalDocumentSession, sequence: u64) {
    timeout(WAIT, async {
        while confirmed(session).sequence < sequence
            || confirmed(session).durable_through < sequence
            || session
                .core()
                .projection()
                .unwrap()
                .pending()
                .next()
                .is_some()
        {
            session.step().await.unwrap();
            assert!(
                session.core().issue().is_none(),
                "document edit rejected: {:?}",
                session.core().issue()
            );
        }
    })
    .await
    .expect("file-backed Editor records did not settle");
    assert_eq!(confirmed(session).sequence, sequence);
}

async fn command(
    session: &mut LocalDocumentSession,
    command: EditorCommand,
) -> Result<EditorValue, EditorFailure> {
    timeout(WAIT, async {
        loop {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap();
            let result = loop {
                if let Some(result) = session.take_editor_result(cate_desktop::FilesView::new(1)) {
                    break result.outcome;
                }
                session.step().await.unwrap();
            };
            match result {
                Err(EditorFailure::Remote(error))
                    if error.code == RpcErrorCode::Conflict
                        && error.message == "text owner busy" =>
                {
                    sleep(Duration::from_millis(10)).await
                }
                result => return result,
            }
        }
    })
    .await
    .expect("native shared editor command timed out")
}

async fn open(session: &mut LocalDocumentSession, name: &str) -> text::Head {
    let Some(head) = command(
        session,
        EditorCommand::Open(text::Open {
            path: FilePath::Utf8(name.into()),
        }),
    )
    .await
    .unwrap()
    .into_head() else {
        panic!("expected a text head");
    };
    head
}

async fn capture(session: &mut LocalDocumentSession, head: &text::Head) -> EditorCapture {
    let EditorValue::Capture(snapshot) = command(
        session,
        EditorCommand::Capture(text::Buffer {
            buffer: head.buffer,
        }),
    )
    .await
    .unwrap() else {
        panic!("expected a text capture");
    };
    snapshot
}

fn append(head: &text::Head, input: &str) -> EditorCommand {
    EditorCommand::Edit(text::Edit {
        buffer: head.buffer,
        edit: TextEdit {
            expected: head.version.clone(),
            start: head.bytes,
            delete_bytes: 0,
            insert: input.into(),
        },
    })
}

async fn edit(session: &mut LocalDocumentSession, head: &text::Head, input: &str) -> text::Head {
    let Some(head) = command(session, append(head, input))
        .await
        .unwrap()
        .into_head()
    else {
        panic!("expected the edited text head");
    };
    assert!(head.dirty);
    head
}

async fn observed(
    session: &mut LocalDocumentSession,
    mut check: impl FnMut(&text::Head) -> bool,
) -> text::Head {
    timeout(WAIT, async {
        loop {
            match session.take_editor_update(cate_desktop::FilesView::new(1)) {
                Some(EditorWatchUpdate::Head(head)) if check(&head) => return *head,
                Some(EditorWatchUpdate::Ended { reason, .. }) => {
                    panic!("Editor watch ended: {reason:?}")
                }
                Some(_) => (),
                None => {
                    session.step().await.unwrap();
                }
            }
        }
    })
    .await
    .expect("peer did not observe the editor state change")
}

#[tokio::test]
async fn a_peer_retarget_keeps_the_original_dirty_buffer_available_to_both_clients() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(false).await;
    let head = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &head, "unsaved").await;
    assert_eq!(capture(&mut pair.b, &dirty).await.head, dirty);
    // Retargeting the last Editor of an unsaved file needs explicit discard
    // (legacy editorCloseGuard); without it the binding stays.
    submit_editor_layout(
        &mut pair.b,
        vec![Operation::ReplacePanel {
            id: ids[0].clone(),
            panel: record("other.md"),
        }],
    );
    timeout(WAIT, async {
        while confirmed(&pair.b).sequence == 1 && pair.b.core().issue().is_none() {
            pair.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(pair.b.core().issue().is_some());
    assert_eq!(
        confirmed(&pair.a).document.panels[&ids[0]].editor_file_path(),
        Some(FilePath::Utf8("notes.md".into()))
    );
    let (a, b) = pair.captures(&dirty).await;
    for editor in [a, b] {
        assert_eq!(editor.text, "base\nunsaved");
        assert_eq!(editor.head, dirty);
    }
    let replacement = open(&mut pair.b, "other.md").await;
    assert_ne!(replacement.buffer, dirty.buffer);
    assert_eq!(capture(&mut pair.b, &replacement).await.text, "other\n");
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");
    pair.close().await;
}

#[tokio::test]
async fn removing_both_editors_of_a_dirty_file_requires_fresh_discard_authorization() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(true).await;
    let head = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &head, "unsaved").await;
    assert_eq!(capture(&mut pair.b, &dirty).await.head, dirty);
    submit_editor_layout(
        &mut pair.a,
        ids.iter()
            .map(|id| Operation::RemovePanel { id: id.clone() })
            .collect(),
    );
    timeout(WAIT, async {
        while confirmed(&pair.a).sequence == 1 && pair.a.core().issue().is_none() {
            pair.a.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        pair.a.core().issue(),
        Some(DocumentConnectionIssue::Domain(DocumentCommandError::InvalidBatch(message)))
            if message == "closing an editor with unsaved changes requires explicit discard"
    ));
    assert!(
        ids.iter()
            .all(|id| confirmed(&pair.a).document.panels.contains_key(id))
    );
    let retained = capture(&mut pair.b, &dirty).await;
    pair.close().await;
    assert_eq!(retained.head, dirty);
    assert_eq!(retained.text, "base\nunsaved");
}

/// The close asks about one text: an Editor outside the close keeps the file
/// and asks nothing, and text written after the answer is not lost with it.
#[tokio::test]
async fn a_close_answer_covers_only_the_text_the_runtime_reported() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(true).await;
    let head = pair.open_notes().await;
    assert!(pair.a.prepare_close(ids.clone()).await.unwrap().is_empty());
    let dirty = edit(&mut pair.a, &head, "first").await;
    assert_eq!(
        pair.b.prepare_close(vec![ids[0].clone()]).await.unwrap(),
        []
    );
    let asked = pair.b.prepare_close(ids.clone()).await.unwrap();
    assert_eq!(
        asked
            .iter()
            .map(|blocker| &blocker.panel)
            .collect::<Vec<_>>(),
        ids.iter().collect::<Vec<_>>()
    );
    assert!(asked.iter().all(|blocker| {
        blocker.work == cate_protocol::ClosingWork::UnsavedFile && blocker.stamp == asked[0].stamp
    }));

    let close = |answers: &[cate_protocol::CloseBlocker]| Batch {
        operations: ids
            .iter()
            .map(|id| Operation::RemovePanel { id: id.clone() })
            .collect(),
        discard: answers
            .iter()
            .map(|blocker| {
                let work = cate_model::Discard::Work(blocker.stamp.clone());
                (blocker.panel.clone(), work)
            })
            .collect(),
    };
    let newer = edit(&mut pair.a, &dirty, "second").await;
    assert_eq!(capture(&mut pair.b, &newer).await.head, newer);
    let edit = pair.b.submit_held(close(&asked)).unwrap();
    timeout(WAIT, async {
        while pair.b.core().issue().is_none() {
            pair.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(confirmed(&pair.b).sequence, 1);
    assert_eq!(capture(&mut pair.a, &newer).await.text, "base\nfirstsecond");
    pair.b.withdraw(edit).unwrap();

    let again = pair.b.prepare_close(ids.clone()).await.unwrap();
    assert_ne!(again[0].stamp, asked[0].stamp);
    pair.b.submit_held(close(&again)).unwrap();
    timeout(WAIT, async {
        while confirmed(&pair.b).sequence == 1 {
            pair.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    wait_document(&mut pair.a, 2).await;
    assert!(confirmed(&pair.a).document.panels.is_empty());
    pair.close().await;
}

#[tokio::test]
async fn withdrawn_close_authorization_does_not_discard_the_draft_on_a_later_removal() {
    let mut pair = Pair::start(false).await;
    let ids = pair.create_editors(false).await;
    let id = ids[0].clone();
    let head = pair.open_notes().await;
    let dirty = edit(&mut pair.a, &head, "keep me").await;
    let remove = Operation::RemovePanel { id: id.clone() };
    let staged = pair
        .a
        .submit(Batch {
            operations: vec![remove.clone()],
            discard: [(id.clone(), cate_model::Discard::Anything)].into(),
        })
        .unwrap();
    pair.a.withdraw(staged).unwrap();
    assert!(
        pair.a
            .core()
            .projection()
            .unwrap()
            .pending()
            .next()
            .is_none()
    );
    assert_eq!(confirmed(&pair.a).sequence, 1);
    assert!(confirmed(&pair.b).document.panels.contains_key(&id));
    // The runtime refuses closing the last Editor of an unsaved file without
    // a fresh discard (legacy editorCloseGuard), so the draft stays bound.
    submit_editor_layout(&mut pair.b, vec![remove]);
    timeout(WAIT, async {
        while confirmed(&pair.b).sequence == 1 && pair.b.core().issue().is_none() {
            pair.b.step().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(pair.b.core().issue().is_some());
    assert!(confirmed(&pair.a).document.panels.contains_key(&id));
    let (a, b) = pair.captures(&dirty).await;
    for editor in [a, b] {
        assert_eq!(editor.head, dirty);
        assert_eq!(editor.text, "base\nkeep me");
    }
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");
    pair.close().await;
}

#[tokio::test]
async fn both_editors_load_and_concurrently_merge_each_others_text() {
    let mut pair = Pair::start(false).await;
    pair.create_editors(false).await;
    let initial = pair.open_notes().await;
    let (a, b) = pair.captures(&initial).await;
    assert_eq!(a.text, "base\n");
    assert_eq!(b.text, a.text);
    pair.a
        .watch_editor(
            cate_desktop::FilesView::new(1),
            initial.buffer,
            Some(initial.clone()),
        )
        .unwrap();
    pair.b
        .watch_editor(
            cate_desktop::FilesView::new(1),
            initial.buffer,
            Some(initial.clone()),
        )
        .unwrap();

    tokio::join!(
        edit(&mut pair.a, &initial, "[from A]"),
        edit(&mut pair.b, &initial, "[from B]"),
    );
    let combined_bytes = initial.bytes + "[from A][from B]".len() as u32;
    let (a_head, b_head) = tokio::join!(
        observed(&mut pair.a, |head| head.dirty
            && head.bytes == combined_bytes),
        observed(&mut pair.b, |head| head.dirty
            && head.bytes == combined_bytes),
    );
    assert_eq!(a_head, b_head);
    let (a, b) = pair.captures(&a_head).await;
    assert_eq!(a.head, b.head);
    assert_eq!(a.text, b.text);
    assert!(a.head.dirty && b.head.dirty);
    let combined = a.text.strip_prefix("base\n").unwrap();
    assert!(matches!(combined, "[from A][from B]" | "[from B][from A]"));
    pair.close().await;
}

#[tokio::test]
async fn both_editors_observe_the_merged_save_then_a_clean_reload_and_dirty_disk_conflict() {
    let mut pair = Pair::start(false).await;
    pair.create_editors(false).await;
    let head = pair.open_notes().await;
    pair.a
        .watch_editor(
            cate_desktop::FilesView::new(1),
            head.buffer,
            Some(head.clone()),
        )
        .unwrap();
    pair.b
        .watch_editor(
            cate_desktop::FilesView::new(1),
            head.buffer,
            Some(head.clone()),
        )
        .unwrap();

    let a_typed = edit(&mut pair.a, &head, "A").await;
    assert_eq!(
        observed(&mut pair.b, |head| head == &a_typed).await,
        a_typed
    );
    let merged = edit(&mut pair.b, &a_typed, "B").await;
    assert_eq!(observed(&mut pair.a, |head| head == &merged).await, merged);
    let (a, b) = pair.captures(&merged).await;
    assert_eq!(a.text, "base\nAB");
    assert_eq!(b.text, a.text);
    assert!(a.head.dirty && b.head.dirty);
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\n");

    let operation = merged.save_counter + 1;
    let EditorValue::Prepared(prepared) = command(
        &mut pair.b,
        EditorCommand::PrepareSave(text::PrepareSave {
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
            buffer: merged.buffer,
            operation,
            expected: merged.version.clone(),
            baseline: merged.baseline,
        }),
    )
    .await
    .unwrap() else {
        panic!("the second editor did not prepare a save");
    };
    assert_eq!(prepared.status, text::SaveStatus::Pending);
    let EditorValue::Saved(saved) = command(
        &mut pair.b,
        EditorCommand::Save(text::Save {
            buffer: merged.buffer,
            operation,
        }),
    )
    .await
    .unwrap() else {
        panic!("the second editor did not receive a save receipt");
    };
    assert_eq!(saved.info.status, text::SaveStatus::Saved);
    let (a_saved, b_saved) = tokio::join!(
        observed(&mut pair.a, |head| head == &saved.head),
        observed(&mut pair.b, |head| head == &saved.head)
    );
    assert_eq!(a_saved, b_saved);
    assert!(!a_saved.dirty);
    assert_eq!(fs::read(pair.root.join("notes.md")).unwrap(), b"base\nAB");

    fs::write(pair.root.join("notes.md"), b"from disk\n").unwrap();
    let (a_reload, b_reload) = tokio::join!(
        observed(&mut pair.a, |head| !head.dirty
            && head.baseline != a_saved.baseline),
        observed(&mut pair.b, |head| !head.dirty
            && head.baseline != b_saved.baseline)
    );
    assert_eq!(a_reload, b_reload);
    let (a, b) = pair.captures(&a_reload).await;
    assert_eq!(a.text, "from disk\n");
    assert_eq!(b.text, a.text);
    let dirty = edit(&mut pair.b, &b_reload, "edit").await;
    assert_eq!(observed(&mut pair.a, |head| head == &dirty).await, dirty);
    fs::write(pair.root.join("notes.md"), b"disk again\n").unwrap();
    let (a_conflict, b_conflict) = tokio::join!(
        observed(&mut pair.a, |head| head.external.is_some()),
        observed(&mut pair.b, |head| head.external.is_some())
    );
    assert_eq!(a_conflict, b_conflict);
    assert_eq!(a_conflict.version, dirty.version);
    let (a, b) = pair.captures(&a_conflict).await;
    for editor in [a, b] {
        assert!(editor.head.dirty);
        assert_eq!(editor.text, "from disk\nedit");
        assert_eq!(editor.external.as_deref(), Some("disk again\n"));
    }
    pair.close().await;
}

#[tokio::test]
async fn concurrent_typing_survives_an_actual_client_disconnect_and_reconnect() {
    let mut pair = Pair::start(false).await;
    pair.create_editors(false).await;
    let initial = pair.open_notes().await;
    let b_typed = edit(&mut pair.b, &initial, "b1").await;
    assert_eq!(capture(&mut pair.a, &b_typed).await.text, "base\nb1");

    pair.b.disconnect();
    assert_eq!(pair.b.core().state(), DocumentConnectionState::Disconnected);
    let (a_result, offline_result) = tokio::join!(edit(&mut pair.a, &b_typed, "a-online"), async {
        pair.b.submit_editor(
            cate_desktop::FilesView::new(1),
            append(&b_typed, "b-offline"),
        )
    },);
    assert_eq!(
        capture(&mut pair.a, &a_result).await.text,
        "base\nb1a-online"
    );
    connect(&mut pair.b, &pair.socket, 82).await;
    let reopened = open(&mut pair.b, "notes.md").await;
    assert_eq!(reopened.buffer, initial.buffer);
    let (a, b) = pair.captures(&reopened).await;
    pair.close().await;
    assert_eq!(a.head, b.head);
    assert_eq!(a.text, b.text);
    assert!(
        matches!(
            a.text.as_str(),
            "base\nb1a-onlineb-offline" | "base\nb1b-offlinea-online"
        ),
        "the offline edit was not replayed: submission={offline_result:?}, converged text={:?}",
        a.text
    );
}

#[tokio::test]
async fn concurrent_typing_from_one_frontier_converges_over_a_deliberately_slow_link() {
    let mut pair = Pair::start(true).await;
    pair.create_editors(false).await;
    let initial = pair.open_notes().await;
    let (fast, slow) = tokio::join!(
        command(&mut pair.a, append(&initial, "fast-side")),
        command(&mut pair.b, append(&initial, "slow-side")),
    );
    let Some(fast) = fast.unwrap().into_head() else {
        panic!("the direct edit did not complete");
    };
    let slow_failure = slow.err();
    let (a, b) = pair.captures(&fast).await;
    pair.close().await;
    assert_eq!(a.text, b.text);
    assert_eq!(a.head, b.head);
    assert!(a.text.contains("fast-side"));
    assert!(
        a.text.contains("slow-side"),
        "the delayed edit from the shared frontier did not merge: result={slow_failure:?}, text={:?}",
        a.text
    );
}
