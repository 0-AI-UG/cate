#![cfg(unix)]
#[path = "browser_data/phase2_browser_download_authority.rs"]
mod phase2_browser_download_authority;
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    browser_data_rpc as rpc,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout},
};

struct Peer {
    reader: FrameReader<ReadHalf<UnixStream>>,
    writer: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Peer {
    async fn connect(config: &EngineConfig, key: Option<u8>) -> Self {
        Self::connect_with_features(config, key, vec![]).await
    }

    async fn connect_with_features(
        config: &EngineConfig,
        key: Option<u8>,
        features: Vec<String>,
    ) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let version = VersionInfo::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        let connection = match key {
            Some(key) => {
                NegotiatedConnection::connect_client(
                    stream,
                    version,
                    ClientDeclaration {
                        public_key: vec![key],
                        name: format!("bookmark fixture {key}"),
                        features,
                    },
                    deadline,
                )
                .await
            }
            None => NegotiatedConnection::connect(stream, version, deadline).await,
        }
        .unwrap();
        let (reader, writer) = connection.into_parts();
        Self {
            reader,
            writer,
            next: 0,
        }
    }

    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> Reply {
        let request = self.send::<M>(params).await;
        self.receive(request).await
    }

    async fn send<M: RpcMethod>(&mut self, params: &M::Params) -> u64 {
        self.next += 1;
        self.writer
            .enqueue(&Frame::Control(M::request(self.next, params).unwrap()))
            .unwrap();
        self.writer.flush().await.unwrap();
        self.next
    }

    async fn call_browser_data(&mut self, method: &str, params: serde_json::Value) -> Reply {
        self.next += 1;
        self.writer
            .enqueue(&Frame::Control(Message::Request {
                id: self.next,
                method: method.into(),
                params,
            }))
            .unwrap();
        self.writer.flush().await.unwrap();
        self.receive(self.next).await
    }

    async fn receive(&mut self, request: u64) -> Reply {
        let (id, reply) = self.next_reply().await;
        assert_eq!(id, request);
        reply
    }

    async fn next_reply(&mut self) -> (u64, Reply) {
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.reader.next_frame().await.unwrap()
        else {
            panic!("missing bookmark reply");
        };
        (id, reply)
    }

    async fn bookmarks(&mut self) -> Vec<rpc::BrowserBookmark> {
        let Reply::Ok(value) = self.call::<rpc::Bookmarks>(&()).await else {
            panic!("could not read bookmarks");
        };
        rpc::Bookmarks::decode_output(value).unwrap()
    }
}

