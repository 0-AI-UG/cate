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
        fs::write(project.join("early.txt"), b"exact early text").unwrap();
        fs::write(project.join("control.txt"), b"post-ready control").unwrap();
        let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local(Arc::new(PanelDocumentGuard::stateless().unwrap())).await.unwrap();
        let (stop, closed) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = closed.await; }));
        let mut desktop = LocalDocumentSession::new(ClientId::new("cold-rpc-client").unwrap());
        let early = desktop.read_file(FilePath::Utf8("early.txt".into()), 128);
        assert!(desktop.take_file_result().is_none());
        desktop.connect(&config.runtime.socket(), ClientDeclaration {
            public_key: vec![93], name: "Private readiness fixture".into(), features: vec!["canvas".into()],
        }).await.unwrap();
        while desktop.core().state() != cate_client::DocumentConnectionState::Live {
            desktop.step().await.unwrap();
        }
        desktop.read_file(FilePath::Utf8("control.txt".into()), 128).unwrap();
        let mut returned = Vec::new();
        loop {
            if let Some(result) = desktop.take_file_result() {
                let content = result.result.unwrap().bytes;
                let found_control = content == b"post-ready control";
                returned.push(content);
                if found_control { break; }
            }
            desktop.step().await.unwrap();
        }
        desktop.disconnect();
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(early.is_ok(), "a file read submitted before connection readiness was refused: {early:?}; completed: {returned:?}");
        assert_eq!(returned, [b"exact early text".to_vec(), b"post-ready control".to_vec()]);
    }).await.unwrap();
}
