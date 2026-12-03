use aws_lc_rs::digest::{self, Context, SHA256};
use std::io::{self, Read};

const MAX_SHA256_BYTES: u64 = u64::MAX / 8;

pub(crate) fn sha256_output(digest: digest::Digest) -> [u8; 32] {
    digest.as_ref().try_into().expect("32-byte SHA-256 digest")
}

pub fn sha256_hex_digest(digest: [u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
pub fn sha256_hex(bytes: &[u8]) -> String {
    sha256_hex_digest(sha256_output(digest::digest(&SHA256, bytes)))
}
pub fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    use aws_lc_rs::hmac;
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), message)
        .as_ref()
        .try_into()
        .expect("32-byte HMAC tag")
}

pub fn verify_hmac_sha256(key: &[u8; 32], message: &[u8], tag: &[u8; 32]) -> bool {
    use aws_lc_rs::hmac;
    hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, key), message, tag).is_ok()
}
/// Hash the supplied reader. Callers apply their own `Read::take` limit.
pub fn sha256_reader(mut reader: impl Read) -> io::Result<(u64, [u8; 32])> {
    let mut hash = Context::new(&SHA256);
    let mut length = 0u64;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = match reader.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok((length, sha256_output(hash.finish())));
        }
        length = length
            .checked_add(count as u64)
            .filter(|&length| length <= MAX_SHA256_BYTES)
            .ok_or_else(|| io::Error::other("hash length exhausted"))?;
        hash.update(&buffer[..count]);
    }
}
