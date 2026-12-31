//! Paired devices register for pushes through the runtime. Each device owns
//! one registration, and revoking its Direct grant removes it.

use super::{Peer, WAIT, direct, identity, local, loopback};
use cate_engine::EngineConfig;
use cate_foundation::device_id;
use cate_protocol::{
    Message, Reply, RpcErrorCode, RpcMethod,
    push::{PUSH_KEY_BYTES, PushBlocked, PushRegistration, PushStatus, encode_push_key},
    runtime_rpc::{DevicePushStatus, RegisterDevicePush, UnregisterDevicePush},
};
use cate_test_support::TestRun;
use cate_transport::Frame;
use std::{fs, path::Path, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::oneshot,
    time::timeout,
};

async fn rejects<S: AsyncRead + AsyncWrite + Unpin, M: RpcMethod>(
    peer: &mut Peer<S>,
    params: &M::Params,
    code: RpcErrorCode,
) {
    peer.send::<M>(params).await.unwrap();
    let response = timeout(WAIT, peer.reader.next_frame())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            response,
            Some(Frame::Control(Message::Response { id, reply: Reply::Error(error) }))
                if id == peer.id && error.code == code
        ),
        "{} must reject with {code:?}",
        M::SPEC.name
    );
}

fn registration(token: &str, key: u8) -> PushRegistration {
    PushRegistration {
        target: format!("apns:sandbox:{}", token.repeat(32)),
        key: encode_push_key(&[key; PUSH_KEY_BYTES]),
    }
}

fn registered_devices(path: &Path) -> Vec<String> {
    let file: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    file["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["device"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn devices_register_for_pushes_and_revocation_removes_the_registration() {
    timeout(Duration::from_secs(30), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let workspace = fixture.root().join("project");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let store = config.runtime.directory().join("push.json");
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let phone = identity();
        let tablet = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        assert!(access.approve(phone.public_key()).await.unwrap());
        assert!(access.approve(tablet.public_key()).await.unwrap());
        let address = access.local_addr();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

        let (_phone_dialer, mut phone_peer) = direct(address, &host, &phone).await.unwrap();
        let (_tablet_dialer, mut tablet_peer) = direct(address, &host, &tablet).await.unwrap();
        // No Cate Connect sender is composed, so the runtime says why pushes
        // cannot go out instead of claiming delivery.
        let unregistered = PushStatus {
            registered: false,
            blocked: Some(PushBlocked::CateConnectOff),
            failing: false,
        };
        let registered = PushStatus {
            registered: true,
            ..unregistered
        };
        assert_eq!(phone_peer.call::<DevicePushStatus>(&()).await, unregistered);
        rejects::<_, RegisterDevicePush>(
            &mut phone_peer,
            &PushRegistration {
                target: "not a target".into(),
                ..registration("ab", 1)
            },
            RpcErrorCode::InvalidRequest,
        )
        .await;
        rejects::<_, RegisterDevicePush>(
            &mut phone_peer,
            &PushRegistration {
                key: encode_push_key(&[1; PUSH_KEY_BYTES])[..8].into(),
                ..registration("ab", 1)
            },
            RpcErrorCode::InvalidRequest,
        )
        .await;
        assert!(!store.exists(), "refused registrations store nothing");

        assert_eq!(
            phone_peer
                .call::<RegisterDevicePush>(&registration("ab", 1))
                .await,
            registered
        );
        // A second registration replaces the device's first target.
        assert_eq!(
            phone_peer
                .call::<RegisterDevicePush>(&registration("cd", 1))
                .await,
            registered
        );
        assert_eq!(
            tablet_peer
                .call::<RegisterDevicePush>(&registration("ef", 2))
                .await,
            registered
        );
        assert_eq!(phone_peer.call::<DevicePushStatus>(&()).await, registered);
        let phone_id = device_id(phone.public_key());
        let tablet_id = device_id(tablet.public_key());
        assert_eq!(
            registered_devices(&store),
            [phone_id.clone(), tablet_id.clone()]
        );

        assert_eq!(
            tablet_peer.call::<UnregisterDevicePush>(&()).await,
            unregistered
        );
        assert_eq!(registered_devices(&store), std::slice::from_ref(&phone_id));
        assert_eq!(
            tablet_peer
                .call::<RegisterDevicePush>(&registration("ef", 2))
                .await,
            registered
        );

        assert!(access.revoke(phone.public_key()).await.unwrap());
        phone_peer.closed().await;
        assert_eq!(registered_devices(&store), std::slice::from_ref(&tablet_id));
        assert_eq!(tablet_peer.call::<DevicePushStatus>(&()).await, registered);

        // Approval again does not restore the registration.
        assert!(access.approve(phone.public_key()).await.unwrap());
        let (_dialer, mut phone_peer) = direct(address, &host, &phone).await.unwrap();
        assert_eq!(phone_peer.call::<DevicePushStatus>(&()).await, unregistered);

        // The host's own client has a device identity too.
        let mut host_client = local(&config, &identity()).await;
        assert_eq!(
            host_client.call::<DevicePushStatus>(&()).await,
            unregistered
        );

        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}
