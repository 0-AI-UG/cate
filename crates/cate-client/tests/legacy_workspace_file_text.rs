use cate_client::verify_text_capture;
use cate_model::{TextBufferId, TextVersion};
use cate_protocol::{
    BulkDescriptor, BulkHandle, BulkTicket,
    file_rpc::text::{Capture, DiskObservation, DiskVersion, Head},
};
use sha2::{Digest, Sha256};

#[test]
fn workspace_text_capture_hashes_the_exact_utf8_bytes() {
    let buffer = TextBufferId::new([1; 16]).unwrap();
    let utf8 = [0xc3, 0xa9];
    let digest: [u8; 32] = Sha256::digest("é".as_bytes()).into();
    let captured = Capture {
        head: Head {
            buffer,
            version: TextVersion {
                heads: vec![[2; 32]],
            },
            bytes: 2,
            baseline: DiskVersion {
                bytes: 2,
                sha256: digest,
            },
            disk_observation: DiskObservation::Present,
            external: None,
            dirty: false,
            read_only: false,
            persistence_blocked: false,
            save_counter: 0,
            pending_save: None,
        },
        content: BulkHandle {
            ticket: BulkTicket::from_bytes([3; 16]),
            descriptor: BulkDescriptor {
                id: 1,
                length: 2,
                sha256: digest,
            },
        },
    };

    let verified = verify_text_capture(buffer, &captured, &utf8).unwrap();
    assert_eq!(verified.text, "é");
    assert_eq!(verified.text.as_bytes(), utf8);
    assert!(verified.external.is_none());
    assert!(verify_text_capture(buffer, &captured, "ê".as_bytes()).is_none());
    assert!(verify_text_capture(buffer, &captured, &[0xe9]).is_none());
}
