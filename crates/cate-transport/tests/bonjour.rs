#![cfg(target_os = "macos")]

use cate_foundation::SigningKey;
use cate_protocol::{ClientDeclaration, Compatibility, VersionInfo};
use cate_transport::{
    DirectDialer, DirectIdentity, DirectListener,
    local_discovery::{Bonjour, Candidate, Discovery},
};
use std::{io, net::SocketAddr, num::NonZeroU16, path::PathBuf, time::Duration};
use tokio::time::{Instant, timeout};

// DNSService's local-only scope uses the real daemon without advertising the
// fixture on the LAN. A separately built native helper is explicitly injected.
#[tokio::test]
#[ignore = "requires the compiled Swift helper and the macOS DNS-SD daemon"]
async fn local_only_publication_filters_hints_and_withdraws_when_the_owner_drops() {
    let helper = PathBuf::from(
        std::env::var_os("CATE_TEST_BONJOUR").expect("inject the compiled Bonjour helper"),
    );
    let bonjour = Bonjour::new(helper).unwrap();
    let identity = || {
        let (_, key) = SigningKey::generate().unwrap();
        DirectIdentity::from_pkcs8(key.as_bytes()).unwrap()
    };
    let runtime = identity();
    let other = identity();
    let device = identity();
    let loopback = SocketAddr::from(([127, 0, 0, 1], 0));
    let listener = DirectListener::bind(loopback, &runtime, &[*device.public_key()]).unwrap();
    let impostor = DirectListener::bind(loopback, &other, &[*device.public_key()]).unwrap();
    let port = NonZeroU16::new(listener.local_addr().unwrap().port()).unwrap();
    let mut discovery = bonjour.browse(u32::MAX, runtime.public_key()).unwrap();
    let mut different_pin = bonjour.browse(u32::MAX, other.public_key()).unwrap();
    let publication = bonjour
        .advertise(u32::MAX, port, runtime.public_key())
        .await
        .unwrap();
    let address = added_address(&mut discovery, port).await;
    assert_eq!(address, listener.local_addr().unwrap());
    assert!(
        timeout(Duration::from_millis(250), different_pin.next_event())
            .await
            .is_err()
    );
    drop(different_pin);

    let dialer = DirectDialer::bind(loopback, &device, *runtime.public_key()).unwrap();
    let declaration = ClientDeclaration {
        kind: Default::default(),
        public_key: device.public_key().to_vec(),
        name: "Bonjour fixture".into(),
        features: vec!["canvas".into()],
    };
    let forged_port = NonZeroU16::new(impostor.local_addr().unwrap().port()).unwrap();
    let forged_publication = bonjour
        .advertise(u32::MAX, forged_port, runtime.public_key())
        .await
        .unwrap();
    let forged = added_address(&mut discovery, forged_port).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let (server, rejected) = tokio::join!(
        impostor.accept(VersionInfo::default(), deadline),
        dialer.connect(
            forged,
            VersionInfo::default(),
            declaration.clone(),
            deadline
        ),
    );
    assert!(server.is_err());
    assert_eq!(
        rejected.err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    drop(forged_publication);

    let deadline = Instant::now() + Duration::from_secs(5);
    let (server, client) = tokio::join!(
        listener.accept(VersionInfo::default(), deadline),
        dialer.connect(
            address,
            VersionInfo::default(),
            declaration.clone(),
            deadline
        ),
    );
    assert_eq!(server.unwrap().peer_client(), Some(&declaration));
    assert_eq!(client.unwrap().compatibility(), Compatibility::Compatible);
    drop(publication);
    timeout(Duration::from_secs(8), async {
        while discovery.next_event().await.unwrap() != Candidate::Removed(address) {}
    })
    .await
    .expect("the native daemon did not withdraw the retired address");
}

async fn added_address(discovery: &mut Discovery, port: NonZeroU16) -> SocketAddr {
    timeout(Duration::from_secs(8), async {
        loop {
            if let Candidate::Added(address) = discovery.next_event().await.unwrap()
                && address.is_ipv4()
                && address.port() == port.get()
            {
                return address;
            }
        }
    })
    .await
    .expect("the native daemon did not resolve the published service")
}
