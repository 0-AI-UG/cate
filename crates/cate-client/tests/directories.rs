use cate_client::{
    DirectoryConnection, DirectoryConnectionIssue as Issue, DirectoryFailureReason,
    DirectoryListingIds, DirectoryState,
};
use cate_protocol::{
    Message, Reply, RpcError, RpcErrorCode,
    file_rpc::{self as rpc, FileEntry, FileEntryKind, FileListPage, FilePath},
};
fn path(value: &str) -> FilePath {
    FilePath::Utf8(value.into())
}
fn request(core: &mut DirectoryConnection, method: &str) -> (u64, serde_json::Value) {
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
            _ => panic!("unexpected directory effect"),
        });
    let value = requests.next().unwrap();
    assert!(requests.next().is_none());
    value
}
fn page(listing: u64, number: u64, complete: bool) -> FileListPage {
    FileListPage {
        listing,
        page: number,
        entries: vec![FileEntry {
            name: FilePath::UnixBytes(b"name".to_vec()),
            kind: FileEntryKind::File,
        }],
        complete,
    }
}
fn named_page(listing: u64, number: u64, name: &str, complete: bool) -> FileListPage {
    FileListPage {
        entries: vec![FileEntry {
            name: path(name),
            kind: FileEntryKind::File,
        }],
        ..page(listing, number, complete)
    }
}
fn reply(id: u64, value: impl serde::Serialize) -> Message {
    Message::Response {
        id,
        reply: Reply::Ok(serde_json::to_value(value).unwrap()),
    }
}

fn remote(id: u64, code: RpcErrorCode) -> Message {
    Message::Response {
        id,
        reply: Reply::Error(RpcError {
            code,
            message: "directory fixture".into(),
        }),
    }
}

#[test]
fn no_directory_watch_is_sent_without_a_live_connection_and_a_root() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    core.set_watch_enabled(true);
    assert_eq!(
        core.open(&mut ids, path("project")),
        Err(Issue::NotConnected)
    );
    assert!(core.take_requests().unwrap().is_empty());

    core.attach().unwrap();
    core.set_watch_enabled(true);
    assert_eq!(core.open(&mut ids, path("")), Err(Issue::InvalidPath));
    assert!(core.take_requests().unwrap().is_empty());
    assert!(core.invalidated_listing().is_none());
}

#[test]
fn remounting_the_same_directory_starts_a_fresh_listing_and_watch() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    core.open(&mut ids, path("folder")).unwrap();
    let (list, params) = request(&mut core, rpc::LIST);
    let retired = params["listing"].as_u64().unwrap();
    core.receive(attachment, reply(list, page(retired, 1, true)))
        .unwrap();
    core.take_page().unwrap();
    let (old_watch, _) = request(&mut core, rpc::WATCH_LISTING);

    assert!(core.close());
    let (close, params) = request(&mut core, rpc::CLOSE_LISTING);
    assert_eq!(params["listing"], retired);
    core.receive(attachment, reply(close, true)).unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    core.receive(
        attachment,
        reply(old_watch, rpc::FileListingNotice { changed: true }),
    )
    .unwrap();
    assert!(core.invalidated_listing().is_none());

    core.open(&mut ids, path("folder")).unwrap();
    let (list, params) = request(&mut core, rpc::LIST);
    let mounted = params["listing"].as_u64().unwrap();
    assert_ne!(retired, mounted);
    assert_eq!(
        params["path"],
        serde_json::to_value(path("folder")).unwrap()
    );
    assert!(params["after"].is_null());
    core.receive(attachment, reply(list, page(mounted, 1, true)))
        .unwrap();
    core.take_page().unwrap();
    let (watch, params) = request(&mut core, rpc::WATCH_LISTING);
    assert_eq!(params["listing"], mounted);
    core.receive(
        attachment,
        reply(watch, rpc::FileListingNotice { changed: true }),
    )
    .unwrap();
    assert!(core.invalidated_listing().is_some());
}