#[tokio::test]
async fn driven_visits_require_the_current_connection_and_page_lease() {
    use cate_model::{
        Batch, BrowserTabOperation, ClientId, DockId, Operation, Panel, PanelId, PanelKind,
        PlacementTarget, WindowId,
    };
    use cate_protocol::{
        DocumentCommandError, DocumentEvent, DocumentMutation, DocumentRpcResult, OperationKey,
        browser_data_rpc::{BrowserPageTarget, PageTitleReport},
        browser_history_rpc::{self as history, DrivenVisit, HistoryQuery},
        document_rpc as document,
    };

    async fn ok<M: RpcMethod>(peer: &mut Peer, params: &M::Params) -> M::Output {
        let reply = peer.call::<M>(params).await;
        let Reply::Ok(value) = reply else {
            panic!("RPC failed: {reply:?}")
        };
        M::decode_output(value).unwrap()
    }

    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopping) = oneshot::channel();
        let task = tokio::spawn(runtime.serve(async { stopping.await.unwrap() }));
        let mut editor = Peer::connect(&config, Some(1)).await;
        // Two live connections can share a device identity.
        let mut driver =
            Peer::connect_with_features(&config, Some(2), vec!["pageDriver".into()]).await;
        let mut contender =
            Peer::connect_with_features(&config, Some(2), vec!["pageDriver".into()]).await;
        let panel = PanelId::new("driven-browser").unwrap();
        let mutation =
            |snapshot: cate_protocol::DocumentSnapshot, counter, operation| DocumentMutation {
                epoch: snapshot.epoch,
                base_sequence: snapshot.sequence,
                key: OperationKey {
                    client: ClientId::new("driver-fixture").unwrap(),
                    counter,
                },
                batch: Batch {
                    operations: vec![operation],
                    discard: Default::default(),
                },
            };
        let DocumentRpcResult::Value(base) = ok::<document::Snapshot>(&mut editor, &()).await
        else {
            panic!("missing initial snapshot")
        };
        let url = "https://example.test/driven";
        let create = mutation(
            base,
            1,
            Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: [("url".into(), serde_json::json!(url))]
                        .into_iter()
                        .collect(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            },
        );
        assert!(matches!(
            ok::<document::Apply>(&mut editor, &create).await,
            DocumentRpcResult::Value(_)
        ));
        let DocumentRpcResult::Value(current) = ok::<document::Snapshot>(&mut editor, &()).await
        else {
            panic!("missing browser snapshot")
        };
        let target = BrowserPageTarget::capture(&current, &panel, 1).unwrap();
        assert!(matches!(editor.call::<rpc::ClaimPage>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
        let lease = ok::<rpc::ClaimPage>(&mut driver, &target).await;
        assert_eq!(ok::<rpc::ClaimPage>(&mut driver, &target).await, lease);
        assert!(matches!(contender.call::<rpc::ClaimPage>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict));
        let title = PageTitleReport {
            lease: lease.clone(),
            title: Some("Other connection title".into()),
        };
        assert!(matches!(
            contender.call::<rpc::ReportPageTitle>(&title).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        assert!(matches!(
            editor.call::<rpc::ReportPageTitle>(&title).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        assert!(matches!(
            driver.call::<rpc::ReportPageTitle>(&PageTitleReport {
                lease: lease.clone(),
                title: Some("Invalid\ncontrol".into()),
            }).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest
        ));
        let visit = DrivenVisit {
            lease: lease.clone(),
            title: "Driven page".into(),
        };
        assert!(
            matches!(contender.call::<history::RecordDrivenVisit>(&visit).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
        );
        ok::<rpc::ReleasePage>(&mut contender, &lease).await;
        ok::<history::RecordDrivenVisit>(&mut driver, &visit).await;

        ok::<rpc::ReleasePage>(&mut driver, &lease).await;
        let renewed = ok::<rpc::ClaimPage>(&mut driver, &target).await;
        assert_ne!(renewed.generation, lease.generation);
        assert!(
            matches!(driver.call::<history::RecordDrivenVisit>(&visit).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized)
        );

        let navigate = mutation(
            current,
            2,
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Navigate {
                    tab: 1,
                    expected_navigation: target.navigation,
                    url: "https://example.test/next".into(),
                },
            },
        );
        assert!(matches!(
            ok::<document::Apply>(&mut editor, &navigate).await,
            DocumentRpcResult::Value(_)
        ));
        let late = DrivenVisit {
            lease: renewed,
            title: "Late title".into(),
        };
        let late_title = PageTitleReport {
            lease: late.lease.clone(),
            title: Some(late.title.clone()),
        };
        assert!(matches!(
            driver.call::<rpc::ReportPageTitle>(&late_title).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict
        ));
        assert!(
            matches!(driver.call::<history::RecordDrivenVisit>(&late).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict)
        );
        let DocumentRpcResult::Value(current) = ok::<document::Snapshot>(&mut editor, &()).await
        else {
            panic!("missing browser snapshot after navigation")
        };
        let target = BrowserPageTarget::capture(&current, &panel, 1).unwrap();
        let abandoned = ok::<rpc::ClaimPage>(&mut driver, &target).await;
        drop(driver);
        let takeover = loop {
            match contender.call::<rpc::ClaimPage>(&target).await {
                Reply::Ok(value) => break rpc::ClaimPage::decode_output(value).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::Conflict => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                other => panic!("driver takeover failed: {other:?}"),
            }
        };
        assert_ne!(abandoned.generation, takeover.generation);
        let DocumentRpcResult::Bulk(initial) = ok::<document::Subscribe>(
            &mut editor,
            &document::DocumentSubscriptionRequest { subscription: 1 },
        )
        .await
        else {
            panic!("missing document subscription")
        };
        assert!(ok::<document::ReleaseBulk>(&mut editor, &initial).await);
        let report = PageTitleReport {
            lease: takeover,
            title: Some("Current page title".into()),
        };
        ok::<rpc::ReportPageTitle>(&mut contender, &report).await;
        let mut cursor = 0;
        let reserved = ClientId::new("cate-browser-title-owner").unwrap();
        loop {
            let event = ok::<document::Poll>(
                &mut editor,
                &document::DocumentPollRequest {
                    subscription: 1,
                    after: cursor,
                },
            )
            .await;
            assert!(event.cursor > cursor);
            cursor = event.cursor;
            match event.item {
                document::DocumentFeedItem::Event(DocumentEvent::Applied {
                    epoch,
                    sequence,
                    key,
                    batch,
                }) => {
                    assert_eq!(epoch, target.epoch);
                    assert_eq!(sequence, target.sequence + 1);
                    assert_eq!(key.client, reserved);
                    assert_eq!(key.counter, 1);
                    assert_eq!(
                        batch.operations,
                        [Operation::EditBrowser {
                            id: panel.clone(),
                            operation: report.lease.title_operation(report.title.clone()),
                        }]
                    );
                    break;
                }
                document::DocumentFeedItem::Event(DocumentEvent::Durable { .. }) => {}
                other => panic!("missing applied title event: {other:?}"),
            }
        }
        let DocumentRpcResult::Value(titled) = ok::<document::Snapshot>(&mut editor, &()).await
        else {
            panic!("missing titled browser snapshot")
        };
        let target = BrowserPageTarget::capture(&titled, &panel, 1).unwrap();
        assert_eq!(target.tab_at(&titled).unwrap().title, report.title);
        let lease = ok::<rpc::ClaimPage>(&mut contender, &target).await;
        ok::<rpc::ReportPageTitle>(
            &mut contender,
            &PageTitleReport {
                lease: lease.clone(),
                title: report.title,
            },
        )
        .await;
        let DocumentRpcResult::Value(unchanged) = ok::<document::Snapshot>(&mut editor, &()).await
        else {
            panic!("missing unchanged title snapshot")
        };
        assert_eq!(unchanged.sequence, titled.sequence);
        assert_eq!(unchanged.client_counters, titled.client_counters);
        let mut forged = mutation(
            unchanged,
            2,
            Operation::EditBrowser {
                id: panel.clone(),
                operation: lease.title_operation(None),
            },
        );
        forged.key.client = reserved;
        assert!(matches!(
            ok::<document::Apply>(&mut contender, &forged).await,
            DocumentRpcResult::Rejected(DocumentCommandError::InvalidBatch(_))
        ));
        ok::<rpc::ReportPageTitle>(&mut contender, &PageTitleReport { lease, title: None }).await;
        let DocumentRpcResult::Value(cleared) = ok::<document::Snapshot>(&mut editor, &()).await
        else {
            panic!("missing cleared title snapshot")
        };
        let target = BrowserPageTarget::capture(&cleared, &panel, 1).unwrap();
        assert!(target.tab_at(&cleared).unwrap().title.is_none());
        let user_edit = mutation(
            cleared,
            3,
            Operation::EditBrowser {
                id: panel,
                operation: BrowserTabOperation::SetPinned {
                    tab: 1,
                    pinned: true,
                },
            },
        );
        assert!(matches!(
            ok::<document::Apply>(&mut editor, &user_edit).await,
            DocumentRpcResult::Value(_)
        ));
        let recorded = ok::<history::QueryHistory>(
            &mut editor,
            &HistoryQuery {
                query: String::new(),
                limit: 10,
            },
        )
        .await;
        assert_eq!(recorded.entries.len(), 1);
        assert_eq!(recorded.entries[0].url, url);
        assert_eq!(recorded.entries[0].title, "Driven page");
        assert_eq!(recorded.entries[0].visit_count, 1);
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .expect("native browser driver fixture deadline");
}

fn snapshot(reply: Reply) -> rpc::BookmarkSnapshot {
    let Reply::Ok(value) = reply else {
        panic!("bookmark poll failed: {reply:?}");
    };
    rpc::PollBookmarks::decode_output(value)
        .unwrap()
        .expect("changed bookmarks")
}

#[tokio::test]
async fn bookmark_poll_observes_commits_and_external_edits() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&config).await;
        let mut observer = Peer::connect(&config, Some(1)).await;
        let mut writer = Peer::connect(&config, Some(2)).await;
        let initial = snapshot(
            observer
                .call::<rpc::PollBookmarks>(&rpc::BookmarkPoll { after: None })
                .await,
        );
        assert!(initial.bookmarks.is_empty());

        let poll = rpc::BookmarkPoll {
            after: Some(initial.cursor.clone()),
        };
        let first = observer.send::<rpc::PollBookmarks>(&poll).await;
        let second = observer.send::<rpc::PollBookmarks>(&poll).await;
        let (rejected, reply) = observer.next_reply().await;
        assert!(matches!(reply, Reply::Error(error) if error.code == RpcErrorCode::Conflict));
        let waiting = if rejected == first {
            second
        } else {
            assert_eq!(rejected, second);
            first
        };

        let draft = rpc::BookmarkDraft {
            url: "https://example.test/".into(),
            title: "Shared bookmark".into(),
        };
        assert!(matches!(
            writer.call::<rpc::AddBookmark>(&draft).await,
            Reply::Ok(_)
        ));
        let committed = snapshot(observer.receive(waiting).await);
        assert_ne!(initial.cursor, committed.cursor);
        assert_eq!(committed.bookmarks[0].title, draft.title);

        let waiting = observer
            .send::<rpc::PollBookmarks>(&rpc::BookmarkPoll {
                after: Some(committed.cursor.clone()),
            })
            .await;
        let path = config.runtime.directory().join("browser/bookmarks.json");
        let file = fs::read_to_string(&path).unwrap();
        let replacement = path.with_extension("edited");
        fs::copy(&path, &replacement).unwrap();
        fs::write(
            &replacement,
            file.replace("Shared bookmark", "Edited bookmark"),
        )
        .unwrap();
        fs::rename(&replacement, &path).unwrap();
        let edited = snapshot(observer.receive(waiting).await);
        assert_ne!(edited.cursor, committed.cursor);
        assert_eq!(edited.bookmarks[0].title, "Edited bookmark");
        assert_eq!(edited.bookmarks[0].url, draft.url);

        drop((observer, writer));
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("native bookmark poll fixture deadline");
}

async fn start(config: &EngineConfig) -> (oneshot::Sender<()>, JoinHandle<()>) {
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    let (stop, stopping) = oneshot::channel();
    let task = tokio::spawn(async {
        runtime
            .serve(async { stopping.await.unwrap() })
            .await
            .unwrap();
    });
    (stop, task)
}

#[tokio::test]
async fn history_merges_visits_searches_and_restores_across_clients() {
    use cate_protocol::{
        browser_data_rpc::{BrowserPage, BrowserUrl},
        browser_history_rpc::{self as history, HistoryPage, HistoryPoll, HistoryQuery},
    };

    async fn query(peer: &mut Peer, text: &str, limit: u16) -> HistoryPage {
        let reply = peer
            .call::<history::QueryHistory>(&HistoryQuery {
                query: text.into(),
                limit,
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("history query failed: {reply:?}");
        };
        history::QueryHistory::decode_output(value).unwrap()
    }

    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&config).await;
        let mut public = Peer::connect(&config, None).await;
        assert!(matches!(
            public.call::<history::ClearHistory>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        let mut writer = Peer::connect(&config, Some(1)).await;
        let mut reader = Peer::connect(&config, Some(2)).await;
        let initial = query(&mut reader, "", 2).await;
        assert!(initial.entries.is_empty());
        let waiting = reader.send::<history::PollHistory>(&HistoryPoll {
            after: initial.cursor.clone(),
        }).await;
        let url = "https://example.test/Alpha";
        for (url, title) in [
            (url, "Original"),
            ("https://example.test/other", "Other"),
            (url, "Revisited"),
            (url, ""),
        ] {
            assert!(matches!(
                writer.call::<history::RecordVisit>(&BrowserPage { url: url.into(), title: title.into() }).await,
                Reply::Ok(_)
            ));
        }
        let Reply::Ok(value) = reader.receive(waiting).await else {
            panic!("history poll did not observe a visit");
        };
        assert_ne!(history::PollHistory::decode_output(value).unwrap().unwrap(), initial.cursor);
        let saved = query(&mut reader, "", 2).await.entries;
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].url, url);
        assert_eq!(saved[0].title, "Revisited");
        assert_eq!(saved[0].visit_count, 3);
        assert_eq!(query(&mut reader, " rEVISited ", 1).await.entries, saved[..1]);
        assert_eq!(query(&mut reader, " aLPHa ", 1).await.entries, saved[..1]);
        assert_eq!(query(&mut reader, "", 1).await.entries, saved[..1]);
        for skipped in ["cate://newtab", "about:blank", ""] {
            assert!(matches!(
                writer.call::<history::RecordVisit>(&BrowserPage { url: skipped.into(), title: String::new() }).await,
                Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest
            ));
        }
        assert!(matches!(
            writer.call::<rpc::AddBookmark>(&BrowserPage { url: url.into(), title: "Keep".into() }).await,
            Reply::Ok(_)
        ));
        drop((public, writer, reader));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut restored = Peer::connect(&config, Some(2)).await;
        assert_eq!(query(&mut restored, "", 2).await.entries, saved);
        assert!(matches!(
            restored.call::<history::RemoveHistoryEntry>(&BrowserUrl { url: url.into() }).await,
            Reply::Ok(_)
        ));
        assert_eq!(query(&mut restored, "", 2).await.entries, saved[1..]);
        assert!(matches!(restored.call::<history::ClearHistory>(&()).await, Reply::Ok(_)));
        assert!(query(&mut restored, "", 2).await.entries.is_empty());
        assert_eq!(restored.bookmarks().await[0].url, url);
        drop(restored);
        stop.send(()).unwrap();
        task.await.unwrap();
    }).await.expect("native browser history fixture deadline");
}

#[tokio::test]
async fn bookmarks_are_shared_durable_and_admitted() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&config).await;
        let mut public = Peer::connect(&config, None).await;
        let mut first = Peer::connect(&config, Some(1)).await;
        let mut second = Peer::connect(&config, Some(2)).await;
        let mut draft = rpc::BookmarkDraft {
            url: "https://example.test/page".into(),
            title: "First title".into(),
        };
        assert!(matches!(
            public.call::<rpc::AddBookmark>(&draft).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));
        assert!(second.bookmarks().await.is_empty());
        assert!(matches!(
            first.call::<rpc::AddBookmark>(&draft).await,
            Reply::Ok(_)
        ));
        let saved = second.bookmarks().await;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].url, draft.url);
        assert_eq!(saved[0].title, draft.title);
        draft.title = "Duplicate".into();
        assert!(matches!(
            first.call::<rpc::AddBookmark>(&draft).await,
            Reply::Ok(_)
        ));
        assert_eq!(second.bookmarks().await, saved);
        let target = rpc::BookmarkUrl {
            url: draft.url.clone(),
        };
        draft.url = "cate://newtab".into();
        assert!(matches!(
            first.call::<rpc::AddBookmark>(&draft).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest
        ));
        drop((public, first, second));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut restored = Peer::connect(&config, Some(2)).await;
        assert_eq!(restored.bookmarks().await, saved);
        let path = config.runtime.directory().join("browser/bookmarks.json");
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, b"invalid bookmark data").unwrap();
        assert!(matches!(
            restored.call::<rpc::RemoveBookmark>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Internal
        ));
        assert_eq!(fs::read(&path).unwrap(), b"invalid bookmark data");
        fs::write(&path, bytes).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                restored.call::<rpc::RemoveBookmark>(&target).await,
                Reply::Ok(_)
            ));
        }
        assert!(restored.bookmarks().await.is_empty());
        drop(restored);
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("native bookmark fixture deadline");
}

