use super::*;
use cate_protocol::tunnel_rpc::{Open, OpenTunnel, TunnelTicket};
use cate_transport::TunnelChannel;
use std::{
    net::{IpAddr, Ipv6Addr},
    num::NonZeroU16,
    process::Stdio,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex, join};
use tokio::net::TcpSocket;

async fn resource_channel<S: AsyncRead + AsyncWrite + Unpin>(
    connection: NegotiatedConnection<S>,
) -> TunnelChannel<ReadHalf<S>, WriteHalf<S>> {
    let (reader, writer) = connection.into_parts();
    let mut channel = TunnelChannel::from_parts(reader, writer).unwrap();
    timeout(WAIT, channel.expect_ready())
        .await
        .unwrap()
        .unwrap();
    channel
}

async fn local_resource(
    config: &EngineConfig,
    device: &DirectIdentity,
    ticket: TunnelTicket,
) -> NegotiatedConnection<UnixStream> {
    NegotiatedConnection::connect_tunnel(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        declare(device),
        ticket,
        Instant::now() + WAIT,
    )
    .await
    .unwrap()
}

pub(super) async fn exchange(
    listener: &TcpListener,
    application: impl AsyncRead + AsyncWrite + Unpin,
) {
    let request = vec![0x31; 96 * 1024 + 19];
    let response = vec![0x57; 80 * 1024 + 3];
    let (mut server, address) = listener.accept().await.unwrap();
    assert_eq!(address.ip(), listener.local_addr().unwrap().ip());
    let mut client = application;
    let client_side = async {
        client.write_all(&request).await.unwrap();
        client.shutdown().await.unwrap();
        let mut received = Vec::new();
        client.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, response);
    };
    let server_side = async {
        let mut received = Vec::new();
        server.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, request);
        server.write_all(&response).await.unwrap();
        server.shutdown().await.unwrap();
    };
    tokio::join!(client_side, server_side);
}

async fn ipv6_only_listener() -> (TcpListener, TcpSocket) {
    for _ in 0..16 {
        let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        // Reserve the matching IPv4 address without listening so a faulty
        // fallback cannot reach an unrelated local listener.
        let ipv4 = TcpSocket::new_v4().unwrap();
        match ipv4.bind(([127, 0, 0, 1], port).into()) {
            Ok(()) => return (listener, ipv4),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("could not reserve the IPv4 loopback port: {error}"),
        }
    }
    panic!("could not reserve the same ephemeral port on both loopbacks");
}

#[tokio::test]
async fn admitted_loopback_tunnel_carries_complete_http_responses_and_reports_closed_targets() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let device = identity();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut control = local(&config, &device).await;

        let (listener, _ipv4_reservation) = ipv6_only_listener().await;
        let request = OpenTunnel {
            port: NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap(),
        };
        let mut body = vec![b'x'; 3 * 1024 * 1024];
        body[..5].copy_from_slice(b"hello");
        body[3 * 1024 * 1024 - 4..].copy_from_slice(b"done");
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len(),
        );
        let get = b"GET /big HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

        let ticket = control.call::<Open>(&request).await;
        let channel = resource_channel(local_resource(&config, &device, ticket).await).await;
        let (proxy, mut application) = duplex(8192);
        let (mut server, _) = listener.accept().await.unwrap();
        let server_side = async {
            let mut received = vec![0; get.len()];
            server.read_exact(&mut received).await.unwrap();
            assert_eq!(received, get);
            server.write_all(header.as_bytes()).await.unwrap();
            server.write_all(&body).await.unwrap();
            server.shutdown().await.unwrap();
        };
        let application_side = async {
            application.write_all(get).await.unwrap();
            application.shutdown().await.unwrap();
            let mut received = Vec::new();
            application.read_to_end(&mut received).await.unwrap();
            let (received_header, received_body) = received.split_at(header.len());
            assert_eq!(received_header, header.as_bytes());
            assert_eq!(received_body, body);
        };
        let (forwarded, (), ()) =
            tokio::join!(channel.forward(proxy), server_side, application_side);
        forwarded.unwrap();
        drop(server);
        drop(listener);
        let ticket = control.call::<Open>(&request).await;
        let (reader, writer) = local_resource(&config, &device, ticket).await.into_parts();
        let mut channel = TunnelChannel::from_parts(reader, writer).unwrap();
        assert_eq!(
            channel.expect_ready().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
        );

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("HTTP loopback tunnel fixture deadline");
}

