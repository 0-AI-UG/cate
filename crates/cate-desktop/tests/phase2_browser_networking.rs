use cate_desktop::PageConnector;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

fn dial_record(nonce: &[u8; 32], scheme: u8, port: u16, host: &str) -> Vec<u8> {
    [
        nonce.as_slice(),
        b"CBP1",
        &[scheme],
        &port.to_be_bytes(),
        &[host.len().try_into().unwrap()],
        host.as_bytes(),
    ]
    .concat()
}

async fn assert_private_routes_denied(connector: &mut PageConnector, nonce: &[u8; 32]) {
    timeout(Duration::from_secs(3), async {
        for (scheme, destination) in [
            (1, "192.168.1.1"),
            (3, "192.168.1.1"),
            (2, "169.254.169.254"),
            (1, "[fd00::1]"),
        ] {
            let mut socket = TcpStream::connect(connector.endpoint()).await.unwrap();
            socket
                .write_all(&dial_record(nonce, scheme, 12345, destination))
                .await
                .unwrap();
            tokio::select! {
                biased;
                opening = connector.next_request() => {
                    panic!("private destination {destination} reached workspace tunnel admission: {}", opening.is_some());
                }
                status = socket.read_u8() => assert_eq!(status.unwrap(), 1, "{destination} was not denied"),
            }
        }
    })
    .await
    .expect("the protected Browser connector must refuse locally");
}

#[tokio::test]
async fn private_browser_destinations_are_denied_before_the_workspace_can_open_a_tunnel() {
    let nonce = [41; 32];
    let mut connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), nonce)
        .await
        .unwrap();
    // Names are left out: this connector would ask a real name server.
    assert_private_routes_denied(&mut connector, &nonce).await;

    timeout(Duration::from_secs(3), async {
        let mut socket = TcpStream::connect(connector.endpoint()).await.unwrap();
        socket
            .write_all(&dial_record(&nonce, 2, 8443, "app.localhost"))
            .await
            .unwrap();
        let opening = connector.next_request().await.unwrap();
        assert_eq!(opening.port().get(), 8443);
        assert_eq!(
            socket.try_read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        opening.complete(Err(std::io::Error::other("fixture did not open a tunnel")));
        assert_eq!(socket.read_u8().await.unwrap(), 1);
    })
    .await
    .expect("canonical loopback must still reach workspace tunnel admission");
}
