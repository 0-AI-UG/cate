use super::*;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{DocumentMutation, DocumentRpcResult, OperationKey, document_rpc as document};

async fn start_browser_workspace(config: &EngineConfig) -> (oneshot::Sender<()>, JoinHandle<()>) {
    let runtime = config.start_local_terminals().await.unwrap();
    let (stop, stopping) = oneshot::channel();
    let task = tokio::spawn(async {
        runtime
            .serve(async { stopping.await.unwrap() })
            .await
            .unwrap();
    });
    (stop, task)
}

async fn publish_panel(peer: &mut Peer, panel: &PanelId, url: &str) -> rpc::BrowserPageTarget {
    let DocumentRpcResult::Value(base) =
        output::<document::Snapshot>(peer.call::<document::Snapshot>(&()).await)
    else {
        panic!("initial Browser workspace snapshot expected");
    };
    let mutation = DocumentMutation {
        epoch: base.epoch,
        base_sequence: base.sequence,
        key: OperationKey {
            client: ClientId::new("download-owner-fixture").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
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
                    stack: DockId::new("fixture-dock").unwrap(),
                },
            }],
            discard: Default::default(),
        },
    };
    assert!(matches!(
        output::<document::Apply>(peer.call::<document::Apply>(&mutation).await),
        DocumentRpcResult::Value(_)
    ));
    let DocumentRpcResult::Value(current) =
        output::<document::Snapshot>(peer.call::<document::Snapshot>(&()).await)
    else {
        panic!("confirmed Browser workspace snapshot expected");
    };
    rpc::BrowserPageTarget::capture(&current, panel, 1).unwrap()
}

#[tokio::test]
async fn the_captured_download_outlives_the_renderer_lease_and_refuses_foreign_cancellation() {
    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("data")).unwrap();
        let (stop, task) = start_browser_workspace(&config).await;
        let mut editor = Peer::connect(&config, Some(1)).await;
        // The two renderer connections share an identity. The resource owner
        // still needs to match the specific connection that captured it.
        let mut owner =
            Peer::connect_with_features(&config, Some(2), vec!["pageDriver".into()]).await;
        let mut other =
            Peer::connect_with_features(&config, Some(2), vec!["pageDriver".into()]).await;
        let panel = PanelId::new("download-panel").unwrap();
        let target = publish_panel(&mut editor, &panel, "https://example.test/download").await;
        let lease = output::<rpc::ClaimPage>(owner.call::<rpc::ClaimPage>(&target).await);
        let bytes = b"private fixture payload";
        let mut upload = small_download(1, "captured.txt".into(), bytes);
        upload.lease = Some(lease.clone());
        let handle =
            output::<rpc::PrepareDownload>(owner.call::<rpc::PrepareDownload>(&upload).await);

        assert!(!output::<document::ReleaseBulk>(
            other.call::<document::ReleaseBulk>(&handle).await
        ));
        assert!(matches!(
            other.call::<rpc::CommitDownload>(&handle).await,
            Reply::Error(error) if error.code == RpcErrorCode::Gone
        ));
        assert!(output::<rpc::Downloads>(other.call::<rpc::Downloads>(&()).await).is_empty());

        output::<rpc::ReleasePage>(owner.call::<rpc::ReleasePage>(&lease).await);
        let replacement = output::<rpc::ClaimPage>(other.call::<rpc::ClaimPage>(&target).await);
        assert_ne!(replacement, lease);
        let retired_capture = rpc::DownloadUpload {
            upload: 2,
            ..upload.clone()
        };
        assert!(matches!(
            owner.call::<rpc::PrepareDownload>(&retired_capture).await,
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized
        ));

        let committed = complete_small_download(&config, &mut owner, 2, &handle, bytes).await;
        assert_eq!(committed.filename, "captured.txt");
        assert_eq!(committed.length, bytes.len() as u64);
        assert_eq!(
            output::<rpc::CommitDownload>(owner.call::<rpc::CommitDownload>(&handle).await),
            committed
        );
        assert_eq!(
            output::<rpc::Downloads>(other.call::<rpc::Downloads>(&()).await),
            [committed]
        );
        drop((editor, owner, other));
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("captured Browser download fixture deadline");
}

#[tokio::test]
#[ignore = "gap: browser-download-owner-concurrency"]
async fn one_download_owner_retains_its_first_active_capture_after_twenty_more_start() {
    let (active_count, first_cancellable) = timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("data")).unwrap();
        let (stop, task) = start_browser_workspace(&config).await;
        let mut editor = Peer::connect(&config, Some(1)).await;
        let mut owner =
            Peer::connect_with_features(&config, Some(2), vec!["pageDriver".into()]).await;
        let panel = PanelId::new("download-panel").unwrap();
        let target = publish_panel(&mut editor, &panel, "https://example.test/download").await;
        let lease = output::<rpc::ClaimPage>(owner.call::<rpc::ClaimPage>(&target).await);
        let mut grants = Vec::new();
        for index in 1..=21 {
            let mut request = small_download(index, format!("capture-{index}.txt"), b"fixture");
            request.lease = Some(lease.clone());
            grants.push(output::<rpc::PrepareDownload>(
                owner.call::<rpc::PrepareDownload>(&request).await,
            ));
        }
        let mut released = Vec::new();
        for handle in grants {
            released.push(output::<document::ReleaseBulk>(
                owner.call::<document::ReleaseBulk>(&handle).await,
            ));
        }

        drop((editor, owner));
        stop.send(()).unwrap();
        task.await.unwrap();
        (released.iter().filter(|&&live| live).count(), released[0])
    })
    .await
    .expect("concurrent Browser capture fixture deadline");

    assert_eq!(
        (active_count, first_cancellable),
        (21, true),
        "all 21 active captures must remain individually cancellable by their owning renderer"
    );
}

#[tokio::test]
async fn browser_download_snapshot_publishes_panel_origin_and_newest_completion_first() {
    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start_browser_workspace(&config).await;
        let mut editor = Peer::connect(&config, Some(1)).await;
        let mut driver =
            Peer::connect_with_features(&config, Some(2), vec!["pageDriver".into()]).await;
        let panel = PanelId::new("ordered-downloads").unwrap();
        let url = "http://127.0.0.1:4173/download";
        let target = publish_panel(&mut editor, &panel, url).await;
        let lease = output::<rpc::ClaimPage>(driver.call::<rpc::ClaimPage>(&target).await);
        let mut completion_order = Vec::new();
        let bytes = b"private fixture payload";
        for (upload, filename) in [(1, "older.txt"), (2, "newer.txt")] {
            let draft = rpc::DownloadUpload {
                url: url.into(),
                lease: Some(lease.clone()),
                ..small_download(upload, filename.into(), bytes)
            };
            let grant =
                output::<rpc::PrepareDownload>(driver.call::<rpc::PrepareDownload>(&draft).await);
            let record = complete_small_download(&config, &mut driver, 2, &grant, bytes).await;
            assert_eq!(record.origin.as_ref(), Some(&target));
            completion_order.push(record);
            // Completion timestamps are stored with millisecond precision.
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(completion_order[0].completed_at < completion_order[1].completed_at);
        completion_order.reverse();
        let snapshot = output::<rpc::PollDownloads>(
            editor
                .call::<rpc::PollDownloads>(&rpc::DownloadPoll { after: None })
                .await,
        )
        .expect("download snapshot");
        assert_eq!(snapshot.downloads, completion_order);
        drop((editor, driver));
        stop.send(()).unwrap();
        task.await.unwrap();
    })
    .await
    .expect("ordered Browser download fixture deadline");
}