#[test]
fn completed_directory_watch_coalesces_changes_and_ignores_retired_polls() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    let listing = core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    let wire_listing = params["listing"].as_u64().unwrap();
    core.receive(attachment, reply(id, page(wire_listing, 1, true)))
        .unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    core.take_page().unwrap();
    let (old_watch, params) = request(&mut core, rpc::WATCH_LISTING);
    assert_eq!(params["listing"], wire_listing);

    core.set_watch_enabled(false);
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 1);
    assert!(matches!(effects[0].message, Message::Cancel { id } if id == old_watch));
    core.receive(
        attachment,
        reply(old_watch, rpc::FileListingNotice { changed: true }),
    )
    .unwrap();
    assert_eq!(core.invalidated_listing(), None);

    core.set_watch_enabled(true);
    let (watch, _) = request(&mut core, rpc::WATCH_LISTING);
    core.receive(
        attachment,
        reply(watch, rpc::FileListingNotice { changed: false }),
    )
    .unwrap();
    let (watch, _) = request(&mut core, rpc::WATCH_LISTING);
    core.receive(
        attachment,
        reply(watch, rpc::FileListingNotice { changed: true }),
    )
    .unwrap();
    assert_eq!(core.invalidated_listing(), Some(listing));
    assert!(core.take_requests().unwrap().is_empty());
    core.open(&mut ids, path(".")).unwrap();
    assert_eq!(core.invalidated_listing(), None);
    request(&mut core, rpc::CLOSE_LISTING);
}

#[test]
fn capacity_refusal_pauses_only_the_exact_watch() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    let listing = core.open(&mut ids, path("folder")).unwrap();
    let (first, params) = request(&mut core, rpc::LIST);
    let wire_listing = params["listing"].as_u64().unwrap();
    core.receive(attachment, reply(first, page(wire_listing, 1, true)))
        .unwrap();
    assert_eq!(core.take_page().unwrap().listing, listing);
    let (watch, _) = request(&mut core, rpc::WATCH_LISTING);
    core.receive(attachment, remote(watch, RpcErrorCode::ResourceExhausted))
        .unwrap();
    let retry = core.watch_retry().unwrap();
    assert!(core.take_failure().is_none());
    assert_eq!(core.state(), DirectoryState::Ready { complete: true });
    assert!(core.take_requests().unwrap().is_empty());

    core.retry_watch(retry);
    let (watch, params) = request(&mut core, rpc::WATCH_LISTING);
    assert_eq!(params["listing"], wire_listing);
    core.receive(attachment, remote(watch, RpcErrorCode::ResourceExhausted))
        .unwrap();
    let current = core.watch_retry().unwrap();
    core.retry_watch(retry);
    assert_eq!(core.watch_retry(), Some(current));
    assert!(core.take_requests().unwrap().is_empty());

    core.open(&mut ids, path("other")).unwrap();
    assert!(core.watch_retry().is_none());
    core.retry_watch(current);
    let (close, params) = request(&mut core, rpc::CLOSE_LISTING);
    assert_eq!(params["listing"], wire_listing);
    core.receive(attachment, reply(close, true)).unwrap();
    let (_, params) = request(&mut core, rpc::LIST);
    assert_eq!(params["path"], serde_json::to_value(path("other")).unwrap());
    assert!(params["after"].is_null());
}

#[test]
fn a_listing_asks_every_page_before_watching_and_hands_over_the_whole_folder() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    let listing = core.open(&mut ids, path("folder")).unwrap();
    let (first, params) = request(&mut core, rpc::LIST);
    let wire_listing = params["listing"].as_u64().unwrap();
    core.receive(
        attachment,
        reply(first, named_page(wire_listing, 1, "a", false)),
    )
    .unwrap();
    assert!(core.take_page().is_none(), "half a folder is not shown");
    assert_eq!(core.state(), DirectoryState::Loading);
    // The next page goes out at once; no watch runs while the folder lists.
    let (second, params) = request(&mut core, rpc::LIST);
    assert_eq!(params["listing"], wire_listing);
    assert_eq!(params["after"], 1);
    core.receive(
        attachment,
        reply(second, named_page(wire_listing, 2, "b", true)),
    )
    .unwrap();
    assert_eq!(core.state(), DirectoryState::Ready { complete: true });
    let shown = core.take_page().unwrap();
    assert_eq!(shown.listing, listing);
    assert_eq!(shown.page.listing, wire_listing);
    assert_eq!(shown.page.page, 2);
    assert!(shown.page.complete);
    assert_eq!(
        shown
            .page
            .entries
            .iter()
            .map(|entry| &entry.name)
            .collect::<Vec<_>>(),
        [&path("a"), &path("b")]
    );
    let (watch, params) = request(&mut core, rpc::WATCH_LISTING);
    assert_eq!(params["listing"], wire_listing);
    core.receive(
        attachment,
        reply(watch, rpc::FileListingNotice { changed: true }),
    )
    .unwrap();
    assert_eq!(core.invalidated_listing(), Some(listing));
}

