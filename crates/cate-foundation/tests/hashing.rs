use cate_foundation::{sha256_hex, sha256_hex_digest, sha256_reader};
use std::io::{self, Read};
#[test]
fn sha256_standard_vectors_match_streaming_and_hex_identity() {
    let million_a = "a".repeat(1_000_000);
    for (input, expected) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
        (
            million_a.as_str(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        ),
    ] {
        assert_eq!(sha256_hex(input.as_bytes()), expected);
        let (length, digest) = sha256_reader(input.as_bytes()).unwrap();
        assert_eq!(length, input.len() as u64);
        assert_eq!(sha256_hex_digest(digest), expected);
    }
}
struct Short {
    data: &'static [u8],
    interrupted: bool,
}
impl Read for Short {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = self.data.len().min(out.len()).min(1);
        out[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}
struct Refused;
impl Read for Refused {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}
#[test]
fn stream_hashing_retries_interruptions_honors_reader_limits_and_preserves_io_errors() {
    let (_, digest) = sha256_reader(
        Short {
            data: b"abcdef",
            interrupted: false,
        }
        .take(3),
    )
    .unwrap();
    assert_eq!(sha256_hex_digest(digest), sha256_hex(b"abc"));
    assert_eq!(
        sha256_reader(Refused).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}