#[tokio::test]
#[ignore = "gap: browser-password-import"]
async fn browser_password_import_skips_bad_rows_and_merges_the_same_login() {
    let reply = timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("data")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::connect(&config, Some(1)).await;
        assert!(peer.bookmarks().await.is_empty());

        let result = peer
            .call_browser_data(
                "browserData.importPasswords",
                serde_json::json!({"entries": [
                    {"origin": "https://example.test/login", "username": "alice", "password": "first fixture"},
                    {"origin": "ftp://example.test", "username": "invalid", "password": "invalid fixture"},
                    {"origin": "https://example.test", "username": "alice", "password": "replacement fixture"}
                ]}),
            )
            .await;
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        result
    })
    .await
    .expect("native Browser credentials fixture deadline");
    let Reply::Ok(result) = reply else {
        panic!(
            "Browser credential import should be available on the workspace connection: {reply:?}"
        );
    };
    assert_eq!(
        result,
        serde_json::json!({"imported": 2, "skipped": 1, "total": 1})
    );
}

async fn download_transfer(
    config: &EngineConfig,
    key: u8,
    handle: &cate_protocol::BulkHandle,
) -> cate_transport::BulkChannel<ReadHalf<UnixStream>, WriteHalf<UnixStream>> {
    let connection = NegotiatedConnection::connect_bulk(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        ClientDeclaration {
            public_key: vec![key],
            name: format!("download fixture {key}"),
            features: vec![],
        },
        handle.clone(),
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap();
    let (read, write) = connection.into_parts();
    cate_transport::BulkChannel::from_parts(read, write).unwrap()
}

#[tokio::test]
#[ignore = "gap: browser-upload-file-transfer"]
async fn browser_file_upload_delivers_authorized_bytes_and_hides_non_file_paths() {
    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let bytes = b"fixture PDF";
        fs::write(workspace.join("report.pdf"), bytes).unwrap();
        fs::create_dir(workspace.join("folder")).unwrap();
        let denied_path = fixture.root().join("private.txt");
        fs::write(&denied_path, b"outside workspace").unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("data")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::connect(&config, Some(1)).await;
        assert!(peer.bookmarks().await.is_empty());

        let mut replies = Vec::new();
        for path in [
            "report.pdf",
            denied_path.to_str().unwrap(),
            "folder",
            "absent.pdf",
        ] {
            replies.push(
                peer.call_browser_data(
                    "browserData.prepareFileUpload",
                    serde_json::json!({"path": path}),
                )
                .await,
            );
        }
        let [authorized, denied, directory, absent]: [Reply; 4] = replies.try_into().unwrap();
        if let Reply::Ok(metadata) = &authorized {
            assert_eq!(metadata["name"], "report.pdf");
            assert_eq!(metadata["size"], bytes.len());
            let handle: cate_protocol::BulkHandle =
                serde_json::from_value(metadata["handle"].clone()).unwrap();
            let received = download_transfer(&config, 1, &handle)
                .await
                .receive(
                    Vec::new(),
                    handle.descriptor,
                    cate_transport::BulkTransferLimits {
                        max_bytes: bytes.len() as u64,
                        idle_timeout: Duration::from_secs(3),
                    },
                    std::future::pending(),
                )
                .await
                .unwrap();
            assert_eq!(received.as_slice(), bytes);
        }
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(
            matches!(authorized, Reply::Ok(_)),
            "authorized Browser upload should return metadata and a byte grant: {authorized:?}"
        );
        for (reply, code) in [
            (denied, RpcErrorCode::Unauthorized),
            (directory, RpcErrorCode::InvalidRequest),
            (absent, RpcErrorCode::Gone),
        ] {
            let Reply::Error(error) = reply else {
                panic!("Browser upload returned a grant for a denied or non-file path");
            };
            assert_eq!(error.code, code);
            assert!(!error.message.contains(fixture.root().to_str().unwrap()));
        }
    })
    .await
    .expect("native Browser upload fixture deadline");
}