#[test]
fn a_large_folder_loads_the_next_group_only_after_the_displayed_receipt() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    let listing = core.open(&mut ids, path(".")).unwrap();
    let mut wire_listing = 0;
    for number in 1..=rpc::MAX_DIRECTORY_PAGES {
        let (id, params) = request(&mut core, rpc::LIST);
        wire_listing = params["listing"].as_u64().unwrap();
        core.receive(
            attachment,
            reply(
                id,
                named_page(wire_listing, number, &format!("entry-{number}"), false),
            ),
        )
        .unwrap();
    }
    assert!(
        core.take_requests().unwrap().is_empty(),
        "the next group waits for an explicit request"
    );
    assert_eq!(core.state(), DirectoryState::Ready { complete: false });
    let shown = core.take_page().unwrap().page;
    assert_eq!(shown.listing, wire_listing);
    assert_eq!(shown.page, rpc::MAX_DIRECTORY_PAGES);
    assert!(!shown.complete);
    assert_eq!(shown.entries.len(), rpc::MAX_DIRECTORY_PAGES as usize);
    assert!(!core.continue_after(listing, shown.page - 1));
    assert!(core.continue_after(listing, shown.page));
    assert!(
        !core.continue_after(listing, shown.page),
        "one continuation in flight"
    );
    let (id, params) = request(&mut core, rpc::LIST);
    assert_eq!(params["listing"], wire_listing);
    assert_eq!(params["after"], shown.page);
    let tail = shown.page + 1;
    core.receive(
        attachment,
        reply(id, named_page(wire_listing, tail, "tail.txt", true)),
    )
    .unwrap();
    let shown = core.take_page().unwrap().page;
    assert!(shown.complete);
    assert_eq!(shown.entries.len(), 1);
    assert_eq!(shown.entries[0].name, path("tail.txt"));
    assert!(!core.continue_after(listing, tail));
}

#[test]
fn directory_watches_retry_after_expiry_and_contention() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    core.open(&mut ids, path(".")).unwrap();
    let (first, params) = request(&mut core, rpc::LIST);
    let wire_listing = params["listing"].as_u64().unwrap();
    core.receive(attachment, reply(first, page(wire_listing, 1, true)))
        .unwrap();
    core.take_page().unwrap();
    let (expired, _) = request(&mut core, rpc::WATCH_LISTING);
    core.request_expired(attachment, expired).unwrap();
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0].message, Message::Cancel { id } if id == expired));
    let Message::Request {
        id: watch,
        ref method,
        ..
    } = effects[1].message
    else {
        panic!("watch retry expected");
    };
    assert_eq!(method, rpc::WATCH_LISTING);
    core.receive(
        attachment,
        reply(expired, rpc::FileListingNotice { changed: true }),
    )
    .unwrap();
    assert_eq!(core.invalidated_listing(), None);
    core.receive(attachment, remote(watch, RpcErrorCode::Conflict))
        .unwrap();
    assert_eq!(core.invalidated_listing(), None);
    let (watch, _) = request(&mut core, rpc::WATCH_LISTING);
    assert!(core.close());
    let effects = core.take_requests().unwrap();
    assert!(matches!(effects[0].message, Message::Cancel { id } if id == watch));
}

#[test]
fn a_contended_page_retries_and_a_stale_listing_invalidates() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    let listing = core.open(&mut ids, path(".")).unwrap();
    let (first, params) = request(&mut core, rpc::LIST);
    let wire_listing = params["listing"].as_u64().unwrap();
    core.receive(attachment, reply(first, page(wire_listing, 1, false)))
        .unwrap();
    let (next, params) = request(&mut core, rpc::LIST);
    core.receive(attachment, remote(next, RpcErrorCode::Conflict))
        .unwrap();
    let (retry, retried_params) = request(&mut core, rpc::LIST);
    assert_eq!(retried_params, params);
    core.receive(attachment, remote(retry, RpcErrorCode::Gone))
        .unwrap();
    assert_eq!(core.invalidated_listing(), Some(listing));
    assert!(core.take_failure().is_none());
    assert!(core.take_page().is_none());
    assert!(core.take_requests().unwrap().is_empty());
    assert!(core.close());
    let (close, _) = request(&mut core, rpc::CLOSE_LISTING);
    core.receive(attachment, reply(close, true)).unwrap();
    assert_eq!(core.state(), DirectoryState::Idle);
    assert_eq!(core.invalidated_listing(), None);
}

