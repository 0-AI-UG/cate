//! The network endpoint every client uses: straight to the pinned runtime,
//! else through a relay.

use cate_foundation::SigningKey;
use cate_protocol::{ClientDeclaration, Compatibility, VersionInfo};
use cate_transport::{
    DirectIdentity, DirectListener, NetworkWorkspaceEndpoint, RelayRouteAdmission,
    accept_relay_mux, open_relay_route,
};
use std::{net::SocketAddr, num::NonZeroUsize, sync::Arc, time::Duration};
use tokio::{
    net::{TcpListener, UdpSocket},
    time::{Instant, timeout},
};

const WAIT: Duration = Duration::from_secs(20);

fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

fn identity() -> DirectIdentity {
    let (_, secret) = SigningKey::generate().unwrap();
    DirectIdentity::from_pkcs8(secret.as_bytes()).unwrap()
}

fn declaration(identity: &DirectIdentity) -> ClientDeclaration {
    ClientDeclaration {
        kind: Default::default(),
        public_key: identity.public_key().to_vec(),
        name: "Network fixture".into(),
        features: vec![],
    }
}

#[tokio::test]
async fn a_paired_runtime_is_reached_directly_at_its_address() {
    let runtime = identity();
    let client = identity();
    let listener = DirectListener::bind(loopback(), &runtime, &[*client.public_key()]).unwrap();
    let endpoint = NetworkWorkspaceEndpoint::direct(
        loopback(),
        listener.local_addr().unwrap(),
        *runtime.public_key(),
        client.clone(),
    )
    .unwrap();
    let (session, admitted) = timeout(WAIT, async {
        tokio::join!(
            endpoint.dial(declaration(&client)),
            listener.accept_session(VersionInfo::default(), Instant::now() + WAIT),
        )
    })
    .await
    .unwrap();
    assert_eq!(session.unwrap().compatibility, Compatibility::Compatible);
    assert_eq!(
        admitted.unwrap().1.peer_client(),
        Some(&declaration(&client))
    );
}

#[tokio::test]
async fn a_runtime_that_does_not_answer_directly_is_reached_through_the_relay() {
    let runtime = identity();
    let client = identity();
    let service = identity();
    let admission = Arc::new(RelayRouteAdmission::new(
        service.clone(),
        NonZeroUsize::new(4).unwrap(),
    ));
    let route = [7; 32];
    admission
        .register(
            route,
            [*client.public_key(), *runtime.public_key()],
            Instant::now() + WAIT,
        )
        .unwrap();
    let relay = TcpListener::bind(loopback()).await.unwrap();
    let relay_address = relay.local_addr().unwrap();
    let serving = tokio::spawn(async move {
        while let Ok((stream, _)) = relay.accept().await {
            let admission = Arc::clone(&admission);
            tokio::spawn(async move { admission.serve(stream, Instant::now() + WAIT).await });
        }
    });
    let pin = *service.public_key();
    let runtime_leg = {
        let runtime = runtime.clone();
        let approved = [*client.public_key()];
        tokio::spawn(async move {
            let deadline = Instant::now() + WAIT;
            let stream = open_relay_route(relay_address, pin, &runtime, route, deadline)
                .await
                .unwrap();
            accept_relay_mux(
                stream,
                &runtime,
                &approved,
                VersionInfo::default(),
                deadline,
            )
            .await
            .unwrap()
        })
    };
    // An address nothing answers at.
    let silent = UdpSocket::bind(loopback()).await.unwrap();
    let device = client.clone();
    let endpoint = NetworkWorkspaceEndpoint::direct_with_relay(
        loopback(),
        silent.local_addr().unwrap(),
        *runtime.public_key(),
        client.clone(),
        move |deadline| {
            let device = device.clone();
            async move { open_relay_route(relay_address, pin, &device, route, deadline).await }
        },
    )
    .unwrap();
    let session = timeout(WAIT, endpoint.dial(declaration(&client)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.compatibility, Compatibility::Compatible);
    let (_mux, admitted) = timeout(WAIT, runtime_leg).await.unwrap().unwrap();
    assert_eq!(admitted.peer_client(), Some(&declaration(&client)));
    serving.abort();
}
