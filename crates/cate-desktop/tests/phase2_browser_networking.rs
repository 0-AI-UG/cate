use cate_desktop::PageConnector;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const NONCE: [u8; 32] = [41; 32];
/// `cate:` and the nonce, as the page host logs in.
const LOGIN: &str =
    "Y2F0ZToyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5MjkyOTI5";

async fn ask(connector: &PageConnector, destination: &str) -> TcpStream {
    let mut socket = TcpStream::connect(connector.endpoint()).await.unwrap();
    let request = format!(
        "CONNECT {destination} HTTP/1.1\r\nHost: {destination}\r\nProxy-Authorization: Basic {LOGIN}\r\n\r\n"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    socket
}

async fn status(socket: &mut TcpStream) -> String {
    let mut answer = [0; 12];
    socket.read_exact(&mut answer).await.unwrap();
    String::from_utf8(answer.to_vec()).unwrap()
}

async fn assert_private_routes_denied(connector: &mut PageConnector) {
    timeout(Duration::from_secs(3), async {
        for destination in [
            "192.168.1.1:80",
            "192.168.1.1:12345",
            "169.254.169.254:443",
            "[fd00::1]:12345",
        ] {
            let mut socket = ask(connector, destination).await;
            tokio::select! {
                biased;
                opening = connector.next_request() => {
                    panic!("private destination {destination} reached workspace tunnel admission: {}", opening.is_some());
                }
                status = status(&mut socket) => assert_eq!(status, "HTTP/1.1 403", "{destination}"),
            }
        }
    })
    .await
    .expect("the protected Browser connector must refuse locally");
}

#[tokio::test]
async fn private_browser_destinations_are_denied_before_the_workspace_can_open_a_tunnel() {
    let mut connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), NONCE)
        .await
        .unwrap();
    // Names are left out: this connector would ask a real name server.
    assert_private_routes_denied(&mut connector).await;

    timeout(Duration::from_secs(3), async {
        let mut socket = ask(&connector, "app.localhost:8443").await;
        let opening = connector.next_request().await.unwrap();
        assert_eq!(opening.port().get(), 8443);
        assert_eq!(
            socket.try_read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        opening.complete(Err(std::io::Error::other("fixture did not open a tunnel")));
        assert_eq!(status(&mut socket).await, "HTTP/1.1 502");
    })
    .await
    .expect("canonical loopback must still reach workspace tunnel admission");
}