#[test]
fn closing_a_listing_mid_folder_cancels_its_page_and_ignores_late_replies() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.set_watch_enabled(true);
    core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    let wire_listing = params["listing"].as_u64().unwrap();
    core.receive(attachment, reply(id, page(wire_listing, 1, false)))
        .unwrap();
    let (next, _) = request(&mut core, rpc::LIST);
    assert!(core.close());
    let effects = core.take_requests().unwrap();
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0].message, Message::Cancel { id } if id == next));
    let Message::Request {
        id: close,
        ref method,
        ..
    } = effects[1].message
    else {
        panic!("listing close expected");
    };
    assert_eq!(method, rpc::CLOSE_LISTING);
    core.receive(attachment, reply(next, page(wire_listing, 2, true)))
        .unwrap();
    core.receive(attachment, reply(close, true)).unwrap();
    assert!(core.take_page().is_none());
    assert_eq!(core.invalidated_listing(), None);
    assert_eq!(core.state(), DirectoryState::Idle);
}
#[test]
fn a_listed_folder_is_handed_over_once_and_closes() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    assert_eq!(core.open(&mut ids, path(".")), Err(Issue::NotConnected));
    let attachment = core.attach().unwrap();
    let listing = core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    let wire = page(params["listing"].as_u64().unwrap(), 1, true);
    core.receive(attachment, reply(id, &wire)).unwrap();
    assert_eq!(core.state(), DirectoryState::Ready { complete: true });
    assert!(core.take_requests().unwrap().is_empty());
    let first = core.take_page().unwrap();
    assert_eq!(first.listing, listing);
    assert_eq!(first.path, path("."));
    assert_eq!(
        first.path.join_name(&first.page.entries[0].name),
        Some(FilePath::UnixBytes(b"name".to_vec()))
    );
    assert!(core.take_page().is_none());
    assert!(core.close());
    let (id, close) = request(&mut core, rpc::CLOSE_LISTING);
    assert_eq!(close["listing"], params["listing"]);
    core.receive(attachment, reply(id, false)).unwrap();
    assert_eq!(core.state(), DirectoryState::Idle);
}
#[test]
fn a_busy_runtime_delays_a_close_and_never_fails_the_connection() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let connection = core.attach().unwrap();
    let listing = core.open(&mut ids, path("project")).unwrap();
    let (listed, _) = request(&mut core, rpc::LIST);
    core.receive(connection, reply(listed, page(1, 1, true)))
        .unwrap();
    assert!(core.take_page().is_some_and(|page| page.listing == listing));
    core.close();
    for _ in 0..5 {
        let (close, _) = request(&mut core, rpc::CLOSE_LISTING);
        core.receive(connection, remote(close, RpcErrorCode::ResourceExhausted))
            .unwrap();
        assert!(core.take_requests().unwrap().is_empty());
        core.retry_watch(core.watch_retry().unwrap());
    }
    let (close, _) = request(&mut core, rpc::CLOSE_LISTING);
    core.receive(connection, reply(close, true)).unwrap();
    assert_eq!(core.state(), DirectoryState::Idle);
}

