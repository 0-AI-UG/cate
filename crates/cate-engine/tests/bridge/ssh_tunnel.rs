use super::{declaration, fixture, run, signed_fixture_release};
use cate_client::ReconnectState;
use cate_desktop::{LocalDocumentSession, MachineWorkspaceLauncher};
use cate_foundation::SigningKey;
use cate_model::ClientId;
use cate_protocol::VersionInfo;
use cate_transport::machine::{MachineTarget, SshTarget};
use std::{fs, num::NonZeroU16, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex},
    net::TcpListener,
    sync::oneshot,
    time::Instant,
};

#[test]
#[ignore = "requires a rootless system OpenSSH listener and generated disposable keys"]
fn machine_workspace_tunnel_uses_private_ssh_transport() {
    run(async {
        let (fixture, config) = fixture();
        let cate_test_support::PrivateSsh {
            mut daemon,
            destination,
            port,
            identity_file,
            launcher: ssh,
        } = cate_test_support::private_ssh(fixture.root()).await;
        let target = SshTarget {
            destination,
            port: Some(port),
            identity_file: Some(identity_file),
            jump: None,
        };
        let source = Path::new(env!("CARGO_BIN_EXE_cate-engine"));
        let (key, _) = SigningKey::generate().unwrap();
        let release = signed_fixture_release(source, VersionInfo::default(), &key);
        let launcher = MachineWorkspaceLauncher {
            target: MachineTarget::Ssh(target),
            launcher: ssh,
            bootstrap: source.to_str().unwrap().into(),
            askpass: None,
            workspace: config.runtime.workspace().to_str().unwrap().into(),
            data_root: config.data.root.to_str().unwrap().into(),
            install_root: fixture.root().join("install").to_str().unwrap().into(),
            idle_timeout_seconds: NonZeroU16::new(2).unwrap(),
        };
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut workspace = launcher
            .open_session(
                LocalDocumentSession::new(ClientId::new("private-ssh-tunnel").unwrap()),
                &release,
                key.public_key(),
                source,
                declaration(),
                Instant::now() + Duration::from_secs(8),
            )
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "{error:?}\n{}",
                    fs::read_to_string(fixture.root().join("sshd.log")).unwrap()
                )
            });
        while !matches!(workspace.state(), ReconnectState::Live { .. }) {
            workspace.step().await.unwrap();
        }
        let ssh_log = || fs::read_to_string(fixture.root().join("sshd.log")).unwrap();
        let control_authentications = ssh_log().matches("Accepted publickey").count();
        assert!(control_authentications > 0, "{}", ssh_log());

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
        let opening = workspace.prepare_loopback_tunnel(port).await.unwrap();
        let channel = opening.connect().await.unwrap();
        let (proxy, mut application) = duplex(8192);
        let request = vec![0x41; 96 * 1024 + 1];
        let response = vec![0x58; 80 * 1024 + 7];
        let send = async {
            application.write_all(&request).await.unwrap();
            application.shutdown().await.unwrap();
            let mut bytes = Vec::new();
            application.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, response);
        };
        let answer = async {
            let (mut target, peer) = listener.accept().await.unwrap();
            assert!(peer.ip().is_loopback());
            let mut bytes = Vec::new();
            target.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, request);
            target.write_all(&response).await.unwrap();
            target.shutdown().await.unwrap();
        };
        let (result, (), ()) = tokio::join!(channel.forward(proxy), send, answer);
        result.unwrap();

        let channel = workspace.open_loopback_tunnel(port).await.unwrap();
        let (mut target, _) = listener.accept().await.unwrap();
        let unopened = workspace.prepare_loopback_tunnel(port).await.unwrap();
        let tunnel_authentications = control_authentications + 2;
        assert_eq!(
            ssh_log().matches("Accepted publickey").count(),
            tunnel_authentications,
            "{}",
            ssh_log()
        );
        workspace.stop();
        assert!(matches!(
            unopened.connect().await,
            Err(error) if error.kind() == std::io::ErrorKind::NotConnected
        ));
        assert_eq!(target.read(&mut [0]).await.unwrap(), 0);
        drop(channel);

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        daemon.kill().await.unwrap();
        let log = ssh_log();
        assert_eq!(
            log.matches("Accepted publickey").count(),
            tunnel_authentications,
            "{log}"
        );
    });
}
