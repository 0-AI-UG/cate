use cate_foundation::{SigningKey, verify_signature};

fn hex(value: &str) -> Vec<u8> {
    assert_eq!(value.len() % 2, 0, "invalid public test-vector hex");
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
#[test]
fn ed25519_matches_rfc8032_vector_and_rejects_modified_and_noncanonical_inputs() {
    // RFC 8032 section 7.1 TEST 1: public interoperability fixture, not a credential.
    // https://www.rfc-editor.org/rfc/rfc8032#section-7.1
    let mut der = hex("302e020100300506032b657004220420");
    der.extend(hex(
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
    ));
    let key = SigningKey::from_pkcs8(&der).unwrap();
    let raw_public = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    let mut public = hex("302a300506032b6570032100");
    public.extend(&raw_public);
    assert_eq!(key.public_key().as_slice(), public);
    let signature = hex(
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    );
    assert_eq!(key.sign(b"").unwrap().as_slice(), signature);
    verify_signature(&public, b"", &signature).unwrap();
    assert!(verify_signature(&public, b"different", &signature).is_err());
    assert!(
        verify_signature(&raw_public, b"", &signature).is_err(),
        "raw public encoding cannot alias a DER identity"
    );
    let mut damaged = signature;
    damaged[0] ^= 1;
    assert!(verify_signature(&public, b"", &damaged).is_err());
    assert!(verify_signature(&public, b"", &damaged[..63]).is_err());
    public[8] ^= 1;
    assert!(verify_signature(&public, b"", &damaged).is_err());
    assert!(SigningKey::from_pkcs8(&[]).is_err());
    assert!(SigningKey::from_pkcs8(&vec![0; 257]).is_err());
}
#[test]
fn generated_identity_round_trips_without_debugging_private_material() {
    let (key, secret) = SigningKey::generate().unwrap();
    let restored = SigningKey::from_pkcs8(secret.as_bytes()).unwrap();
    assert_eq!(key.public_key(), restored.public_key());
    let signature = restored.sign(b"native identity round trip").unwrap();
    verify_signature(key.public_key(), b"native identity round trip", &signature).unwrap();
    let (other, _) = SigningKey::generate().unwrap();
    assert_ne!(key.public_key(), other.public_key());
    assert_eq!(format!("{secret:?}"), "SecretKeyDer([REDACTED])");
    assert_eq!(format!("{key:?}"), "SigningKey([REDACTED])");
}

#[test]
fn device_identity_domain_stays_compatible_with_existing_local_registration() {
    assert_eq!(
        cate_foundation::device_id(&[1, 2, 3]),
        "1388309329612cbcbb4f0950ae77a98d545cc67b8d0cf452436ab164c032d9fc"
    );
    assert_ne!(
        cate_foundation::device_id(&[1, 2, 3]),
        cate_foundation::device_id(&[1, 2, 3, 0])
    );
}
