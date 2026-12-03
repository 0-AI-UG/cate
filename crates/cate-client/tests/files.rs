use cate_client::{FileConnection, FileConnectionIssue as Issue, FileReadFailure as Failure};
use cate_protocol::{
    BulkDescriptor, BulkHandle, BulkTicket, Message, Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::{self as rpc, FilePath, FileSourcePage},
};
use sha2::{Digest, Sha256};
fn path() -> FilePath {
    FilePath::UnixBytes(b"file".to_vec())
}
fn handle(bytes: &[u8]) -> BulkHandle {
    BulkHandle {
        ticket: BulkTicket::from_bytes([8; 16]),
        descriptor: BulkDescriptor {
            id: 1,
            length: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        },
    }
}
fn request(core: &mut FileConnection, method: &str) -> (u64, serde_json::Value) {
    let effects = core.take_requests().unwrap();
    let mut requests = effects
        .into_iter()
        .filter_map(|effect| match effect.message {
            Message::Request {
                id,
                method: found,
                params,
            } => {
                assert_eq!(found, method);
                Some((id, params))
            }
            Message::Cancel { .. } => None,
            _ => panic!("invalid file effect"),
        });
    let value = requests.next().unwrap();
    assert!(requests.next().is_none());
    value
}
fn reply(id: u64, value: impl serde::Serialize) -> Message {
    Message::Response {
        id,
        reply: Reply::Ok(serde_json::to_value(value).unwrap()),
    }
}
#[test]
fn verified_bytes_and_ordered_release_keep_one_capture_and_no_client_local_paths() {
    let mut core = FileConnection::default();
    assert_eq!(core.read(path(), 3), Err(Issue::NotConnected));
    let attachment = core.attach().unwrap();
    let read = core.read(path(), 3).unwrap();
    assert_eq!(core.read(path(), 3), Err(Issue::Busy));
    let (id, params) = request(&mut core, rpc::READ);
    assert_eq!(params["path"]["encoding"], "unixBytes");
    core.receive(attachment, reply(id, handle(b"raw"))).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    assert!(core.take_bulk_fetch().is_none());
    assert!(core.complete_bulk_fetch(&fetch, b"raw".to_vec()).unwrap());
    let result = core.take_result().unwrap();
    assert_eq!(result.read, read);
    assert_eq!(result.path, path());
    assert_eq!(result.attachment, attachment);
    let bytes = result.result.unwrap();
    assert_eq!(bytes.bytes, b"raw");
    assert_eq!(bytes.sha256, handle(b"raw").descriptor.sha256);
    core.read(path(), 3).unwrap();
    let (release, params) = request(&mut core, rpc::RELEASE);
    assert_eq!(
        serde_json::from_value::<BulkHandle>(params).unwrap(),
        fetch.handle
    );
    assert!(
        core.take_requests().unwrap().is_empty(),
        "new read waits for release acknowledgement"
    );
    core.receive(attachment, reply(release, false)).unwrap();
    request(&mut core, rpc::READ);
}
#[test]
fn cancellation_resolves_unknown_tickets_and_revokes_known_transfers() {
    let mut core = FileConnection::default();
    let attachment = core.attach().unwrap();
    core.read(path(), 3).unwrap();
    let (id, _) = request(&mut core, rpc::READ);
    assert!(core.cancel());
    assert!(core.busy());
    assert_eq!(core.read(path(), 3), Err(Issue::Busy));
    core.receive(attachment, reply(id, handle(b"raw"))).unwrap();
    assert!(core.take_bulk_fetch().is_none());
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Cancelled)
    ));
    let (release, _) = request(&mut core, rpc::RELEASE);
    core.receive(attachment, reply(release, true)).unwrap();
    core.read(path(), 3).unwrap();
    let (id, _) = request(&mut core, rpc::READ);
    core.receive(attachment, reply(id, handle(b"raw"))).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    assert!(core.cancel());
    assert!(!core.complete_bulk_fetch(&fetch, b"raw".to_vec()).unwrap());
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Cancelled)
    ));
    let (release, _) = request(&mut core, rpc::RELEASE);
    core.receive(attachment, reply(release, true)).unwrap();
    core.read(path(), 3).unwrap();
    assert!(core.cancel());
    assert!(core.take_requests().unwrap().is_empty());
}
#[test]
fn bounded_deadline_retries_keep_the_exact_read_and_ignore_late_wire_responses() {
    let mut core = FileConnection::default();
    let attachment = core.attach().unwrap();
    core.read(path(), 3).unwrap();
    let (first, params) = request(&mut core, rpc::READ);
    core.request_expired(attachment, first).unwrap();
    let (second, retry) = request(&mut core, rpc::READ);
    assert_eq!(params, retry);
    assert!(second > first);
    core.receive(attachment, reply(first, handle(b"raw")))
        .unwrap();
    assert!(core.take_bulk_fetch().is_none());
    core.request_expired(attachment, second).unwrap();
    let (third, retry) = request(&mut core, rpc::READ);
    assert_eq!(params, retry);
    assert_eq!(
        core.request_expired(attachment, third),
        Err(Issue::DeadlineExceeded)
    );
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Deadline)
    ));
    core.connection_lost(attachment);
    let fresh = core.attach().unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    core.receive(attachment, reply(third, handle(b"raw")))
        .unwrap();
    assert!(core.take_bulk_fetch().is_none());
    core.read(path(), 3).unwrap();
    let (id, _) = request(&mut core, rpc::READ);
    core.receive(
        fresh,
        Message::Response {
            id,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::Gone,
                message: "file missing".into(),
            }),
        },
    )
    .unwrap();
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Remote(_))
    ));
    assert_eq!(core.attachment(), Some(fresh));
}
#[test]
fn unverified_or_obsolete_content_never_becomes_a_current_result() {
    let mut core = FileConnection::default();
    let attachment = core.attach().unwrap();
    core.read(path(), 3).unwrap();
    let (id, _) = request(&mut core, rpc::READ);
    assert_eq!(
        core.receive(attachment, reply(id, handle(b"oversized"))),
        Err(Issue::MalformedReply)
    );
    assert!(core.take_result().is_none());
    core.connection_lost(attachment);
    let attachment = core.attach().unwrap();
    core.read(path(), 3).unwrap();
    let (id, _) = request(&mut core, rpc::READ);
    core.receive(attachment, reply(id, handle(b"raw"))).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    assert_eq!(
        core.complete_bulk_fetch(&fetch, b"bad".to_vec()),
        Err(Issue::CorruptContent)
    );
    assert!(core.take_result().is_none());
    core.connection_lost(attachment);
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Disconnected)
    ));
    let fresh = core.attach().unwrap();
    assert_ne!(fresh, attachment);
    assert!(!core.complete_bulk_fetch(&fetch, b"raw".to_vec()).unwrap());
    assert!(core.take_requests().unwrap().is_empty());
    core.read(path(), 3).unwrap();
    let (id, _) = request(&mut core, rpc::READ);
    core.receive(fresh, reply(id, handle(b"raw"))).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    core.fail_bulk_fetch(&fetch);
    assert!(matches!(
        core.take_result().unwrap().result,
        Err(Failure::Download)
    ));
    let (release, _) = request(&mut core, rpc::RELEASE);
    core.request_expired(fresh, release).unwrap();
    let (release, _) = request(&mut core, rpc::RELEASE);
    core.request_expired(fresh, release).unwrap();
    let (release, _) = request(&mut core, rpc::RELEASE);
    assert_eq!(
        core.request_expired(fresh, release),
        Err(Issue::DeadlineExceeded)
    );
}

