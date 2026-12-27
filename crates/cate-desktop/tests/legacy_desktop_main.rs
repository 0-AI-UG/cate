use cate_desktop::{LocalDocumentSession, LocalReconnectSession, PageConnector};
use cate_model::ClientId;
use cate_protocol::ClientDeclaration;
use cate_test_support::TestRun;
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

#[tokio::test]
async fn browser_loopback_refuses_a_workspace_without_an_active_attachment() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let session = LocalDocumentSession::new(ClientId::new("legacy-desktop-fixture").unwrap());
    let mut workspace = LocalReconnectSession::new(
        session,
        fixture.root().join("unopened-runtime.sock"),
        ClientDeclaration {
            kind: Default::default(),
            public_key: vec![3],
            name: "Desktop connector fixture".into(),
            features: Vec::new(),
        },
    );
    let token = [0x4d; 32];
    let mut connector = PageConnector::bind("127.0.0.1:0".parse().unwrap(), token)
        .await
        .unwrap();

    timeout(Duration::from_secs(3), async {
        let mut browser = TcpStream::connect(connector.endpoint()).await.unwrap();
        let port = 3000_u16;
        // `cate:` and the token in hexadecimal.
        let login = "Y2F0ZTo0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRkNGQ0ZDRk";
        let connect = format!(
            "CONNECT localhost:{port} HTTP/1.1\r\nProxy-Authorization: Basic {login}\r\n\r\n"
        );
        browser.write_all(connect.as_bytes()).await.unwrap();

        let dial = connector.next_request().await.unwrap();
        assert_eq!(dial.port().get(), port);
        workspace.authorize_browser_loopback(dial).await;

        let mut answer = String::new();
        browser.read_to_string(&mut answer).await.unwrap();
        assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.starts_with("HTTP/1.1 "), "{answer}");
    })
    .await
    .expect("disconnected workspace loopback must refuse without waiting for a runtime");
}
