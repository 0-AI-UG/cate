#![cfg(unix)]

use cate_engine::EngineConfig;
use cate_protocol::{
    ClientDeclaration, Compatibility, Message, Reply, RpcMethod, VersionInfo, api::Version,
    runtime_rpc::WorkspaceLocation,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use std::{fs, path::Path, time::Duration};
use tokio::{net::UnixStream, sync::oneshot, time::Instant};

struct WorkspaceClient(NegotiatedConnection<UnixStream>);

impl WorkspaceClient {
    async fn connect(config: &EngineConfig, product: &str, key: u8) -> Self {
        let local = VersionInfo {
            product: product.into(),
            ..VersionInfo::default()
        };
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            local,
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![key],
                name: format!("Cate {product}"),
                features: vec![],
            },
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .unwrap();
        Self(connection)
    }

    async fn check(self, config: &EngineConfig, runtime_version: &VersionInfo) {
        assert_eq!(self.0.compatibility(), Compatibility::Compatible);
        assert_eq!(self.0.peer_version(), runtime_version);
        let (mut read, mut write) = self.0.into_parts();
        write
            .enqueue(&Frame::Control(WorkspaceLocation::request(1, &()).unwrap()))
            .unwrap();
        write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: 1,
            reply: Reply::Ok(location),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("a compatible declared client must obtain the authorized workspace location");
        };
        assert_eq!(
            WorkspaceLocation::decode_output(location)
                .unwrap()
                .as_deref(),
            config.runtime.workspace().to_str()
        );

        write
            .enqueue(&Frame::Control(Version::request(2, &()).unwrap()))
            .unwrap();
        write.flush().await.unwrap();
        let Some(Frame::Control(Message::Response {
            id: 2,
            reply: Reply::Ok(version),
        })) = read.next_frame().await.unwrap()
        else {
            panic!("a compatible client must obtain the live runtime release");
        };
        assert_eq!(&Version::decode_output(version).unwrap(), runtime_version);
    }
}

#[tokio::test]
async fn different_releases_with_matching_compatibility_read_the_same_workspace_and_runtime_info() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let runtime_version = VersionInfo::default();
        let later_release = format!("{}-fixture.1", runtime_version.product);
        let left = WorkspaceClient::connect(&config, &later_release, 1).await;
        let right = WorkspaceClient::connect(&config, "0.0.1", 2).await;
        tokio::join!(
            left.check(&config, &runtime_version),
            right.check(&config, &runtime_version)
        );
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .expect("both admitted releases must obtain workspace and version replies");
}

#[tokio::test]
async fn the_workspace_root_becomes_available_only_from_the_live_canonical_runtime() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let alias = fixture.root().join("workspace-alias");
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    let config = EngineConfig::new(&alias, &fixture.root().join("d")).unwrap();
    let canonical = fs::canonicalize(workspace).unwrap();
    assert_ne!(canonical, alias);
    assert_eq!(config.runtime.workspace(), canonical);
    assert!(connect_local(&config.runtime.socket()).await.is_err());

    let runtime = config.start_local_terminals().await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let version = VersionInfo::default();
    let peer = WorkspaceClient::connect(&config, &version.product, 3).await;
    tokio::time::timeout(Duration::from_secs(3), peer.check(&config, &version))
        .await
        .expect("canonical workspace location deadline");

    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(connect_local(&config.runtime.socket()).await.is_err());
}
