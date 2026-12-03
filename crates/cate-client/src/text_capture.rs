use cate_model::TextBufferId;
use cate_protocol::file_rpc::text::Capture;
use sha2::{Digest, Sha256};

/// Verified immutable UTF-8 capture. Text is omitted from debug output by
/// leaving the projection without a Debug implementation.
pub struct CapturedText<'a> {
    pub text: &'a str,
    pub external: Option<&'a str>,
}

/// Bind downloaded bytes to the requested buffer and the capture's metadata.
pub fn verify_text_capture<'a>(
    expected: TextBufferId,
    capture: &Capture,
    bytes: &'a [u8],
) -> Option<CapturedText<'a>> {
    let head = &capture.head;
    let external_bytes = head.external.map_or(0, |version| version.bytes);
    if !head.valid_for(expected)
        || u64::from(head.bytes) + u64::from(external_bytes) != bytes.len() as u64
        || capture.content.descriptor.length != bytes.len() as u64
        || <[u8; 32]>::from(Sha256::digest(bytes)) != capture.content.descriptor.sha256
    {
        return None;
    }
    let (text, external) = bytes.split_at(head.bytes as usize);
    let text = std::str::from_utf8(text).ok()?;
    let external = match head.external {
        Some(version) => {
            if <[u8; 32]>::from(Sha256::digest(external)) != version.sha256 {
                return None;
            }
            Some(std::str::from_utf8(external).ok()?)
        }
        None => None,
    };
    Some(CapturedText { text, external })
}
