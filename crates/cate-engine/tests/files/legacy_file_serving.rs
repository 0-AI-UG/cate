//! The native runtime serves exact, connection-scoped captures of workspace files.
use super::*;

#[test]
fn untrusted_workspace_serves_exact_html_and_style_file_captures() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir_all(root.join("site/styles")).unwrap();
        let html = br#"<!doctype html><link rel="stylesheet" href="styles/fixture%20theme.css"><script>document.title='fixture';</script>"#;
        let sheet = b"body { color: rgb(10 20 30); }\n";
        fs::write(root.join("site/index.html"), html).unwrap();
        fs::write(root.join("site/styles/fixture theme.css"), sheet).unwrap();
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
        drop((trust, reader, other));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