#[test]
fn listed_pdf_capture_retries_on_the_shared_lane_and_completes_only_to_a_sink() {
    let mut core = FileConnection::default();
    let attachment = core.attach().unwrap();
    let path = FilePath::UnixBytes(b"report.pdf".to_vec());
    let observed = FileSourcePage {
        listing: 7,
        page: 3,
    };
    let read = core.read_pdf_owned(path.clone(), observed).unwrap();
    assert_eq!(core.read_owned(path.clone(), 10), Err(Issue::Busy));
    let (first, params) = request(&mut core, rpc::CAPTURE_PDF);
    let captured = rpc::CapturePdf::decode_params(params.clone()).unwrap();
    assert_eq!(captured.path, path);
    assert_eq!(captured.observed, observed);
    core.request_expired(attachment, first).unwrap();
    let (retry, retried) = request(&mut core, rpc::CAPTURE_PDF);
    assert!(retry > first);
    assert_eq!(retried, params);

    let mut granted = handle(b"%PDF-");
    granted.descriptor.length = u64::from(rpc::MAX_FILE_PDF_CAPTURE_BYTES);
    core.receive(attachment, reply(first, &granted)).unwrap();
    assert!(core.take_bulk_fetch().is_none());
    core.receive(attachment, reply(retry, &granted)).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    assert_eq!(fetch.read, read);
    assert_eq!(fetch.handle, granted);
    assert!(fetch.requires_sink());
    assert_eq!(fetch.max_bytes(), rpc::MAX_FILE_PDF_CAPTURE_BYTES);
    assert_eq!(
        core.complete_bulk_fetch(&fetch, b"%PDF-".to_vec()),
        Err(Issue::SinkRequired),
    );
    assert!(core.is_bulk_fetch_current(&fetch));
    assert!(core.complete_bulk_fetch_to_sink(&fetch));
    assert!(!core.complete_bulk_fetch_to_sink(&fetch));
    assert!(core.take_result_for(read).is_none());

    core.read_owned(path, 10).unwrap();
    let (release, params) = request(&mut core, rpc::RELEASE);
    assert_eq!(rpc::Release::decode_params(params).unwrap(), granted);
    core.receive(attachment, reply(release, true)).unwrap();
    let (id, params) = request(&mut core, rpc::READ);
    let ordinary = rpc::Read::decode_params(params).unwrap();
    assert_eq!(ordinary.read, captured.id + 1);
    core.receive(attachment, reply(id, handle(b"raw"))).unwrap();
    let fetch = core.take_bulk_fetch().unwrap();
    assert!(!fetch.requires_sink());
    assert_eq!(fetch.max_bytes(), 10);
    assert!(core.complete_bulk_fetch(&fetch, b"raw".to_vec()).unwrap());
}