fn small_download(upload: u64, filename: String, bytes: &[u8]) -> rpc::DownloadUpload {
    rpc::DownloadUpload {
        upload,
        url: "https://example.test/download".into(),
        filename,
        length: bytes.len() as u64,
        sha256: cate_foundation::sha256_reader(bytes).unwrap().1,
        lease: None,
    }
}

async fn complete_small_download(
    config: &EngineConfig,
    peer: &mut Peer,
    key: u8,
    handle: &cate_protocol::BulkHandle,
    bytes: &[u8],
) -> rpc::BrowserDownload {
    download_transfer(config, key, handle)
        .await
        .send(
            bytes,
            handle.descriptor.clone(),
            cate_transport::BulkTransferLimits {
                max_bytes: bytes.len() as u64,
                idle_timeout: Duration::from_secs(3),
            },
            std::future::pending(),
        )
        .await
        .unwrap();
    output::<rpc::CommitDownload>(peer.call::<rpc::CommitDownload>(handle).await)
}

#[tokio::test]
#[ignore = "gap: browser-download-history-bound"]
async fn browser_download_retention_drops_old_completions_and_keeps_active_transfer() {
    let (listed, active) = timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("data")).unwrap();
        let (stop, task) = start(&config).await;
        let mut writer = Peer::connect(&config, Some(1)).await;
        let mut active_peer = Peer::connect(&config, Some(2)).await;
        let bytes = b"fixture download";
        let active = small_download(1, "active.txt".into(), bytes);
        let reservation =
            output::<rpc::PrepareDownload>(active_peer.call::<rpc::PrepareDownload>(&active).await);

        for upload in 1..=25 {
            let draft = small_download(upload, format!("completion-{upload:02}.txt"), bytes);
            let handle =
                output::<rpc::PrepareDownload>(writer.call::<rpc::PrepareDownload>(&draft).await);
            complete_small_download(&config, &mut writer, 1, &handle, bytes).await;
        }
        let listed = output::<rpc::Downloads>(writer.call::<rpc::Downloads>(&()).await);
        let active =
            complete_small_download(&config, &mut active_peer, 2, &reservation, bytes).await;
        drop((writer, active_peer));
        stop.send(()).unwrap();
        task.await.unwrap();
        (listed, active)
    })
    .await
    .expect("native Browser download retention fixture deadline");

    assert_eq!(active.filename, "active.txt");
    let mut names: Vec<_> = listed.into_iter().map(|record| record.filename).collect();
    names.sort();
    let expected: Vec<_> = (6..=25)
        .map(|upload| format!("completion-{upload:02}.txt"))
        .collect();
    assert_eq!(
        names, expected,
        "only the latest 20 completed downloads should be retained"
    );
}

