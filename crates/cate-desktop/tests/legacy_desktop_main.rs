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
        let host = b"localhost";
        let port = 3000_u16;
        let [high, low] = port.to_be_bytes();
        let mut request = token.to_vec();
        request.extend_from_slice(&[b'C', b'B', b'P', b'1', 1, high, low, host.len() as u8]);
        request.extend_from_slice(host);
        browser.write_all(&request).await.unwrap();

        let dial = connector.next_request().await.unwrap();
        assert_eq!(dial.port().get(), port);
        workspace.authorize_browser_loopback(dial).await;

        assert_eq!(browser.read_u8().await.unwrap(), 1);
        assert_eq!(browser.read(&mut [0]).await.unwrap(), 0);
    })
    .await
    .expect("disconnected workspace loopback must refuse without waiting for a runtime");
}
