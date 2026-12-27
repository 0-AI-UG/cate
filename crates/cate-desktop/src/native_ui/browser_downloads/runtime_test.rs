use super::{AfterSave, DownloadAction, DownloadSession, FinishedSave};
use cate_client::DocumentConnectionState;
use cate_desktop::{BrowserDownloadTransferKind, LocalDocumentSession, LocalReconnectSession};
use cate_foundation::paths::{DataPaths, WorkspacePaths};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, browser_data_rpc::MAX_BUFFERED_DOWNLOAD_BYTES};
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command, time::Duration};
use tokio::time::timeout;

#[tokio::test]
async fn downloads_view_cancels_a_partially_staged_save_and_retries_with_a_fresh_picker() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let folder = fixture.root().join("p");
        let data = fixture.root().join("d");
        fs::create_dir(&folder).unwrap();
        let paths = WorkspacePaths::new(&folder, &DataPaths::new(&data).unwrap()).unwrap();
        let engine =
            std::env::var_os("CATE_TEST_ENGINE").expect("inject the current fixture engine");
        let mut runtime = FixtureProcess::spawn(
            Command::new(engine)
                .arg("serve")
                .arg(&folder)
                .arg("--data-root")
                .arg(data)
                .current_dir(fixture.root()),
        )
        .unwrap();
        assert_eq!(
            runtime.read_json("").await.unwrap()["runtime_id"],
            paths.runtime_id()
        );
        let mut client = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("downloads-view-fixture").unwrap()),
            paths.socket(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![1],
                name: "Downloads view fixture".into(),
                features: vec!["pageDriver".into()],
            },
        );
        while client.session().core().state() != DocumentConnectionState::Live {
            client.step().await.unwrap();
        }
        let bytes = vec![0xC7; MAX_BUFFERED_DOWNLOAD_BYTES as usize];
        assert!(client.publish_browser_download(
            "https://fixture.invalid/download".into(),
            "fixture.bin".into(),
            bytes.clone(),
        ));
        let record = loop {
            if let Some(result) = client.take_browser_download_publication() {
                break result.unwrap();
            }
            client.step().await.unwrap();
        };
        let mut view = DownloadSession::default();
        view.reconcile(&mut client);
        while !view.snapshot().can_save(&record) {
            client.step().await.unwrap();
            view.reconcile(&mut client);
        }
        let destination = folder.join("exported.bin");
        let save = || DownloadAction::Save {
            record: Box::new(record.clone()),
            destination: destination.clone(),
            then: AfterSave::Open,
        };
        view.act(&mut client, save());
        let mut progress = client.subscribe_browser_download_progress();
        let partial = loop {
            if let Some(sample) = *progress.borrow_and_update()
                && sample.transferred_bytes > 0
            {
                assert_eq!(sample.kind, BrowserDownloadTransferKind::Save);
                assert_eq!(sample.total_bytes, bytes.len() as u64);
                assert!(sample.transferred_bytes < sample.total_bytes);
                break sample;
            }
            // The view worker whose step owns the real socket yields at staging
            // IO. Stop polling it as soon as the first partial count is visible.
            tokio::select! {
                biased;
                changed = progress.changed() => changed.unwrap(),
                completed = client.step() => { completed.unwrap(); }
            }
        };
        view.reconcile(&mut client);
        let (sequence, progress_bytes) = view.snapshot().saving(&record).unwrap();
        assert_eq!(
            progress_bytes,
            Some((partial.transferred_bytes, partial.total_bytes))
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        assert!(!destination.exists());
        view.act(&mut client, DownloadAction::Cancel(sequence));
        while view.save_active() {
            client.step().await.unwrap();
            view.reconcile(&mut client);
        }
        assert!(view.snapshot().saved(&record).is_none());
        assert!(view.snapshot().finished().is_none());
        assert!(progress.borrow().is_none());
        assert!(!destination.exists());
        assert_eq!(
            client.session().core().state(),
            DocumentConnectionState::Live
        );
        timeout(Duration::from_secs(3), async {
            loop {
                if tokio::fs::read_dir(&folder)
                    .await
                    .unwrap()
                    .next_entry()
                    .await
                    .unwrap()
                    .is_none()
                {
                    break;
                }
            }
        })
        .await
        .expect("cancelled save left a private staging directory");

        while !view.snapshot().can_save(&record) {
            client.step().await.unwrap();
            view.reconcile(&mut client);
        }
        view.act(&mut client, save());
        assert!(view.save_active());
        while view.save_active() {
            client.step().await.unwrap();
            view.reconcile(&mut client);
        }
        let retried = sequence + 1;
        assert_eq!(
            view.snapshot().finished(),
            Some(&FinishedSave {
                sequence: retried,
                path: destination.clone(),
                then: AfterSave::Open,
            })
        );
        assert_eq!(view.snapshot().saved(&record), Some(&destination));
        assert_eq!(fs::read(&destination).unwrap(), bytes);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

        // The peer view sees the completed record. Its local open and reveal
        // require a separately saved destination on that client.
        let mut peer = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("downloads-peer").unwrap()),
            paths.socket(),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![2],
                name: "Downloads peer fixture".into(),
                features: vec!["pageDriver".into()],
            },
        );
        while peer.session().core().state() != DocumentConnectionState::Live {
            peer.step().await.unwrap();
        }
        let mut peer_view = DownloadSession::default();
        peer_view.reconcile(&mut peer);
        while !peer_view.snapshot().can_save(&record) {
            peer.step().await.unwrap();
            peer_view.reconcile(&mut peer);
        }
        assert_eq!(
            peer_view.snapshot().records(),
            std::slice::from_ref(&record)
        );
        assert!(peer_view.snapshot().saved(&record).is_none());
        assert!(!peer_view.save_active());
        peer.stop();

        client.stop();
        kill_process(
            Pid::from_raw(runtime.id().try_into().unwrap()).unwrap(),
            Signal::TERM,
        )
        .unwrap();
        assert!(runtime.wait().await.unwrap().success());
    })
    .await
    .expect("browser Downloads view runtime fixture deadline");
}
