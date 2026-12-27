#![cfg(unix)]

use cate_desktop::LocalDocumentSession;
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_model::ClientId;
use cate_protocol::{ClientDeclaration, file_rpc::FilePath};
use cate_test_support::TestRun;
use std::{fs, path::Path, sync::Arc, time::Duration};

#[tokio::test]
#[ignore = "gap: native-rpc-pre-ready-file-read-queue"]
async fn a_first_connection_dispatches_a_file_read_submitted_before_ready() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("project");
        fs::create_dir(&project).unwrap();
        fs::create_dir(project.join("observed")).unwrap();
        fs::write(project.join("observed/first.txt"), b"listing member").unwrap();
        fs::write(project.join("early.txt"), b"exact early text").unwrap();
        fs::write(project.join("control.txt"), b"post-ready control").unwrap();
        let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local(Arc::new(PanelDocumentGuard::stateless().unwrap())).await.unwrap();
        let (stop, closed) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = closed.await; }));
        let mut desktop = LocalDocumentSession::new(ClientId::new("cold-rpc-client").unwrap());
        let early = desktop.read_file(FilePath::Utf8("early.txt".into()), 128);
        let directory = FilePath::Utf8("observed".into());
        let early_listing = desktop.open_directory(cate_desktop::FilesView::new(1), directory.clone());
        assert!(desktop.take_file_result().is_none());
        assert!(desktop.take_directory_page(cate_desktop::FilesView::new(1)).is_none());
        desktop.connect(&config.runtime.socket(), ClientDeclaration { kind: Default::default(),
            public_key: vec![93], name: "Private readiness fixture".into(), features: vec!["canvas".into()],
        }).await.unwrap();
        while desktop.core().state() != cate_client::DocumentConnectionState::Live {
            desktop.step().await.unwrap();
        }
        desktop.read_file(FilePath::Utf8("control.txt".into()), 128).unwrap();
        let listing = match &early_listing {
            Ok(id) => *id,
            Err(_) => desktop.open_directory(cate_desktop::FilesView::new(1), directory).unwrap(),
        };
        let mut returned = Vec::new();
        let mut page = None;
        let mut found_control = false;
        while !found_control || page.is_none() {
            if let Some(result) = desktop.take_file_result() {
                let content = result.result.unwrap().bytes;
                found_control |= content == b"post-ready control";
                returned.push(content);
            }
            if page.is_none() {
                page = desktop.take_directory_page(cate_desktop::FilesView::new(1));
            }
            if !found_control || page.is_none() {
                desktop.step().await.unwrap();
            }
        }
        desktop.disconnect();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let page = page.unwrap();
        assert_eq!(page.listing, listing);
        assert!(page.page.complete);
        assert_eq!(page.page.entries.len(), 1);
        assert_eq!(page.page.entries[0].name, FilePath::UnixBytes(b"first.txt".to_vec()));
        assert!(early.is_ok() && early_listing.is_ok(), "read and listing submitted before readiness must both be retained: read={early:?}, listing={early_listing:?}; completed reads={returned:?}");
        assert_eq!(returned, [b"exact early text".to_vec(), b"post-ready control".to_vec()]);
    }).await.unwrap();
}