#[tokio::test]
#[ignore = "gap: browser-download-progress-feed"]
async fn browser_download_feed_publishes_prepared_completed_and_deleted_transitions() {
    let (initial, prepared, completed, removed) = timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("data")).unwrap();
        let (stop, task) = start(&config).await;
        let mut writer = Peer::connect(&config, Some(1)).await;
        let mut reader = Peer::connect(&config, Some(2)).await;
        let poll = rpc::DownloadPoll { after: None };
        let initial =
            output::<rpc::PollDownloads>(reader.call::<rpc::PollDownloads>(&poll).await).unwrap();
        let bytes = b"fixture download";
        let draft = small_download(1, "report.txt".into(), bytes);
        let handle =
            output::<rpc::PrepareDownload>(writer.call::<rpc::PrepareDownload>(&draft).await);
        let prepared =
            output::<rpc::PollDownloads>(reader.call::<rpc::PollDownloads>(&poll).await).unwrap();
        let record = complete_small_download(&config, &mut writer, 1, &handle, bytes).await;
        let directory = config.runtime.directory().join("browser/downloads");
        assert_eq!(
            fs::read(directory.join(&record.id).join("payload")).unwrap(),
            bytes
        );
        let completed =
            output::<rpc::PollDownloads>(reader.call::<rpc::PollDownloads>(&poll).await).unwrap();
        assert_eq!(completed.downloads, [record.clone()]);
        output::<rpc::RemoveDownload>(
            writer
                .call::<rpc::RemoveDownload>(&rpc::DownloadId { id: record.id })
                .await,
        );
        let removed =
            output::<rpc::PollDownloads>(reader.call::<rpc::PollDownloads>(&poll).await).unwrap();
        assert!(directory.is_dir());
        drop((writer, reader));
        stop.send(()).unwrap();
        task.await.unwrap();
        (initial, prepared, completed, removed)
    })
    .await
    .expect("native Browser download feed fixture deadline");

    assert!(initial.downloads.is_empty());
    assert!(removed.downloads.is_empty());
    assert_ne!(completed.cursor, removed.cursor);
    assert_eq!(
        prepared.downloads.len(),
        1,
        "an active download should be visible before the bytes arrive"
    );
    assert_ne!(initial.cursor, prepared.cursor);
    assert_ne!(prepared.cursor, completed.cursor);
}

