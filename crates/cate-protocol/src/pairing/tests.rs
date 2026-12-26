use super::*;

fn invitation(endpoint: &str, direct: &str) -> DirectInvitation {
    DirectInvitation {
        workspace: [1; 32],
        runtime_key: spki([2; 32]),
        endpoint: endpoint.parse().unwrap(),
        direct: direct.parse().unwrap(),
        secret: [4; 32],
    }
}

#[test]
fn portable_code_round_trips_both_address_families() {
    for input in [
        invitation("127.0.0.1:1234", "127.0.0.1:4321"),
        invitation("[::1]:1234", "[::1]:4321"),
    ] {
        let payload = input.to_payload().unwrap();
        assert!(payload.len() <= MAX_INVITATION_BYTES);
        let decoded = DirectInvitation::from_payload(&payload).unwrap();
        assert_eq!(input.workspace, decoded.workspace);
        assert_eq!(input.runtime_key, decoded.runtime_key);
        assert_eq!(input.endpoint, decoded.endpoint);
        assert_eq!(input.direct, decoded.direct);
        assert_eq!(input.secret, decoded.secret);
        assert_eq!(decoded.to_payload().unwrap().as_slice(), payload.as_slice());
        assert!(DirectInvitation::from_payload(&payload[..payload.len() - 1]).is_err());
        let code = input.to_code().unwrap();
        assert_eq!(
            DirectInvitation::from_code(&code)
                .unwrap()
                .to_payload()
                .unwrap()
                .as_slice(),
            payload.as_slice()
        );
        assert!(DirectInvitation::from_code(&format!("{}=", code.as_str())).is_err());
        let earlier = code.replacen("cate-direct-v2.", "cate-direct-v1.", 1);
        assert!(DirectInvitation::from_code(&earlier).is_err());
    }
}

#[test]
fn both_pairing_links_carry_the_code_and_nothing_else_does() {
    let invitation = invitation("192.168.1.4:4100", "192.168.1.4:4101");
    let code = invitation.to_code().unwrap();
    for prefix in [PAIRING_WEB_LINK, PAIRING_APP_LINK] {
        let link = format!("{prefix}{}", code.as_str());
        assert_eq!(pairing_link_code(&link), Some(code.as_str()));
        let read = DirectInvitation::from_code(&link).unwrap();
        assert_eq!(read.workspace, invitation.workspace);
        assert_eq!(read.secret, invitation.secret);
    }
    for other in [
        "https://connect-rs.cate.cero-ai.com/pair?",
        "https://connect-rs.cate.cero-ai.com.example.com/pair#",
        "http://connect-rs.cate.cero-ai.com/pair#",
        "cate://pair?",
    ] {
        let text = format!("{other}{}", code.as_str());
        assert_eq!(pairing_link_code(&text), None);
        assert!(DirectInvitation::from_code(&text).is_err());
    }
    let nested = format!("{PAIRING_WEB_LINK}{PAIRING_APP_LINK}{}", code.as_str());
    assert!(DirectInvitation::from_code(&nested).is_err());
}

#[test]
fn public_device_code_carries_only_the_canonical_ed25519_key() {
    let key = spki([71; 32]);
    let code = format_direct_device_key(&key).unwrap();
    assert_eq!(parse_direct_device_key(&code), Some(key));
    assert!(format_direct_device_key(&[71; 44]).is_none());
    for bad in [
        format!("{code}="),
        format!("{code}\n"),
        code[1..].to_owned(),
    ] {
        assert!(parse_direct_device_key(&bad).is_none());
    }
}

#[test]
fn portable_code_rejects_ambiguous_metadata() {
    for input in [
        invitation("127.0.0.1:1234", "127.0.0.2:4321"),
        invitation("127.0.0.1:1234", "127.0.0.1:1234"),
        invitation("127.0.0.1:0", "127.0.0.1:1234"),
        invitation("[::ffff:224.0.0.1]:1234", "[::ffff:224.0.0.1]:4321"),
    ] {
        assert!(input.to_payload().is_err());
    }
    let mut bad_pin = invitation("127.0.0.1:1234", "127.0.0.1:4321");
    bad_pin.runtime_key = [3; 44];
    assert!(bad_pin.to_payload().is_err());
    assert!(DirectInvitation::from_payload(&[0; MAX_INVITATION_BYTES + 1]).is_err());
}

#[test]
fn proof_message_covers_scope_ports_runtime_pin_and_connection() {
    let input = invitation("127.0.0.1:1234", "127.0.0.1:4321");
    let proof = input.proof_message(&[5; 32]);
    let edits: [fn(&mut DirectInvitation); 4] = [
        |invitation| invitation.workspace = [6; 32],
        |invitation| invitation.direct.set_port(5678),
        |invitation| invitation.endpoint.set_port(5678),
        |invitation| invitation.runtime_key = spki([6; 32]),
    ];
    for change in edits {
        let mut changed = input.clone();
        change(&mut changed);
        assert_ne!(proof, changed.proof_message(&[5; 32]));
    }
    assert_ne!(proof, input.proof_message(&[6; 32]));
}
