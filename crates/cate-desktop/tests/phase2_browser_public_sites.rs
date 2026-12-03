use cate_desktop::PageConnector;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

#[tokio::test]
#[ignore = "gap: public-browser-https-admission"]
async fn protected_browser_can_authorize_the_public_https_destination() {
    let nonce = [78; 32];
    let mut connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), nonce)
        .await
        .unwrap();
    let mut dial = TcpStream::connect(connector.endpoint()).await.unwrap();
    let host = b"example.com";
    let header = [
        nonce.as_slice(),
        b"CBP1",
        &[2],
        &443_u16.to_be_bytes(),
        &[host.len().try_into().unwrap()],
        host,
    ]
    .concat();
    dial.write_all(&header).await.unwrap();

    // Observe the admission decision at the local connector. No authorizer,
    // DNS query, credentials, or public network connection are involved.
    timeout(Duration::from_secs(3), async {
        tokio::select! {
            biased;
            request = connector.next_request() => {
                let request = request.expect("connector remained available");
                assert_eq!(request.port().get(), 443);
            }
            status = dial.read_u8() => {
                assert_ne!(
                    status.unwrap(), 1,
                    "the workspace Browser connector denied the example.com HTTPS destination before authorization"
                );
                panic!("the connector reported readiness without authorization");
            }
        }
    })
    .await
    .expect("the Browser connector must report an admission decision");
}