#[tokio::test]
async fn a_new_download_upload_replaces_the_previous_reservation() {
    timeout(Duration::from_secs(10), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::connect(&config, Some(1)).await;
        let pattern = 0xa7;
        let length = rpc::MAX_DOWNLOAD_BYTES;
        let (_, sha256) =
            cate_foundation::sha256_reader(std::io::Read::take(std::io::repeat(pattern), length))
                .unwrap();
        let mut draft = rpc::DownloadUpload {
            upload: 1,
            url: "https://example.test/file".into(),
            filename: "report.bin".into(),
            length,
            sha256,
            lease: None,
        };
        let first = output::<rpc::PrepareDownload>(peer.call::<rpc::PrepareDownload>(&draft).await);
        let oversize = rpc::DownloadUpload {
            upload: 2,
            length: rpc::MAX_DOWNLOAD_BYTES + 1,
            ..draft.clone()
        };
        assert!(matches!(peer.call::<rpc::PrepareDownload>(&oversize).await,
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted));
        assert_eq!(
            output::<rpc::PrepareDownload>(peer.call::<rpc::PrepareDownload>(&draft).await),
            first
        );

        draft.upload = 2;
        let newer = output::<rpc::PrepareDownload>(peer.call::<rpc::PrepareDownload>(&draft).await);
        assert_ne!(first, newer);
        assert_eq!(newer.descriptor.length, rpc::MAX_DOWNLOAD_BYTES);
        assert_eq!(
            output::<rpc::PrepareDownload>(peer.call::<rpc::PrepareDownload>(&draft).await),
            newer
        );
        assert!(matches!(peer.call::<rpc::CommitDownload>(&first).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone));
        assert!(!output::<cate_protocol::document_rpc::ReleaseBulk>(
            peer.call::<cate_protocol::document_rpc::ReleaseBulk>(&first)
                .await,
        ));
        assert!(output::<rpc::Downloads>(peer.call::<rpc::Downloads>(&()).await).is_empty());

        let bytes = tokio::io::AsyncReadExt::take(tokio::io::repeat(pattern), length);
        download_transfer(&config, 1, &newer)
            .await
            .send(
                bytes,
                newer.descriptor.clone(),
                cate_transport::BulkTransferLimits {
                    max_bytes: length,
                    idle_timeout: Duration::from_secs(3),
                },
                std::future::pending(),
            )
            .await
            .unwrap();
        let record = output::<rpc::CommitDownload>(peer.call::<rpc::CommitDownload>(&newer).await);
        assert_eq!((record.length, record.sha256), (length, sha256));
        let payload = config
            .runtime
            .directory()
            .join("browser/downloads")
            .join(&record.id)
            .join("payload");
        assert_eq!(
            cate_foundation::sha256_reader(fs::File::open(payload).unwrap()).unwrap(),
            (length, sha256)
        );
        assert_eq!(
            output::<rpc::Downloads>(peer.call::<rpc::Downloads>(&()).await),
            vec![record]
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("replacement download reservation deadline");
}

#[tokio::test]
async fn downloads_verify_bytes_and_survive_workspace_restart() {
    use cate_protocol::document_rpc;
    use cate_transport::BulkTransferLimits;

    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&config).await;
        let mut public = Peer::connect(&config, None).await;
        assert!(matches!(public.call::<rpc::Downloads>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
        let mut first = Peer::connect(&config, Some(1)).await;
        let mut second = Peer::connect(&config, Some(2)).await;
        let initial = output::<rpc::PollDownloads>(
            second.call::<rpc::PollDownloads>(&rpc::DownloadPoll { after: None }).await,
        ).expect("initial download snapshot");
        assert!(initial.valid());
        assert!(initial.downloads.is_empty());
        assert!(matches!(public.call::<rpc::PollDownloads>(&rpc::DownloadPoll { after: None }).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
        assert!(matches!(first.call::<rpc::PollDownloads>(&rpc::DownloadPoll { after: Some("invalid".into()) }).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest));
        let bytes = vec![0xAC; cate_protocol::MAX_CONTROL_BYTES + 7];
        let sha256 = cate_foundation::sha256_reader(bytes.as_slice()).unwrap().1;
        let mut draft = rpc::DownloadUpload {
            upload: 1,
            url: "https://example.test/file".into(),
            filename: "../report.bin".into(),
            length: bytes.len() as u64,
            sha256,
            lease: None,
        };
        assert!(matches!(first.call::<rpc::PrepareDownload>(&draft).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest));
        draft.filename = "report.bin".into();
        let oversize = rpc::DownloadUpload { length: rpc::MAX_DOWNLOAD_BYTES + 1, ..draft.clone() };
        assert!(matches!(first.call::<rpc::PrepareDownload>(&oversize).await,
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted));
        let handle = output::<rpc::PrepareDownload>(first.call::<rpc::PrepareDownload>(&draft).await);
        assert_eq!(output::<rpc::PrepareDownload>(first.call::<rpc::PrepareDownload>(&draft).await), handle);
        assert!(matches!(first.call::<rpc::CommitDownload>(&handle).await,
            Reply::Error(error) if error.code == RpcErrorCode::Conflict));
        assert!(matches!(second.call::<rpc::CommitDownload>(&handle).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone));
        assert!(output::<rpc::Downloads>(second.call::<rpc::Downloads>(&()).await).is_empty());
        let document = output::<document_rpc::PrepareUpload>(
            first.call::<document_rpc::PrepareUpload>(&document_rpc::DocumentUploadRequest {
                upload: 1, length: draft.length, sha256,
            }).await
        );
        let document_rpc::DocumentRpcResult::Value(document) = document else {
            panic!("expected document upload grant");
        };
        assert!(matches!(first.call::<rpc::CommitDownload>(&document).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone));

        assert!(matches!(first.call::<document_rpc::ReleaseBulk>(&document).await, Reply::Ok(_)));

        let directory = config.runtime.directory().join("browser/downloads");
        let recovered_stage = directory.join(".staging");
        cate_foundation::prepare_private_directory(&recovered_stage).unwrap();
        fs::write(recovered_stage.join("payload"), b"incomplete old download").unwrap();

        let limits = BulkTransferLimits {
            max_bytes: rpc::MAX_DOWNLOAD_BYTES,
            idle_timeout: Duration::from_secs(3),
        };
        let mut corrupted = bytes.clone();
        corrupted[0] = 0;
        assert!(download_transfer(&config, 1, &handle).await
            .send(corrupted.as_slice(), handle.descriptor.clone(), limits, std::future::pending())
            .await.is_err());
        assert!(matches!(first.call::<rpc::CommitDownload>(&handle).await,
            Reply::Error(error) if matches!(error.code, RpcErrorCode::Conflict | RpcErrorCode::Gone)));
        assert!(output::<rpc::Downloads>(first.call::<rpc::Downloads>(&()).await).is_empty());
        assert!(!fs::read_dir(config.runtime.directory()).unwrap().any(|entry| {
            entry.unwrap().file_name().to_string_lossy().starts_with(".bulk-")
        }));
        draft.upload += 1;
        let handle = output::<rpc::PrepareDownload>(first.call::<rpc::PrepareDownload>(&draft).await);
        download_transfer(&config, 1, &handle).await
            .send(bytes.as_slice(), handle.descriptor.clone(), limits, std::future::pending())
            .await.unwrap();
        let poll = second.send::<rpc::PollDownloads>(&rpc::DownloadPoll {
            after: Some(initial.cursor.clone()),
        }).await;
        assert!(timeout(Duration::from_millis(30), second.receive(poll)).await.is_err());
        let record = output::<rpc::CommitDownload>(first.call::<rpc::CommitDownload>(&handle).await);
        let committed = output::<rpc::PollDownloads>(second.receive(poll).await)
            .expect("committed download snapshot");
        assert_ne!(committed.cursor, initial.cursor);
        assert_eq!(committed.downloads.as_slice(), std::slice::from_ref(&record));
        assert!(!recovered_stage.exists());
        assert_eq!(record.filename, draft.filename);
        assert_eq!(record.url, draft.url);
        assert_eq!(record.length, draft.length);
        assert_eq!(record.sha256, sha256);
        assert_eq!(output::<rpc::CommitDownload>(first.call::<rpc::CommitDownload>(&handle).await), record);
        assert_eq!(output::<rpc::Downloads>(second.call::<rpc::Downloads>(&()).await).as_slice(),
            std::slice::from_ref(&record));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::connect(&config, Some(2)).await;
        assert_eq!(output::<rpc::Downloads>(peer.call::<rpc::Downloads>(&()).await).as_slice(),
            std::slice::from_ref(&record));
        let target = rpc::DownloadId { id: record.id };
        let read = output::<rpc::OpenDownload>(peer.call::<rpc::OpenDownload>(&target).await);
        let stored = download_transfer(&config, 2, &read).await
            .receive(Vec::new(), read.descriptor.clone(), limits, std::future::pending())
            .await.unwrap();
        assert_eq!(stored, bytes);

        let package = config.runtime.directory().join("browser/downloads").join(&target.id);
        let payload = package.join("payload");
        fs::write(&payload, &corrupted).unwrap();
        assert!(matches!(peer.call::<rpc::OpenDownload>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Internal));
        let mut public = Peer::connect(&config, None).await;
        assert!(matches!(public.call::<rpc::RemoveDownload>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized));
        assert!(matches!(peer.call::<rpc::RemoveDownload>(&rpc::DownloadId { id: "../history.json".into() }).await,
            Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest));

        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"outside").unwrap();
        let retiring = directory.join(".removing");
        std::os::unix::fs::symlink(&outside, &retiring).unwrap();
        assert!(matches!(peer.call::<rpc::Downloads>(&()).await,
            Reply::Error(error) if error.code == RpcErrorCode::Internal));
        assert!(matches!(peer.call::<rpc::RemoveDownload>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Internal));
        assert!(package.is_dir());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"outside");
        fs::remove_file(&retiring).unwrap();

        cate_foundation::prepare_private_directory(&retiring).unwrap();
        fs::write(retiring.join("payload"), b"left by interrupted removal").unwrap();
        output::<rpc::RemoveDownload>(peer.call::<rpc::RemoveDownload>(&target).await);
        let removed = output::<rpc::PollDownloads>(peer.call::<rpc::PollDownloads>(
            &rpc::DownloadPoll { after: Some(committed.cursor) }).await)
            .expect("removed download snapshot");
        assert_eq!(removed, initial);
        assert!(!retiring.exists());
        assert!(!package.exists());
        output::<rpc::RemoveDownload>(peer.call::<rpc::RemoveDownload>(&target).await);
        assert!(output::<rpc::Downloads>(peer.call::<rpc::Downloads>(&()).await).is_empty());
        assert!(matches!(peer.call::<rpc::OpenDownload>(&target).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone));
        // A previously issued lease reads the same snapshot, even if the
        // package was modified or unlinked after the lease was created.
        let retried = download_transfer(&config, 2, &read).await
            .receive(Vec::new(), read.descriptor, limits, std::future::pending())
            .await.unwrap();
        assert_eq!(retried, bytes);
        assert!(fs::read_dir(&directory).unwrap().next().is_none());

        let handle = output::<rpc::PrepareDownload>(peer.call::<rpc::PrepareDownload>(&draft).await);
        download_transfer(&config, 2, &handle).await
            .send(bytes.as_slice(), handle.descriptor.clone(), limits, std::future::pending())
            .await.unwrap();
        let pending_removal = output::<rpc::CommitDownload>(peer.call::<rpc::CommitDownload>(&handle).await);
        stop.send(()).unwrap();
        task.await.unwrap();

        // Recreate the durable rename boundary of an interrupted removal.
        fs::rename(directory.join(&pending_removal.id), &retiring).unwrap();
        fs::File::open(&directory).unwrap().sync_all().unwrap();
        assert!(retiring.join("payload").exists());
        let (stop, task) = start(&config).await;
        let mut peer = Peer::connect(&config, Some(2)).await;
        assert!(output::<rpc::Downloads>(peer.call::<rpc::Downloads>(&()).await).is_empty());
        assert!(!retiring.exists());
        assert!(fs::read_dir(&directory).unwrap().next().is_none());
        stop.send(()).unwrap();
        task.await.unwrap();
    }).await.expect("native browser downloads fixture deadline");
}

fn output<M: RpcMethod>(reply: Reply) -> M::Output {
    let Reply::Ok(value) = reply else {
        panic!("expected {} output, got {reply:?}", M::SPEC.name);
    };
    M::decode_output(value).unwrap()
}