#[test]
fn rapid_navigation_cancels_old_requests_and_closes_their_ids_before_opening_latest_path() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.open(&mut ids, path("old")).unwrap();
    let (old, first) = request(&mut core, rpc::LIST);
    core.open(&mut ids, path("superseded")).unwrap();
    let latest = core.open(&mut ids, path("latest")).unwrap();
    let effects = core.take_requests().unwrap();
    assert!(matches!(effects[0].message,Message::Cancel {id} if id==old));
    let Message::Request {
        id: close,
        ref method,
        ref params,
    } = effects[1].message
    else {
        panic!("close missing")
    };
    assert_eq!(method, rpc::CLOSE_LISTING);
    assert_eq!(params["listing"], first["listing"]);
    core.receive(
        attachment,
        reply(old, page(first["listing"].as_u64().unwrap(), 1, false)),
    )
    .unwrap();
    assert!(core.take_page().is_none());
    assert!(core.take_requests().unwrap().is_empty());
    core.receive(attachment, reply(close, false)).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    assert_eq!(params["path"]["path"], "latest");
    core.receive(
        attachment,
        reply(id, page(params["listing"].as_u64().unwrap(), 1, true)),
    )
    .unwrap();
    assert_eq!(core.take_page().unwrap().listing, latest);
    core.open(&mut ids, path("never-sent")).unwrap();
    assert!(core.close());
    let (id, _) = request(&mut core, rpc::CLOSE_LISTING);
    core.receive(attachment, reply(id, true)).unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    assert_eq!(core.state(), DirectoryState::Idle);
}
#[test]
fn directory_retries_are_exact_bounded_and_remote_conflicts_require_explicit_refresh() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.open(&mut ids, path(".")).unwrap();
    let (first, params) = request(&mut core, rpc::LIST);
    core.request_expired(attachment, first).unwrap();
    let (second, retry) = request(&mut core, rpc::LIST);
    assert!(second > first);
    assert_eq!(params, retry);
    core.receive(
        attachment,
        reply(first, page(params["listing"].as_u64().unwrap(), 1, false)),
    )
    .unwrap();
    assert!(core.take_page().is_none());
    core.receive(
        attachment,
        Message::Response {
            id: second,
            reply: Reply::Error(RpcError {
                code: RpcErrorCode::Conflict,
                message: "directory changed".into(),
            }),
        },
    )
    .unwrap();
    assert!(matches!(
        core.take_failure().unwrap().reason,
        DirectoryFailureReason::Remote(_)
    ));
    let (close, _) = request(&mut core, rpc::CLOSE_LISTING);
    core.receive(attachment, reply(close, true)).unwrap();
    assert_eq!(core.state(), DirectoryState::Idle);
    assert!(core.take_requests().unwrap().is_empty());
    core.open(&mut ids, path(".")).unwrap();
    for attempt in 0..3 {
        let (id, _) = request(&mut core, rpc::LIST);
        let expired = core.request_expired(attachment, id);
        if attempt == 2 {
            assert_eq!(expired, Err(Issue::DeadlineExceeded));
        } else {
            expired.unwrap();
        }
    }
    assert!(matches!(
        core.take_failure().unwrap().reason,
        DirectoryFailureReason::Deadline
    ));
    core.connection_lost(attachment);
    let fresh = core.attach().unwrap();
    assert!(core.take_requests().unwrap().is_empty());
    core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    core.receive(
        fresh,
        reply(id, page(params["listing"].as_u64().unwrap(), 1, true)),
    )
    .unwrap();
    core.take_page();
    core.close();
    for attempt in 0..3 {
        let (id, _) = request(&mut core, rpc::CLOSE_LISTING);
        let expired = core.request_expired(fresh, id);
        if attempt == 2 {
            assert_eq!(expired, Err(Issue::DeadlineExceeded));
        } else {
            expired.unwrap();
        }
    }
}
#[test]
fn malformed_pages_and_stale_generations_cannot_restore_directory_views() {
    let mut core = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = core.attach().unwrap();
    core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    let mut invalid = page(params["listing"].as_u64().unwrap(), 2, false);
    assert_eq!(
        core.receive(attachment, reply(id, &invalid)),
        Err(Issue::MalformedReply)
    );
    assert!(core.take_page().is_none());
    core.connection_lost(attachment);
    assert!(core.take_failure().is_some());
    let fresh = core.attach().unwrap();
    core.receive(attachment, reply(id, page(1, 1, true)))
        .unwrap();
    assert!(core.take_page().is_none());
    assert!(core.take_requests().unwrap().is_empty());
    core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    invalid = page(params["listing"].as_u64().unwrap(), 1, true);
    invalid.entries[0].name = path("../private");
    assert_eq!(
        core.receive(fresh, reply(id, invalid)),
        Err(Issue::MalformedReply)
    );
    assert!(core.take_page().is_none());
    core.connection_lost(fresh);
    let fresh = core.attach().unwrap();
    core.open(&mut ids, path(".")).unwrap();
    let (id, params) = request(&mut core, rpc::LIST);
    core.receive(
        fresh,
        reply(id, page(params["listing"].as_u64().unwrap(), 1, false)),
    )
    .unwrap();
    core.connection_lost(fresh);
    assert!(core.take_page().is_none());
    assert!(matches!(
        core.take_failure().unwrap().reason,
        DirectoryFailureReason::Disconnected
    ));
}
