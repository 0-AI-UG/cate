use cate_protocol::{
    MethodScope, RpcMethod,
    file_rpc::{self as rpc, FilePath, FileReadRequest},
};
use serde_json::json;

#[test]
fn file_contracts_preserve_native_encodings_and_bound_requests() {
    for path in [
        FilePath::Utf8("日本語".into()),
        FilePath::UnixBytes(vec![255, b'x']),
        FilePath::WindowsUtf16(vec![0xd800, 123]),
    ] {
        let request = FileReadRequest {
            read: 1,
            path,
            max_bytes: 0,
            observed: None,
        };
        assert!(request.valid());
        let wire = serde_json::to_value(&request).unwrap();
        assert!(wire.get("observed").is_none());
        assert_eq!(rpc::Read::decode_params(wire.clone()).unwrap(), request);
        let mut listed = wire.clone();
        listed["observed"] = json!({"listing": 3, "page": 2});
        let mut observed = rpc::Read::decode_params(listed).unwrap();
        assert!(observed.valid());
        assert_eq!(
            observed.observed,
            Some(rpc::FileSourcePage {
                listing: 3,
                page: 2
            })
        );
        observed.observed.as_mut().unwrap().page = 0;
        assert!(!observed.valid());
        let mut extra = wire;
        extra["root"] = json!("/private");
        assert!(rpc::Read::decode_params(extra).is_err());
        let mut invalid = request;
        invalid.read = 0;
        assert!(!invalid.valid());
        invalid.read = 1;
        invalid.max_bytes = rpc::MAX_FILE_READ_BYTES + 1;
        assert!(!invalid.valid());
        invalid.max_bytes = 1;
        invalid.path = FilePath::UnixBytes(vec![1; rpc::MAX_FILE_PATH_UNITS + 1]);
        assert!(!invalid.valid());
        invalid.path = FilePath::Utf8(String::new());
        assert!(!invalid.valid());
    }
    for method in rpc::METHODS {
        assert_eq!(method.scope, MethodScope::Workspace);
        assert!(cate_protocol::workspace_rpc::METHODS.contains(method));
    }
}

#[test]
fn repository_image_pair_bounds_both_sides_and_rejects_trailing_bytes() {
    use cate_protocol::repository_rpc::{
        MAX_REPOSITORY_IMAGE_BULK_BYTES, MAX_REPOSITORY_IMAGE_BYTES, RepositoryImagePair,
        RepositoryImageSide,
    };

    let mut pair = RepositoryImagePair {
        old: RepositoryImageSide::Bytes(vec![1; MAX_REPOSITORY_IMAGE_BYTES]),
        new: RepositoryImageSide::Bytes(vec![2; MAX_REPOSITORY_IMAGE_BYTES]),
    };
    let body = pair.encode().unwrap();
    assert_eq!(body.len(), MAX_REPOSITORY_IMAGE_BULK_BYTES as usize);
    assert_eq!(RepositoryImagePair::decode(&body), Some(pair.clone()));
    assert!(RepositoryImagePair::decode(&body[..body.len() - 1]).is_none());
    pair.new = RepositoryImageSide::Missing;
    let mut body = pair.encode().unwrap();
    assert_eq!(RepositoryImagePair::decode(&body), Some(pair.clone()));
    body.push(0);
    assert!(RepositoryImagePair::decode(&body).is_none());
    pair.old = RepositoryImageSide::Bytes(vec![1; MAX_REPOSITORY_IMAGE_BYTES + 1]);
    assert!(pair.encode().is_none());
}

