//! Sealing of device push payloads: ChaCha20-Poly1305 under the device's own
//! key, as nonce, ciphertext and tag. Only the addressed device opens it.

use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use cate_protocol::push::{
    PUSH_KEY_BYTES, PUSH_NONCE_BYTES, PushMessage, decode_sealed_push, encode_sealed_push,
};

/// Seals one message for the device that registered `key`.
pub fn seal_push(key: &[u8; PUSH_KEY_BYTES], message: &PushMessage) -> Option<String> {
    let mut nonce = [0; PUSH_NONCE_BYTES];
    aws_lc_rs::rand::fill(&mut nonce).ok()?;
    seal_push_with_nonce(key, message, nonce)
}

/// Seals with an explicit nonce. Fixtures use it for reproducible vectors; a
/// nonce must never repeat under one key.
pub fn seal_push_with_nonce(
    key: &[u8; PUSH_KEY_BYTES],
    message: &PushMessage,
    nonce: [u8; PUSH_NONCE_BYTES],
) -> Option<String> {
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).ok()?);
    let mut sealed = serde_json::to_vec(message).ok()?;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut sealed,
    )
    .ok()?;
    let mut combined = nonce.to_vec();
    combined.append(&mut sealed);
    Some(encode_sealed_push(&combined))
}

/// Opens a sealed payload. Returns nothing for another key, tampered bytes,
/// or a payload that is not a push message.
pub fn open_push(key: &[u8; PUSH_KEY_BYTES], sealed: &str) -> Option<PushMessage> {
    let mut combined = decode_sealed_push(sealed)?;
    let nonce = Nonce::try_assume_unique_for_key(&combined[..PUSH_NONCE_BYTES]).ok()?;
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).ok()?);
    let plain = key
        .open_in_place(nonce, Aad::empty(), &mut combined[PUSH_NONCE_BYTES..])
        .ok()?;
    serde_json::from_slice(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> PushMessage {
        PushMessage {
            ask_id: None,
            machine_id: "r".into(),
            workspace: cate_protocol::push::PushWorkspace {
                id: "w".into(),
                name: "cate".into(),
            },
            kind: "k".into(),
            panel_id: None,
            title: "t".into(),
            body: "b".into(),
        }
    }

    #[test]
    fn seals_a_message_only_the_device_key_opens() {
        let key = [7; PUSH_KEY_BYTES];
        let sealed = seal_push(&key, &message()).unwrap();
        assert_eq!(open_push(&key, &sealed), Some(message()));
        assert_eq!(open_push(&[0; PUSH_KEY_BYTES], &sealed), None);
        assert!(!sealed.contains("title"));
        assert_ne!(seal_push(&key, &message()).unwrap(), sealed);

        let mut tampered = decode_sealed_push(&sealed).unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(open_push(&key, &encode_sealed_push(&tampered)), None);
    }

    /// The vector the iOS notification extension fixture opens with CryptoKit.
    #[test]
    fn explicit_nonce_vector_is_stable() {
        let sealed = seal_push_with_nonce(&[7; PUSH_KEY_BYTES], &message(), [1; 12]).unwrap();
        assert!(sealed.starts_with("AQEBAQEBAQEBAQEB"));
        assert_eq!(
            sealed,
            seal_push_with_nonce(&[7; PUSH_KEY_BYTES], &message(), [1; 12]).unwrap()
        );
        assert_eq!(open_push(&[7; PUSH_KEY_BYTES], &sealed), Some(message()));
    }
}