#[tokio::test]
async fn loopback_stream_delivers_queued_chunks_before_end_after_the_consumer_pauses() {
    timeout(WAIT, async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        assert!(access.approve(device.public_key()).await.unwrap());
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let listener = TcpListener::bind(loopback()).await.unwrap();
        let endpoint = NetworkWorkspaceEndpoint::direct(
            loopback(),
            access.local_addr(),
            *host.public_key(),
            device.clone(),
        )
        .unwrap();
        let mut control = LocalReconnectSession::network(
            LocalDocumentSession::new(ClientId::new("loopback-consumer").unwrap()),
            endpoint,
            declare(&device),
        );
        while !matches!(control.state(), ReconnectState::Live { .. }) {
            control.step().await.unwrap();
        }
        let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
        let channel = control.open_loopback_tunnel(port).await.unwrap();

        let (mut server, _) = listener.accept().await.unwrap();
        let (proxy, mut consumer) = duplex(1);
        let (first_seen, seen) = oneshot::channel();
        let (rest_sent, sent) = oneshot::channel();
        let request = b"GET / HTTP/1.1\r\n\r\n";
        let server_side = async {
            let mut observed = Vec::new();
            server.read_to_end(&mut observed).await.unwrap();
            assert_eq!(observed, request);
            server.write_all(b"a").await.unwrap();
            seen.await.unwrap();
            server.write_all(b"b").await.unwrap();
            server.write_all(b"c").await.unwrap();
            server.shutdown().await.unwrap();
            rest_sent.send(()).unwrap();
        };
        let client_side = async {
            consumer.write_all(request).await.unwrap();
            consumer.shutdown().await.unwrap();
            assert_eq!(consumer.read_u8().await.unwrap(), b'a');
            first_seen.send(()).unwrap();
            sent.await.unwrap();
            let mut queued = Vec::new();
            consumer.read_to_end(&mut queued).await.unwrap();
            assert_eq!(queued, b"bc");
        };
        let (forwarded, (), ()) = tokio::join!(channel.forward(proxy), server_side, client_side);
        forwarded.unwrap();
        drop(control);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("loopback backpressure and end fixture deadline");
}

#[tokio::test]
async fn a_page_elsewhere_has_all_its_connections_open_at_once() {
    const OF_ONE_PAGE: usize = 16;
    timeout(WAIT, async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        assert!(access.approve(device.public_key()).await.unwrap());
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let listener = TcpListener::bind(loopback()).await.unwrap();
        let endpoint = NetworkWorkspaceEndpoint::direct(
            loopback(),
            access.local_addr(),
            *host.public_key(),
            device.clone(),
        )
        .unwrap();
        let mut control = LocalReconnectSession::network(
            LocalDocumentSession::new(ClientId::new("page-connections").unwrap()),
            endpoint,
            declare(&device),
        );
        while !matches!(control.state(), ReconnectState::Live { .. }) {
            control.step().await.unwrap();
        }
        let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
        let mut open = Vec::new();
        for _ in 0..OF_ONE_PAGE {
            let channel = control.open_loopback_tunnel(port).await.unwrap();
            open.push((channel, listener.accept().await.unwrap()));
        }
        drop(open);
        drop(control);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("every connection of the page opens");
}

#[tokio::test]
async fn ipv6_only_loopback_tunnel_uses_admitted_local_resource() {
    timeout(Duration::from_secs(30), async {
        let (listener, _ipv4_reservation) = ipv6_only_listener().await;
        let endpoint = listener.local_addr().unwrap();
        assert_eq!(endpoint.ip(), IpAddr::V6(Ipv6Addr::LOCALHOST));
        let request = OpenTunnel {
            port: NonZeroU16::new(endpoint.port()).unwrap(),
        };

        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let device = identity();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut control = local(&config, &device).await;

        let ticket = control.call::<Open>(&request).await;
        let channel =
            resource_channel(local_resource(&config, &device, ticket.clone()).await).await;
        no_resource(local_resource(&config, &device, ticket).await).await;
        let (proxy, application) = duplex(8192);
        let (result, ()) = tokio::join!(channel.forward(proxy), exchange(&listener, application));
        result.unwrap();

        let active_ticket = control.call::<Open>(&request).await;
        let active = resource_channel(local_resource(&config, &device, active_ticket).await).await;
        let (mut target, peer) = listener.accept().await.unwrap();
        assert_eq!(peer.ip(), IpAddr::V6(Ipv6Addr::LOCALHOST));
        assert_eq!(target.local_addr().unwrap(), endpoint);
        let pending_ticket = control.call::<Open>(&request).await;
        drop(control);
        assert_eq!(
            timeout(WAIT, target.read(&mut [0])).await.unwrap().unwrap(),
            0
        );
        no_resource(local_resource(&config, &device, pending_ticket).await).await;
        drop(active);
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .expect("admitted IPv6-only loopback tunnel fixture deadline");
}

#[tokio::test]
async fn loopback_tunnel_uses_admitted_local_direct_and_relay_resources() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let other_device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(device.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let listener = TcpListener::bind(loopback()).await.unwrap();
        let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
        let request = OpenTunnel { port };
        let mut pending = Peer::new(
            NegotiatedConnection::connect(
                connect_local(&config.runtime.socket()).await.unwrap(),
                VersionInfo::default(),
                Instant::now() + WAIT,
            )
            .await
            .unwrap(),
        );
        pending.send::<Open>(&request).await.unwrap();
        assert!(matches!(
            pending.reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                reply: Reply::Error(cate_protocol::RpcError {
                    code: cate_protocol::RpcErrorCode::Unauthorized,
                    ..
                }),
                ..
            }))
        ));
        let mut local_control = local(&config, &device).await;
        let local_ticket = local_control.call::<Open>(&request).await;
        no_resource(local_resource(&config, &other_device, local_ticket.clone()).await).await;
        let local_channel =
            resource_channel(local_resource(&config, &device, local_ticket.clone()).await).await;
        no_resource(local_resource(&config, &device, local_ticket).await).await;
        let (proxy, application) = duplex(8192);
        let (result, ()) = tokio::join!(
            local_channel.forward(proxy),
            exchange(&listener, application)
        );
        result.unwrap();

        let mut desktop = LocalDocumentSession::new(ClientId::new("tunnel-desktop").unwrap());
        desktop
            .connect(&config.runtime.socket(), declare(&device))
            .await
            .unwrap();
        while desktop.core().state() != cate_client::DocumentConnectionState::Live {
            desktop.step().await.unwrap();
        }
        let opening = desktop.prepare_loopback_tunnel(port).await.unwrap();
        let stale_opening = desktop.prepare_loopback_tunnel(port).await.unwrap();
        let channel = opening.connect().await.unwrap();
        let (proxy, application) = duplex(8192);
        let (result, ()) = tokio::join!(channel.forward(proxy), exchange(&listener, application));
        result.unwrap();
        desktop.disconnect();
        assert!(matches!(
            stale_opening.connect().await,
            Err(error) if error.kind() == io::ErrorKind::NotConnected
        ));
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );

        let bridge_ticket = local_control.call::<Open>(&request).await;
        let mut bridge = tokio::process::Command::new(env!("CARGO_BIN_EXE_cate-engine"))
            .arg("bridge")
            .arg(config.runtime.workspace())
            .arg("--data-root")
            .arg(&config.data.root)
            .arg("--existing-only")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdio = join(bridge.stdout.take().unwrap(), bridge.stdin.take().unwrap());
        let bridge_stream = NegotiatedConnection::connect_tunnel(
            stdio,
            VersionInfo::default(),
            declare(&device),
            bridge_ticket,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let bridge_channel = resource_channel(bridge_stream).await;
        let (proxy, application) = duplex(8192);
        let (result, ()) = tokio::join!(
            bridge_channel.forward(proxy),
            exchange(&listener, application)
        );
        result.unwrap();
        assert!(bridge.wait().await.unwrap().success());

        let active_ticket = local_control.call::<Open>(&request).await;
        let live_local =
            resource_channel(local_resource(&config, &device, active_ticket).await).await;
        let (mut local_target, _) = listener.accept().await.unwrap();
        // A page loads its parts over up to 16 connections side by side.
        let mut pending_ticket = local_control.call::<Open>(&request).await;
        for _ in 2..16 {
            pending_ticket = local_control.call::<Open>(&request).await;
        }
        local_control.send::<Open>(&request).await.unwrap();
        assert!(matches!(
            local_control.reader.next_frame().await.unwrap(),
            Some(Frame::Control(Message::Response {
                reply: Reply::Error(cate_protocol::RpcError {
                    code: cate_protocol::RpcErrorCode::ResourceExhausted,
                    ..
                }),
                ..
            }))
        ));
        drop(local_control);
        assert_eq!(local_target.read(&mut [0]).await.unwrap(), 0);
        no_resource(local_resource(&config, &device, pending_ticket).await).await;
        drop(live_local);

        let dialer = DirectDialer::bind(loopback(), &device, *host.public_key()).unwrap();
        let connect = || {
            dialer.connect_session(
                access.local_addr(),
                VersionInfo::default(),
                declare(&device),
                Instant::now() + WAIT,
            )
        };
        let (direct, control) = connect().await.unwrap();
        let (other_direct, _other_control) = connect().await.unwrap();
        let mut direct_control = Peer::new(control);
        let direct_ticket = direct_control.call::<Open>(&request).await;
        no_resource(
            other_direct
                .connect_tunnel(direct_ticket.clone(), Instant::now() + WAIT)
                .await
                .unwrap(),
        )
        .await;
        let direct_channel = resource_channel(
            direct
                .connect_tunnel(direct_ticket, Instant::now() + WAIT)
                .await
                .unwrap(),
        )
        .await;
        let (proxy, application) = duplex(8192);
        let (result, (), _) = tokio::join!(
            direct_channel.forward(proxy),
            exchange(&listener, application),
            direct_control.snapshot(),
        );
        result.unwrap();

        let (mut relay, mut relay_control, forwarding) =
            multiplexed_relay(&access, &host, &device).await;
        let relay_ticket = relay_control.call::<Open>(&request).await;
        let relay_stream = NegotiatedConnection::connect_tunnel(
            relay.open().await.unwrap(),
            VersionInfo::default(),
            declare(&device),
            relay_ticket,
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let relay_channel = resource_channel(relay_stream).await;
        let (proxy, application) = duplex(8192);
        let (result, (), _) = tokio::join!(
            relay_channel.forward(proxy),
            exchange(&listener, application),
            relay_control.snapshot(),
        );
        result.unwrap();
        // The relay carries as many side by side.
        let mut side_by_side = Vec::new();
        for _ in 0..16 {
            let ticket = relay_control.call::<Open>(&request).await;
            let stream = NegotiatedConnection::connect_tunnel(
                relay.open().await.unwrap(),
                VersionInfo::default(),
                declare(&device),
                ticket,
                Instant::now() + WAIT,
            )
            .await
            .unwrap();
            let channel = resource_channel(stream).await;
            side_by_side.push((channel, listener.accept().await.unwrap()));
        }
        drop(side_by_side);

        // Pair revocation must close an already established loopback stream.
        let live_ticket = direct_control.call::<Open>(&request).await;
        let live_channel = resource_channel(
            direct
                .connect_tunnel(live_ticket, Instant::now() + WAIT)
                .await
                .unwrap(),
        )
        .await;
        let (mut target, _) = listener.accept().await.unwrap();
        assert!(access.revoke(device.public_key()).await.unwrap());
        assert_eq!(target.read(&mut [0]).await.unwrap(), 0);
        drop(live_channel);
        direct_control.closed().await;
        relay_control.closed().await;
        drop((relay, relay_control, desktop));
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        let _ = forwarding.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_surviving_browser_window_routes_loopback_through_its_live_workspace() {
    use cate_desktop::PageConnector;
    use tokio::net::TcpStream;

    const NONCE: [u8; 32] = [63; 32];
    /// `cate:` and the nonce, as the page host logs in.
    const LOGIN: &str = "Y2F0ZTozZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNmM2YzZjNm";
    const READY: &[u8] = b"HTTP/1.1 200 Connection Established\r\n\r\n";
    async fn browser_peer(connector: &PageConnector, port: u16) -> TcpStream {
        let mut browser = TcpStream::connect(connector.endpoint()).await.unwrap();
        let request = format!(
            "CONNECT localhost:{port} HTTP/1.1\r\nProxy-Authorization: Basic {LOGIN}\r\n\r\n"
        );
        browser.write_all(request.as_bytes()).await.unwrap();
        browser
    }

    timeout(WAIT, async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("browser-workspace");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let device = identity();
        let mut clients = [
            LocalDocumentSession::new(ClientId::new("closed-browser-window").unwrap()),
            LocalDocumentSession::new(ClientId::new("live-browser-window").unwrap()),
        ];
        for client in &mut clients {
            client.connect(&config.runtime.socket(), declare(&device)).await.unwrap();
            while client.core().state() != cate_client::DocumentConnectionState::Live {
                client.step().await.unwrap();
            }
        }
        let [mut closed, mut live] = clients;

        let first = PageConnector::bind(loopback(), NONCE).await.unwrap();
        let mut survivor = first.lease();
        assert_eq!(first.endpoint(), survivor.endpoint());
        closed.disconnect();
        drop(first);

        let origin = TcpListener::bind(loopback()).await.unwrap();
        let port = origin.local_addr().unwrap().port();
        let mut browser = browser_peer(&survivor, port).await;
        let request = survivor.next_request().await.unwrap();
        assert_eq!(request.port().get(), port);
        let opening = live.prepare_loopback_tunnel(request.port()).await.unwrap();
        request.complete(Ok(opening));
        let mut ready = [0; READY.len()];
        browser.read_exact(&mut ready).await.unwrap();
        assert_eq!(ready, READY);

        let get = b"GET /private-window HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
        let expected = b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nsurvived";
        let browse = async {
            browser.write_all(get).await.unwrap();
            browser.shutdown().await.unwrap();
            let mut response = Vec::new();
            browser.read_to_end(&mut response).await.unwrap();
            assert_eq!(response, expected);
        };
        let serve = async {
            let (mut child, _) = origin.accept().await.unwrap();
            let mut request = vec![0; get.len()];
            child.read_exact(&mut request).await.unwrap();
            assert_eq!(request.as_slice(), get);
            child.write_all(expected).await.unwrap();
            child.shutdown().await.unwrap();
        };
        tokio::join!(browse, serve);

        live.disconnect();
        let mut denied = browser_peer(&survivor, port).await;
        let request = survivor.next_request().await.unwrap();
        let opening = live.prepare_loopback_tunnel(request.port()).await.map_err(io::Error::other);
        assert!(opening.is_err());
        request.complete(opening);
        let mut answer = [0; 12];
        denied.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 502");
        assert!(timeout(Duration::from_millis(50), origin.accept()).await.is_err());
        drop(survivor);
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
        println!("The surviving Browser lease received the exact origin response. Dropping its workspace denied the next request.");
    })
    .await
    .expect("surviving Browser window routing exceeded the fixture deadline");
}