#[test]
fn pdf_capture_requires_a_native_pdf_path_and_exact_page() {
    for path in [
        FilePath::Utf8("notes.PDF".into()),
        FilePath::UnixBytes(vec![255, b'.', b'p', b'd', b'f']),
        FilePath::WindowsUtf16(vec![0xd800, 46, 80, 68, 70]),
    ] {
        let mut request = rpc::FilePdfCaptureRequest {
            id: 4,
            path,
            observed: rpc::FileSourcePage {
                listing: 9,
                page: 1,
            },
        };
        assert!(request.valid());
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(
            rpc::CapturePdf::decode_params(wire.clone()).unwrap(),
            request
        );
        let mut missing = wire.clone();
        missing.as_object_mut().unwrap().remove("observed");
        assert!(rpc::CapturePdf::decode_params(missing).is_err());
        let mut extra = wire;
        extra["maxBytes"] = json!(rpc::MAX_FILE_PDF_CAPTURE_BYTES);
        assert!(rpc::CapturePdf::decode_params(extra).is_err());
        request.id = 0;
        assert!(!request.valid());
        request.id = 4;
        request.observed.page = 0;
        assert!(!request.valid());
        request.observed.page = 1;
        request.path = FilePath::Utf8("notes.pdf.exe".into());
        assert!(!request.valid());
    }
}

#[test]
fn directory_contracts_join_native_names_and_bound_strict_inline_pages() {
    use rpc::{FileEntry, FileEntryKind, FileListPage, FileListRequest};
    assert_eq!(
        FilePath::Utf8(".".into()).join_name(&FilePath::UnixBytes(vec![255])),
        Some(FilePath::UnixBytes(vec![255]))
    );
    assert_eq!(
        FilePath::UnixBytes(b"parent".to_vec()).join_name(&FilePath::Utf8("child".into())),
        Some(FilePath::UnixBytes(b"parent/child".to_vec()))
    );
    assert_eq!(
        FilePath::Utf8(".".into()).join_name(&FilePath::WindowsUtf16(vec![0xd800])),
        Some(FilePath::WindowsUtf16(vec![0xd800]))
    );
    assert!(
        FilePath::UnixBytes(b"parent".to_vec())
            .join_name(&FilePath::WindowsUtf16(vec![65]))
            .is_none()
    );
    for name in ["..", ".", "a/b", "a\\b", "nul\0name"] {
        assert!(!FilePath::Utf8(name.into()).is_name());
    }
    assert!(FilePath::UnixBytes(b"back\\slash".to_vec()).is_name());
    let request = FileListRequest {
        listing: 1,
        path: FilePath::Utf8(".".into()),
        after: None,
    };
    assert!(request.valid());
    let mut wire = serde_json::to_value(&request).unwrap();
    wire["grant"] = json!("/private");
    assert!(rpc::List::decode_params(wire).is_err());
    let mut invalid = request;
    invalid.after = Some(0);
    assert!(!invalid.valid());
    invalid.after = None;
    invalid.listing = 0;
    assert!(!invalid.valid());
    let mut page = FileListPage {
        listing: 1,
        page: 1,
        entries: vec![],
        complete: false,
    };
    assert!(!page.valid());
    page.complete = true;
    assert!(page.valid());
    let entry = FileEntry {
        name: FilePath::UnixBytes(vec![255; 256]),
        kind: FileEntryKind::File,
    };
    page.entries = vec![entry.clone(); rpc::MAX_DIRECTORY_ENTRIES + 1];
    assert!(!page.valid());
    page.entries = (0..rpc::MAX_DIRECTORY_ENTRIES)
        .map(|index| FileEntry {
            name: FilePath::UnixBytes(
                format!("{index:03}")
                    .bytes()
                    .chain(std::iter::repeat_n(255, 253))
                    .collect(),
            ),
            kind: FileEntryKind::Other,
        })
        .collect();
    assert!(page.valid());
    let reply = rpc::List::reply(&page).unwrap();
    assert!(
        serde_json::to_vec(&cate_protocol::Message::Response {
            id: u64::MAX,
            reply
        })
        .unwrap()
        .len()
            < 256 * 1024
    );
    page.entries.push(entry);
    assert!(!page.valid());
    page.entries = vec![
        FileEntry {
            name: FilePath::UnixBytes(b"same".to_vec()),
            kind: FileEntryKind::File
        };
        2
    ];
    assert!(!page.valid());
}
