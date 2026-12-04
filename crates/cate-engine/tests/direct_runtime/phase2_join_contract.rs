use super::*;
use cate_desktop::format_direct_invitation;
use cate_mobile::MobileDirectInvitation;

// Synthetic inputs matching the pinned legacy codec. The secret consists of
// ten zero bytes. The old LAN endpoint is parsed without being dialed.
const LEGACY_NETWORK_LINK: &str = "cate://pair?r=aaaabbbbccccdddd&k=aaaabbbbccccddddeeee&s=aaaaaaaaaaaaaaaa&i=eeee&m=sameNetwork&a=192.168.1.4%3A4100";
const LEGACY_TYPED_CODE: &str = "\tAAAA BBBB CCCC DDDD EEEE AAAA AAAA AAAA AAAA  \n";

#[tokio::test]
async fn a_native_invitation_preserves_both_addresses_and_exact_public_pins() {
    let hosted = Hosted::start().await;
    let recipient = hosted.device("recipient").await;
    let mut owner = local(&hosted.config, &hosted.host).await;
    let (invitation, _) = issue(&mut owner, &recipient).await;
    let code = format_direct_invitation(&invitation).unwrap();
    let desktop = parse_direct_invitation(&code).unwrap();
    assert_eq!(desktop.workspace, invitation.workspace);
    assert_eq!(desktop.runtime_key, *hosted.host.public_key());
    assert_eq!(desktop.guest_key, *recipient.public_key());
    assert_eq!(desktop.direct, hosted.access.local_addr());
    assert_eq!(desktop.endpoint, invitation.endpoint);
    assert!(desktop.endpoint.ip().is_loopback());
    assert_ne!(desktop.endpoint, desktop.direct);
    let mobile = MobileDirectInvitation::parse(&code).unwrap();
    assert_eq!(mobile.workspace_scope(), desktop.workspace);
    assert_eq!(mobile.runtime_pin(), desktop.runtime_key);
    assert_eq!(mobile.device_pin(), desktop.guest_key);
    assert_eq!(mobile.workspace_endpoint(), desktop.direct);
    join(&hosted, &recipient, desktop, "joined-with-native-code").await;
    assert_eq!(
        owner.call::<DirectAccess>(&()).await.approved_devices.len(),
        1
    );
    drop(owner);
    hosted.finish().await;
}

#[test]
#[ignore = "gap: join-parser-does-not-read-legacy-network-link"]
fn a_legacy_scanned_network_link_retains_its_pinned_lan_target() {
    if let Err(error) = parse_direct_invitation(LEGACY_NETWORK_LINK) {
        panic!("valid legacy QR link lost its runtime fingerprint and LAN endpoint: {error}");
    }
}

#[test]
#[ignore = "gap: join-parser-does-not-read-legacy-short-code"]
fn a_legacy_short_code_accepts_uppercase_and_group_separators() {
    // Desktop removes surrounding whitespace before passing text to the codec.
    if let Err(error) = parse_direct_invitation(LEGACY_TYPED_CODE.trim()) {
        panic!("valid legacy base32 code should parse independent of case and grouping: {error}");
    }
}

