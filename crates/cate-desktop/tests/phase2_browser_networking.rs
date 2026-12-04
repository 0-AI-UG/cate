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
            (1, "[fd00::1]"),
            (2, "lan.test"),
            (2, "example.test"),
            (2, "intranet.test"),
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
    // Send literal addresses and synthetic hostnames only to the private connector.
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

#[cfg(all(target_os = "macos", feature = "e2e"))]
mod native {
    use super::*;
    use cate_client::DocumentConnectionState;
    use cate_desktop::{
        DeviceIdentity, LocalDocumentSession, LocalReconnectSession, join_direct_workspace,
        parse_direct_invitation,
    };
    use cate_foundation::paths::{DataPaths, WorkspacePaths};
    use cate_model::ClientId;
    use cate_protocol::{
        ClientDeclaration, browser_host::BOOTSTRAP_VERSION, pairing::format_direct_device_key,
    };
    use cate_test_support::{FixtureProcess, TestRun};
    use rustix::process::{Pid, Signal, kill_process};
    use std::{fs, path::Path};
    use tokio::process::Command;

    #[tokio::test]
    async fn servo_http_and_websocket_echo_keep_their_origin_through_the_workspace_runtime() {
        browser_networking_through_runtime(false, false).await;
    }

    #[tokio::test]
    async fn paired_browser_reaches_the_runtime_machines_http_and_hot_reload_socket() {
        browser_networking_through_runtime(true, false).await;
    }

    #[tokio::test]
    async fn servo_normalizes_decimal_loopback_before_tunneling_http_and_websocket() {
        browser_networking_through_runtime(false, true).await;
    }

    async fn browser_networking_through_runtime(paired: bool, decimal_loopback: bool) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let host = root.join(format!(
            "target/servo-dev-stage-v{BOOTSTRAP_VERSION}/cate-browser-host"
        ));
        assert!(
            host.is_file(),
            "the audited Servo development stage is required"
        );
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let data = fixture.root().join("data");
        let paths = WorkspacePaths::new(&workspace, &DataPaths::new(&data).unwrap()).unwrap();
        let engine = std::env::var_os("CATE_TEST_ENGINE").expect("inject the exact fixture engine");
        let mut engine_command = std::process::Command::new(engine);
        engine_command
            .arg("serve")
            .arg(&workspace)
            .arg("--data-root")
            .arg(&data)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir(fixture.root());
        let loopback = (Ipv4Addr::LOCALHOST, 0).into();
        let invitation_directory = fixture.root().canonicalize().unwrap().join("invite");
        let guest = if paired {
            let guest = DeviceIdentity::open(fixture.root().join("guest"))
                .await
                .unwrap();
            let guest_key = format_direct_device_key(guest.public_key()).unwrap();
            cate_foundation::prepare_private_directory(&invitation_directory).unwrap();
            engine_command
                .args([
                    "--direct-bind",
                    "127.0.0.1:0",
                    "--direct-guest-key",
                    &guest_key,
                ])
                .arg("--direct-invitation-dir")
                .arg(&invitation_directory);
            Some(guest)
        } else {
            None
        };
        let mut runtime = FixtureProcess::spawn(&mut engine_command).unwrap();
        let readiness = runtime.read_json("").await.unwrap();
        assert_eq!(readiness["runtime_id"], paths.runtime_id());
        let name = "Browser networking fixture".to_owned();
        let features = vec!["pageDriver".to_owned()];
        let mut client = if let Some(guest) = guest {
            assert_eq!(readiness["local_only"], false);
            let code = fs::read_to_string(invitation_directory.join("invitation.txt")).unwrap();
            let invitation = parse_direct_invitation(code.trim()).unwrap();
            let endpoint = join_direct_workspace(
                fixture.root().join("pairing"),
                loopback,
                invitation,
                &guest,
                tokio::time::Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
            LocalReconnectSession::network(
                LocalDocumentSession::new(guest.client_id().clone()),
                endpoint,
                guest.declaration(name, features).unwrap(),
            )
        } else {
            assert_eq!(readiness["local_only"], true);
            LocalReconnectSession::new(
                LocalDocumentSession::new(ClientId::new("browser-networking-fixture").unwrap()),
                paths.socket(),
                ClientDeclaration {
                    public_key: vec![42],
                    name,
                    features,
                },
            )
        };
        timeout(Duration::from_secs(5), async {
            while client.session().core().state() != DocumentConnectionState::Live {
                client.step().await.unwrap();
            }
        })
        .await
        .expect("the Browser connector must have a live workspace control");

        let mut nonce = [0; 32];
        cate_foundation::fill_random(&mut nonce).unwrap();
        let mut connector = PageConnector::bind((Ipv4Addr::LOCALHOST, 0).into(), nonce)
            .await
            .unwrap();
        assert_private_routes_denied(&mut connector, &nonce).await;
        let connector_port = connector.endpoint().port();
        let authorizer = tokio::spawn(async move {
            while let Some(dial) = connector.next_request().await {
                client.authorize_browser_loopback(dial).await;
            }
        });
        let token: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();

        let mut probe = Command::new("python3");
        if decimal_loopback {
            probe.env("CATE_NATIVE_FIXTURE_DECIMAL_LOOPBACK", "1");
        }
        let output = probe
            .arg("-B")
            .arg(root.join("fixtures/browser-surface/launch/phase2_browser_network_origin.py"))
            .arg(host)
            .arg(fixture.root())
            .arg(BOOTSTRAP_VERSION.to_string())
            .env("CATE_PAGE_DIAL_PORT", connector_port.to_string())
            .env("CATE_PAGE_DIAL_TOKEN", token)
            .env("CATE_NATIVE_FIXTURE_RUNTIME_PID", runtime.id().to_string())
            .current_dir(root)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        authorizer.abort();
        let _ = authorizer.await;
        kill_process(
            Pid::from_raw(runtime.id().try_into().unwrap()).unwrap(),
            Signal::TERM,
        )
        .unwrap();
        assert!(runtime.wait().await.unwrap().success());

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "native Browser networking fixture failed:\n{stdout}\n{stderr}"
        );
        assert!(
            stdout.contains("Routed WebSocket echo was received by the original document."),
            "the native fixture must witness a completed echo: {stdout}"
        );
        if decimal_loopback {
            assert!(
                stdout.contains("Decimal loopback reached the origin with canonical authority.")
            );
        }
        println!("Private destinations were denied before tunnel admission.");
        println!("{stdout}");
    }
}