#[test]
fn listed_pdf_capture_rejects_invalid_descriptors_and_releases_cancelled_tickets() {
    let mut core = FileConnection::default();
    let path = FilePath::Utf8("report.pdf".into());
    let observed = FileSourcePage {
        listing: 2,
        page: 1,
    };
    for length in [4, u64::from(rpc::MAX_FILE_PDF_CAPTURE_BYTES) + 1] {
        let attachment = core.attach().unwrap();
        core.read_pdf_owned(path.clone(), observed).unwrap();
        let (id, _) = request(&mut core, rpc::CAPTURE_PDF);
        let mut invalid = handle(b"%PDF-");
        invalid.descriptor.length = length;
        assert_eq!(
            core.receive(attachment, reply(id, invalid)),
            Err(Issue::MalformedReply),
        );
        assert!(core.take_bulk_fetch().is_none());
        core.connection_lost(attachment);
        assert!(matches!(
            core.take_result().unwrap().result,
            Err(Failure::Disconnected)
        ));
    }

    let attachment = core.attach().unwrap();
    let read = core.read_pdf_owned(path, observed).unwrap();
    let (id, _) = request(&mut core, rpc::CAPTURE_PDF);
    assert!(core.cancel_read(read));
    let granted = handle(b"%PDF-");
    core.receive(attachment, reply(id, &granted)).unwrap();
    assert!(core.take_bulk_fetch().is_none());
    assert!(core.take_result_for(read).is_none());
    let (_, params) = request(&mut core, rpc::RELEASE);
    assert_eq!(rpc::Release::decode_params(params).unwrap(), granted);
}