#[test]
fn malformed_pairing_input_returns_a_readable_error_before_join_can_dial() {
    let desktop = parse_direct_invitation("hello").err().unwrap();
    assert_eq!(desktop.to_string(), "invalid Direct pairing invitation");
    let mobile = MobileDirectInvitation::parse("hello").err().unwrap();
    assert_eq!(mobile.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(mobile.to_string(), desktop.to_string());
}

#[tokio::test]
#[ignore = "gap: unreachable-pairing-does-not-explain-anywhere-sharing"]
async fn an_unreachable_same_network_invitation_explains_anywhere_sharing() {
    timeout(Duration::from_secs(12), async {
        let hosted = Hosted::start().await;
        let recipient = hosted.device("recipient").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (invitation, _) = issue(&mut owner, &recipient).await;
        let pending = owner.call::<DirectAccess>(&()).await;

        let unreachable = UdpSocket::bind(loopback()).await.unwrap();
        let mut isolated = invitation.clone();
        isolated.endpoint = unreachable.local_addr().unwrap();
        let path = hosted.fixture.root().join("unreachable-pairing");
        let joining = join_direct_workspace(
            path.clone(),
            loopback(),
            isolated,
            &recipient,
            Instant::now() + Duration::from_secs(1),
        );
        let received = async {
            let mut first = [0; 2048];
            let (size, origin) = unreachable.recv_from(&mut first).await.unwrap();
            assert!(size > 0);
            assert!(origin.ip().is_loopback());
        };
        let (result, ()) = tokio::join!(joining, received);
        let diagnostic = result.err().expect("unreachable host must not pair");
        assert_eq!(diagnostic.kind(), io::ErrorKind::TimedOut);
        assert!(!path.join("pairing.json").exists());
        assert_eq!(owner.call::<DirectAccess>(&()).await, pending);

        join(&hosted, &recipient, invitation, "working-pairing").await;
        assert_eq!(
            owner.call::<DirectAccess>(&()).await.approved_devices.len(),
            1
        );
        drop(owner);
        hosted.finish().await;

        assert!(
            diagnostic.to_string().contains("Anywhere"),
            "same-network failure should tell the user how to share Anywhere: {diagnostic}"
        );
    })
    .await
    .expect("private native pairing diagnostic deadline");
}

#[tokio::test]
async fn a_consumed_invitation_cannot_add_another_device_or_another_saved_workspace() {
    timeout(Duration::from_secs(10), async {
        let hosted = Hosted::start().await;
        let recipient = hosted.device("recipient").await;
        let other = hosted.device("other-device").await;
        let mut owner = local(&hosted.config, &hosted.host).await;
        let (invitation, _) = issue(&mut owner, &recipient).await;
        join(&hosted, &recipient, invitation.clone(), "joined-once").await;
        let approved = owner.call::<DirectAccess>(&()).await;
        assert_eq!(
            approved.approved_devices,
            [format_direct_device_key(recipient.public_key()).unwrap()]
        );
        assert!(approved.pending_invitation_id.is_none());
        let first = hosted.fixture.root().join("joined-once/pairing.json");
        let old_pins = fs::read(&first).unwrap();
        let grants = fs::read(hosted.grants()).unwrap();

        let other_path = hosted.fixture.root().join("other-attempt");
        let wrong_device = join_direct_workspace(
            other_path.clone(),
            loopback(),
            invitation.clone(),
            &other,
            Instant::now() + WAIT,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(wrong_device.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            wrong_device.to_string(),
            "direct invitation belongs to a different device"
        );
        assert!(!other_path.join("pairing.json").exists());
        let replay_path = hosted.fixture.root().join("replay-attempt");
        let replay = join_direct_workspace(
            replay_path.clone(),
            loopback(),
            invitation,
            &recipient,
            Instant::now() + Duration::from_millis(500),
        )
        .await
        .err()
        .unwrap();
        eprintln!(
            "a redeemed invitation failed with {:?}: {replay}",
            replay.kind()
        );
        assert!(
            replay.to_string().contains("refused"),
            "reusing an invitation should report refusal: {replay}"
        );
        assert!(!replay_path.join("pairing.json").exists());
        assert_eq!(owner.call::<DirectAccess>(&()).await, approved);
        assert_eq!(fs::read(hosted.grants()).unwrap(), grants);
        assert_eq!(fs::read(first).unwrap(), old_pins);
        drop(owner);
        hosted.finish().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_different_running_runtime_cannot_answer_for_the_pinned_runtime() {
    timeout(Duration::from_secs(15), async {
        let intended = Hosted::start().await;
        let foreign = Hosted::start().await;
        assert_ne!(foreign.host.public_key(), intended.host.public_key());
        let recipient = intended.device("recipient").await;
        let mut intended_owner = local(&intended.config, &intended.host).await;
        let mut foreign_owner = local(&foreign.config, &foreign.host).await;
        let (pinned, intended_id) = issue(&mut intended_owner, &recipient).await;
        let (other, foreign_id) = issue(&mut foreign_owner, &recipient).await;
        let path = intended.fixture.root().join("foreign-responder");
        let mut forwarded = pinned.clone();
        forwarded.endpoint = other.endpoint;
        forwarded.direct = other.direct;
        let failure = join_direct_workspace(
            path.clone(),
            loopback(),
            forwarded,
            &recipient,
            Instant::now() + WAIT,
        )
        .await
        .err()
        .unwrap();
        eprintln!(
            "the other runtime answered with a different TLS key: {:?}: {failure}",
            failure.kind()
        );
        assert_eq!(failure.kind(), io::ErrorKind::PermissionDenied);
        assert!(!path.join("pairing.json").exists());
        assert_eq!(
            intended_owner
                .call::<DirectAccess>(&())
                .await
                .pending_invitation_id,
            Some(intended_id)
        );
        assert_eq!(
            foreign_owner
                .call::<DirectAccess>(&())
                .await
                .pending_invitation_id,
            Some(foreign_id)
        );
        assert!(!intended.grants().exists());
        assert!(!foreign.grants().exists());
        join(&foreign, &recipient, other, "known-foreign-runtime").await;
        join(&intended, &recipient, pinned, "known-intended-runtime").await;
        for (hosted, directory) in [
            (&intended, "known-intended-runtime"),
            (&foreign, "known-foreign-runtime"),
        ] {
            let record: serde_json::Value = serde_json::from_slice(
                &fs::read(hosted.fixture.root().join(directory).join("pairing.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(
                record["runtime_key"],
                serde_json::json!(hosted.host.public_key().as_slice())
            );
        }
        drop(intended_owner);
        drop(foreign_owner);
        intended.finish().await;
        foreign.finish().await;
    })
    .await
    .unwrap();
}
