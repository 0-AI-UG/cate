//! The native runtime serves exact, connection-scoped captures of workspace files.
use super::*;
use cate_protocol::trust_rpc;

#[test]
fn untrusted_workspace_serves_exact_html_and_style_file_captures() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir_all(root.join("site/styles")).unwrap();
        let html = br#"<!doctype html><link rel="stylesheet" href="styles/fixture%20theme.css"><img src="logo.svg"><script>document.title='fixture';</script>"#;
        let sheet = b"body { color: rgb(10 20 30); }\n";
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#;
        fs::write(root.join("site/index.html"), html).unwrap();
        fs::write(root.join("site/styles/fixture theme.css"), sheet).unwrap();
        fs::write(root.join("site/logo.svg"), svg).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        assert!(!trust.current().trusted);
        let (stop, task) = serve(runtime);
        let mut reader = Peer::open(&config, Some(41), false).await;
        let mut other = Peer::open(&config, Some(42), false).await;
        for (number, name, bytes) in [
            (1, "site/index.html", html.as_slice()),
            (2, "site/styles/fixture theme.css", sheet.as_slice()),
            (3, "site/logo.svg", svg.as_slice()),
        ] {
            let handle = reader.read_file(&request(number, name, 1024)).await;
            denied(&config, 42, handle.clone()).await;
            assert_eq!(download(&config, 41, handle.clone()).await.unwrap(), bytes);
            assert!(reader.release(&handle).await);
        }
        let missing = other
            .call::<rpc::Read>(&request(3, "site/styles/absent.css", 1024))
            .await;
        rejected(missing, RpcErrorCode::Gone);
        assert!(!trust.current().trusted);
        ok::<trust_rpc::Change>(
            &mut reader,
            &trust_rpc::TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            },
        )
        .await;
        assert!(trust.current().trusted);
        let page = reader.read_file(&request(4, "site/index.html", 1024)).await;
        assert_eq!(download(&config, 41, page.clone()).await.unwrap(), html);
        assert!(reader.release(&page).await);
        drop((trust, reader, other));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn workspace_directory_and_explicit_index_have_distinct_file_capture_boundaries() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("site")).unwrap();
        let html = b"<link href=\"css/a b.css\">";
        fs::write(root.join("site/index.html"), html).unwrap();
        let (stop, task) = start(&config).await;
        let mut reader = Peer::open(&config, Some(41), false).await;
        let directory = reader.call::<rpc::Read>(&request(1, "site", 1024)).await;
        assert!(
            matches!(directory, Reply::Error(_)),
            "file capture must distinguish a directory from index bytes: {directory:?}"
        );
        let handle = reader.read_file(&request(2, "site/index.html", 1024)).await;
        assert_eq!(download(&config, 41, handle.clone()).await.unwrap(), html);
        assert!(reader.release(&handle).await);
        drop(reader);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn workspace_configuration_keeps_runtime_data_outside_the_file_capture_root() {
    let (fixture, config) = config();
    let workspace = config.runtime.workspace();
    assert!(!config.runtime.directory().starts_with(workspace));
    let nested = workspace.join("runtime-data");
    let outside_alias = fixture.root().join("data-alias");
    symlink(workspace, &outside_alias).unwrap();
    for rejected_root in [&nested, &outside_alias.join("runtime-data")] {
        let error = EngineConfig::new(workspace, rejected_root)
            .err()
            .expect("runtime data inside the file-capture root must be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            "runtime data must be outside the workspace"
        );
        assert!(!rejected_root.exists());
    }
}
