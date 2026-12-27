#![cfg(unix)]

use cate_engine::EngineConfig;
use cate_foundation::SigningKey;
use cate_mobile::MobileDirectTransport;
use cate_protocol::{
    ClientDeclaration, Message, Reply, RpcMethod, VersionInfo, runtime_rpc::WorkspaceLocation,
};
use cate_test_support::TestRun;
use cate_transport::DirectIdentity;
use std::{fs, net::SocketAddr, path::Path, time::Duration};
use tokio::{sync::oneshot, time::Instant};

const WAIT: Duration = Duration::from_secs(5);

fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

fn loopback() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

async fn connect(
    device: &DirectIdentity,
    host: &DirectIdentity,
    endpoint: SocketAddr,
    release: VersionInfo,
) -> MobileDirectTransport {
    MobileDirectTransport::connect(
        loopback(),
        device,
        *host.public_key(),
        endpoint,
        release,
        ClientDeclaration {
            kind: Default::default(),
            public_key: device.public_key().to_vec(),
            name: "Mobile state fixture".into(),
            features: Vec::new(),
        },
        Instant::now() + WAIT,
    )
    .await
    .unwrap()
}

async fn assert_workspace(peer: &mut MobileDirectTransport, id: u64, project: &Path) {
    peer.send(
        vec![WorkspaceLocation::request(id, &()).unwrap()],
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    let Message::Response {
        id: receipt,
        reply: Reply::Ok(location),
    } = peer.receive(Instant::now() + WAIT).await.unwrap()
    else {
        panic!("compatible shared session must accept a workspace request");
    };
    assert_eq!(receipt, id);
    assert_eq!(
        WorkspaceLocation::decode_output(location)
            .unwrap()
            .as_deref(),
        project.to_str()
    );
}

#[tokio::test]
async fn mobile_direct_stays_operable_beside_another_client_with_a_different_product_release() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let host = identity();
    let primary = identity();
    let mobile = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    let endpoint = access.local_addr();
    access.approve(primary.public_key()).await.unwrap();
    access.approve(mobile.public_key()).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

    let current = VersionInfo::default();
    let mobile_release = VersionInfo {
        product: "999.0.0".into(),
        ..current.clone()
    };
    assert!(cate_client::runtime_release_is_older(
        &current,
        &mobile_release
    ));
    let mut primary = connect(&primary, &host, endpoint, current).await;
    assert_workspace(&mut primary, 1, config.runtime.workspace()).await;
    let mut mobile = connect(&mobile, &host, endpoint, mobile_release).await;
    assert_workspace(&mut mobile, 1, config.runtime.workspace()).await;
    assert_workspace(&mut primary, 2, config.runtime.workspace()).await;

    drop(mobile);
    drop(primary);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}
