use cate_client::{DirectoryConnection, DirectoryListingIds};
use cate_protocol::{
    Message, Reply,
    file_rpc::{self, FileEntry, FileEntryKind, FileListPage, FilePath},
};

fn path(value: &str) -> FilePath {
    FilePath::Utf8(value.into())
}

fn request<'a>(message: &'a Message, method: &str) -> (u64, &'a serde_json::Value) {
    let Message::Request {
        id,
        method: actual,
        params,
    } = message
    else {
        panic!("expected a {method} request, got {message:?}");
    };
    assert_eq!(actual, method);
    (*id, params)
}

fn reply(id: u64, value: impl serde::Serialize) -> Message {
    Message::Response {
        id,
        reply: Reply::Ok(serde_json::to_value(value).unwrap()),
    }
}

fn listing(id: u64, filename: &str) -> FileListPage {
    FileListPage {
        listing: id,
        page: 1,
        entries: vec![FileEntry {
            name: path(filename),
            kind: FileEntryKind::File,
        }],
        complete: true,
    }
}

#[test]
fn explorer_root_replacement_retires_old_watch_and_shows_only_the_new_listing() {
    let mut directories = DirectoryConnection::default();
    let mut ids = DirectoryListingIds::default();
    let attachment = directories.attach().unwrap();
    directories.set_watch_enabled(true);
    let first = directories.open(&mut ids, path("checkout-one")).unwrap();
    let first_requests = directories.take_requests().unwrap();
    let (list, params) = request(&first_requests[0].message, file_rpc::LIST);
    assert_eq!(
        params["path"],
        serde_json::to_value(path("checkout-one")).unwrap()
    );
    let first_wire = params["listing"].as_u64().unwrap();
    directories
        .receive(attachment, reply(list, listing(first_wire, "first.ts")))
        .unwrap();
    assert_eq!(directories.take_page().unwrap().listing, first);
    let first_watch = directories.take_requests().unwrap();
    let (watch, params) = request(&first_watch[0].message, file_rpc::WATCH_LISTING);
    assert_eq!(params["listing"], first_wire);

    let second = directories.open(&mut ids, path("checkout-two")).unwrap();
    let transition = directories.take_requests().unwrap();
    assert_eq!(transition.len(), 2);
    assert_eq!(transition[0].message, Message::Cancel { id: watch });
    let (close, params) = request(&transition[1].message, file_rpc::CLOSE_LISTING);
    assert_eq!(params["listing"], first_wire);
    directories
        .receive(
            attachment,
            reply(watch, file_rpc::FileListingNotice { changed: true }),
        )
        .unwrap();
    assert_eq!(directories.invalidated_listing(), None);
    assert!(directories.take_page().is_none());
    directories.receive(attachment, reply(close, true)).unwrap();

    let second_requests = directories.take_requests().unwrap();
    let (list, params) = request(&second_requests[0].message, file_rpc::LIST);
    assert_eq!(
        params["path"],
        serde_json::to_value(path("checkout-two")).unwrap()
    );
    let second_wire = params["listing"].as_u64().unwrap();
    assert_ne!(second_wire, first_wire);
    directories
        .receive(attachment, reply(list, listing(second_wire, "second.ts")))
        .unwrap();
    let visible = directories.take_page().unwrap();
    assert_eq!(visible.listing, second);
    assert_eq!(visible.page.entries[0].name, path("second.ts"));
    let second_watch = directories.take_requests().unwrap();
    let (_, params) = request(&second_watch[0].message, file_rpc::WATCH_LISTING);
    assert_eq!(params["listing"], second_wire);
}
