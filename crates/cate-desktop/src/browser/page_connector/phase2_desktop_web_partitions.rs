use super::*;
use cate_client::DocumentConnectionState;
use cate_foundation::{
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_model::ClientId;
use cate_protocol::ClientDeclaration;
use cate_test_support::{FixtureProcess, TestRun};
use rustix::process::{Pid, Signal, kill_process};
use std::{fs, path::Path, process::Command};

async fn open_runtime(
    root: &Path,
    name: &str,
    key: u8,
) -> (FixtureProcess, crate::LocalDocumentSession) {
    let workspace = root.join(name);
    fs::create_dir(&workspace).unwrap();
    let paths = WorkspacePaths::new(&workspace, &DataPaths::new(&root.join("d")).unwrap()).unwrap();
    let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject a private fixture engine");
    let mut process = FixtureProcess::spawn(
        Command::new(engine)
            .args(["serve"])
            .arg(paths.workspace())
            .arg("--data-root")
            .arg(paths.data_root())
            .env("HOME", root.join("home"))
            .current_dir(root),
    )
    .unwrap();
    assert_eq!(
        process.read_json("").await.unwrap()["runtime_id"],
        paths.runtime_id()
    );

    let mut client = crate::LocalDocumentSession::new(ClientId::new(name).unwrap());
    client
        .connect(
            &paths.socket(),
            ClientDeclaration {
                public_key: vec![key],
                name: name.into(),
                features: Vec::new(),
            },
        )
        .await
        .unwrap();
    while client.core().state() != DocumentConnectionState::Live {
        client.step().await.unwrap();
    }
    (process, client)
}

async fn connect_page(
    connector: &PageConnector,
    nonce: [u8; 32],
    scheme: u8,
    port: u16,
    authority: &[u8],
) -> TcpStream {
    let mut stream = TcpStream::connect(connector.endpoint()).await.unwrap();
    let mut request = b"CBP1".to_vec();
    request.push(scheme);
    request.extend_from_slice(&port.to_be_bytes());
    request.push(u8::try_from(authority.len()).unwrap());
    request.extend_from_slice(authority);
    stream.write_all(&nonce).await.unwrap();
    stream.write_all(&request).await.unwrap();
    stream
}

async fn forward(
    connector: &mut PageConnector,
    client: &mut crate::LocalDocumentSession,
    origin: &TcpListener,
    nonce: [u8; 32],
    scheme: u8,
) -> (TcpStream, TcpStream) {
    let port = origin.local_addr().unwrap().port();
    let mut browser = connect_page(connector, nonce, scheme, port, b"localhost").await;
    let request = connector.next_request().await.unwrap();
    assert_eq!(request.port().get(), port);
    let opening = client
        .prepare_loopback_tunnel(request.port())
        .await
        .unwrap();
    request.complete(Ok(opening));
    assert_eq!(browser.read_u8().await.unwrap(), READY);
    let (content, _) = origin.accept().await.unwrap();
    (browser, content)
}

async fn upgrade_websocket(page: &mut TcpStream, origin: &mut TcpStream, authority: SocketAddr) {
    let request = format!(
        "GET /kept HTTP/1.1\r\nHost: localhost:{}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        authority.port(),
    );
    let mut received = vec![0; request.len()];
    page.write_all(request.as_bytes()).await.unwrap();
    origin.read_exact(&mut received).await.unwrap();
    assert_eq!(received, request.as_bytes());
    let switching =
        b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    origin.write_all(switching).await.unwrap();
    let mut received = vec![0; switching.len()];
    page.read_exact(&mut received).await.unwrap();
    assert_eq!(received.as_slice(), switching);
}

async fn exchange(page: &mut TcpStream, origin: &mut TcpStream, label: u8) {
    page.write_u8(label).await.unwrap();
    assert_eq!(origin.read_u8().await.unwrap(), label);
    origin.write_u8(label + 1).await.unwrap();
    assert_eq!(page.read_u8().await.unwrap(), label + 1);
}

async fn stop_runtime(mut child: FixtureProcess) {
    let pid = Pid::from_raw(child.id().try_into().unwrap()).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert!(child.wait().await.unwrap().success());
}

#[tokio::test]
async fn retiring_the_last_window_of_a_profile_drains_only_its_live_browser_stream() {
    timeout(Duration::from_secs(30), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = run.root();
        fs::create_dir(data.join("home")).unwrap();
        let profile = data.join("browser/first");
        let neighbor = data.join("browser/neighbor");
        for directory in [&profile, &neighbor] {
            prepare_private_directory(directory).unwrap();
        }
        let (first_engine, mut first_client) = open_runtime(data, "first-runtime", 51).await;
        let (neighbor_engine, mut neighbor_client) =
            open_runtime(data, "neighbor-runtime", 52).await;
        let first_origin = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let neighbor_origin = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();

        let profiles = PageConnectors::default();
        let nonce = [19; 32];
        let first = profiles.lease(&profile, nonce, false).await.unwrap();
        let mut survivor = profiles.lease(&profile, [20; 32], false).await.unwrap();
        let mut other_profile = profiles.lease(&neighbor, [21; 32], false).await.unwrap();
        assert_eq!(first.endpoint(), survivor.endpoint());
        assert_ne!(first.endpoint(), other_profile.endpoint());

        // The authority is only metadata sent to the private IPv4 listener.
        // No non-loopback origin is contacted by the fixture.
        let mut denied = connect_page(
            &first,
            nonce,
            3,
            first_origin.local_addr().unwrap().port(),
            b"192.168.10.77",
        )
        .await;
        assert_eq!(denied.read_u8().await.unwrap(), DENIED);
        assert!(
            timeout(Duration::from_millis(40), survivor.next_request())
                .await
                .is_err()
        );

        let (mut page, mut content) =
            forward(&mut survivor, &mut first_client, &first_origin, nonce, 3).await;
        let (mut other_page, mut other_content) = forward(
            &mut other_profile,
            &mut neighbor_client,
            &neighbor_origin,
            [21; 32],
            1,
        )
        .await;
        upgrade_websocket(&mut page, &mut content, first_origin.local_addr().unwrap()).await;
        exchange(&mut page, &mut content, 41).await;
        exchange(&mut other_page, &mut other_content, 43).await;

        let added_window = profiles.lease(&profile, [23; 32], false).await.unwrap();
        assert_eq!(added_window.endpoint(), survivor.endpoint());
        let mut denied = connect_page(
            &added_window,
            nonce,
            3,
            first_origin.local_addr().unwrap().port(),
            b"192.168.10.77",
        )
        .await;
        assert_eq!(denied.read_u8().await.unwrap(), DENIED);
        assert!(matches!(
            added_window.shared.requests.try_lock().unwrap().try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        exchange(&mut page, &mut content, 45).await;
        drop(added_window);

        drop(first);
        exchange(&mut page, &mut content, 46).await;

        drop(survivor);
        assert_eq!(page.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(content.read(&mut [0]).await.unwrap(), 0);
        exchange(&mut other_page, &mut other_content, 47).await;

        let mut replacement = profiles.lease(&profile, [22; 32], false).await.unwrap();
        let mut stale = connect_page(
            &replacement,
            nonce,
            1,
            first_origin.local_addr().unwrap().port(),
            b"localhost",
        )
        .await;
        assert_eq!(stale.read_u8().await.unwrap(), DENIED);
        let (mut new_page, mut new_content) = forward(
            &mut replacement,
            &mut first_client,
            &first_origin,
            [22; 32],
            1,
        )
        .await;
        exchange(&mut new_page, &mut new_content, 49).await;
        drop((
            new_page,
            new_content,
            replacement,
            other_page,
            other_content,
            other_profile,
        ));

        first_client.disconnect();
        neighbor_client.disconnect();
        stop_runtime(first_engine).await;
        stop_runtime(neighbor_engine).await;
    })
    .await
    .expect("the private browser profile leases did not complete their socket checks");
}
