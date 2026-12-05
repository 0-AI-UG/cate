use super::*;
use cate_protocol::RpcMethod;
use std::{os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};
use tokio::time::timeout;

const NATIVE_DEADLINE: Duration = Duration::from_secs(5);

async fn fixture(folders: &[&str]) -> (TestRun, PathBuf, Arc<FileOwner>) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    for folder in folders {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    let owner = FileOwner::open(
        Arc::new(config.acquire_local_endpoint().unwrap()),
        crate::TextBufferOptions::default(),
    )
    .await
    .unwrap();
    (fixture, config.runtime.workspace().to_owned(), owner)
}

fn id(listing: u64) -> rpc::FileListingId {
    rpc::FileListingId { listing }
}

fn path(relative: &str) -> rpc::FilePath {
    rpc::FilePath::Utf8(relative.into())
}

fn list(owner: &FileOwner, state: &Listings, listing: u64, directory: &str) -> rpc::FileListPage {
    let reply = state.list(
        owner,
        rpc::FileListRequest {
            listing,
            path: path(directory),
            after: None,
        },
    );
    let Reply::Ok(value) = reply else {
        panic!("could not open {directory}: {reply:?}");
    };
    let page = rpc::List::decode_output(value).unwrap();
    assert!(page.complete);
    page
}

fn register(
    owner: &FileOwner,
    state: &Listings,
    listing: u64,
    directory: &str,
) -> (Arc<DirectoryEvents>, WatchSignals) {
    let requested = path(directory);
    let registration = owner
        .directory_events(requested.clone())
        .expect("register a real kernel watch");
    let signals = state
        .watch_signals(id(listing), |observed| {
            assert_eq!(observed, requested);
            Some(registration.clone())
        })
        .unwrap();
    assert!(signals.events.is_some());
    (registration, signals)
}

async fn native_change(signals: &mut WatchSignals) {
    let events = signals.events.as_mut().expect("kernel signal receiver");
    timeout(NATIVE_DEADLINE, events.changed())
        .await
        .expect("private directory produced no native hint")
        .unwrap();
    assert!(*events.borrow_and_update());
}

fn names(page: &rpc::FileListPage) -> Vec<rpc::FilePath> {
    page.entries
        .iter()
        .map(|entry| entry.name.clone())
        .collect()
}

fn native(name: &str) -> rpc::FilePath {
    rpc::FilePath::UnixBytes(name.as_bytes().to_vec())
}

#[tokio::test]
async fn a_root_only_native_hint_revalidates_the_listing_without_a_child_event() {
    let (_fixture, root, owner) = fixture(&["watched"]).await;
    let watched = root.join("watched");
    let child = watched.join("existing");
    fs::write(&child, b"steady child").unwrap();
    let state = Listings::new();
    let before = list(&owner, &state, 1, "watched");
    let (_registration, mut signals) = register(&owner, &state, 1, "watched");
    let permission = fs::metadata(&watched).unwrap().permissions().mode();
    fs::set_permissions(&watched, fs::Permissions::from_mode(permission ^ 0o020)).unwrap();
    native_change(&mut signals).await;
    assert!(state.probe_watch(id(1)).unwrap());
    state.close_listing(id(1));
    assert!(signals.retired.has_changed().unwrap_or(true));
    let fresh = list(&owner, &state, 2, "watched");
    assert_eq!(fresh.entries, before.entries);
    assert_eq!(fs::read(child).unwrap(), b"steady child");
}

#[tokio::test]
#[ignore = "gap: watch-pool-recursive-root-sharing"]
async fn a_nested_subscription_reuses_the_covering_root_watch() {
    let (_fixture, root, owner) = fixture(&["src"]).await;
    let outer = Listings::new();
    let nested = Listings::new();
    list(&owner, &outer, 1, ".");
    list(&owner, &nested, 1, "src");
    let (outer_registration, _) = register(&owner, &outer, 1, ".");
    let (nested_registration, mut nested_signals) = register(&owner, &nested, 1, "src");
    fs::write(root.join("src/a.ts"), b"new child").unwrap();
    native_change(&mut nested_signals).await;
    assert!(nested.probe_watch(id(1)).unwrap());
    let outer_revalidated = outer.probe_watch(id(1)).unwrap();
    assert!(
        Arc::ptr_eq(&outer_registration, &nested_registration),
        "one legacy covering registration must serve both prefixes. The exact nested change invalidated the parent listing: {outer_revalidated}"
    );
}

#[tokio::test]
async fn backend_loss_retires_the_old_signal_and_both_owners_rearm_with_the_same_new_watch() {
    let (_fixture, root, owner) = fixture(&["watched"]).await;
    let first = Listings::new();
    let second = Listings::new();
    list(&owner, &first, 1, "watched");
    list(&owner, &second, 1, "watched");
    let (old, mut first_old) = register(&owner, &first, 1, "watched");
    let (same, mut second_old) = register(&owner, &second, 1, "watched");
    assert!(Arc::ptr_eq(&old, &same));
    drop(same);
    old.simulate_lost_events();
    let first_old = first_old.events.as_mut().unwrap();
    let second_old = second_old.events.as_mut().unwrap();
    for receiver in [&mut *first_old, &mut *second_old] {
        timeout(NATIVE_DEADLINE, receiver.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(!*receiver.borrow_and_update());
    }
    assert!(!old.usable());
    assert!(!first.probe_watch(id(1)).unwrap());
    assert!(!second.probe_watch(id(1)).unwrap());

    let (new, mut first_new) = register(&owner, &first, 1, "watched");
    let (also_new, mut second_new) = register(&owner, &second, 1, "watched");
    assert!(Arc::ptr_eq(&new, &also_new));
    assert!(!Arc::ptr_eq(&old, &new));
    fs::write(root.join("watched/fresh"), b"arrived after rearm").unwrap();
    native_change(&mut first_new).await;
    native_change(&mut second_new).await;
    assert!(!first_old.has_changed().unwrap());
    assert!(!second_old.has_changed().unwrap());
    assert!(first.probe_watch(id(1)).unwrap());
    assert!(second.probe_watch(id(1)).unwrap());
    for state in [&first, &second] {
        assert_eq!(names(&list(&owner, state, 2, "watched")), [native("fresh")]);
    }
    let retired = Arc::downgrade(&old);
    drop(old);
    assert!(retired.upgrade().is_none());
    assert!(
        timeout(NATIVE_DEADLINE, first_old.changed())
            .await
            .unwrap()
            .is_err()
    );
    assert!(
        timeout(NATIVE_DEADLINE, second_old.changed())
            .await
            .unwrap()
            .is_err()
    );
}

#[tokio::test]
async fn events_from_a_similarly_named_sibling_leave_the_watched_listing_current() {
    let (_fixture, root, owner) = fixture(&["docs", "docs-neighbor"]).await;
    let docs = Listings::new();
    let neighbor = Listings::new();
    let before = list(&owner, &docs, 1, "docs");
    list(&owner, &neighbor, 1, "docs-neighbor");
    let (_docs_registration, mut docs_signals) = register(&owner, &docs, 1, "docs");
    let (_neighbor_registration, mut neighbor_signals) =
        register(&owner, &neighbor, 1, "docs-neighbor");

    fs::write(root.join("docs-neighbor/new"), b"sibling child").unwrap();
    native_change(&mut neighbor_signals).await;
    assert!(neighbor.probe_watch(id(1)).unwrap());
    assert!(!docs_signals.events.as_ref().unwrap().has_changed().unwrap());
    assert!(!docs.probe_watch(id(1)).unwrap());
    assert_eq!(list(&owner, &docs, 1, "docs"), before);

    fs::write(root.join("docs/new"), b"watched child").unwrap();
    native_change(&mut docs_signals).await;
    assert!(docs.probe_watch(id(1)).unwrap());
    assert_eq!(names(&list(&owner, &docs, 2, "docs")), [native("new")]);
}

#[tokio::test]
async fn refreshing_to_another_directory_fences_the_superseded_registration() {
    let (_fixture, root, owner) = fixture(&["old", "new"]).await;
    let state = Listings::new();
    list(&owner, &state, 1, "old");
    let (_old, mut old_signals) = register(&owner, &state, 1, "old");
    state.close_listing(id(1));
    list(&owner, &state, 2, "new");
    let (_new, mut new_signals) = register(&owner, &state, 2, "new");
    assert!(old_signals.retired.has_changed().unwrap_or(true));
    fs::write(root.join("old/stale.ts"), b"late private hint").unwrap();
    native_change(&mut old_signals).await;
    assert!(
        matches!(state.probe_watch(id(1)), Err(Reply::Error(error)) if error.code == RpcErrorCode::Gone)
    );
    assert!(!state.probe_watch(id(2)).unwrap());

    fs::write(root.join("new/fresh.ts"), b"current hint").unwrap();
    native_change(&mut new_signals).await;
    assert!(state.probe_watch(id(2)).unwrap());
    assert_eq!(names(&list(&owner, &state, 3, "new")), [native("fresh.ts")]);
}

#[tokio::test]
async fn direct_dotfiles_invalidate_the_root_while_nested_changes_reach_exact_watch_owners() {
    let (_fixture, root, owner) = fixture(&[".hidden", "node_modules", ".git"]).await;
    let outer = Listings::new();
    list(&owner, &outer, 1, ".");
    let (_registration, mut outer_signals) = register(&owner, &outer, 1, ".");
    for folder in [".hidden", "node_modules", ".git"] {
        let nested = Listings::new();
        list(&owner, &nested, 1, folder);
        let (_registration, mut signals) = register(&owner, &nested, 1, folder);
        fs::write(root.join(folder).join("changed"), b"an exact nested child").unwrap();
        native_change(&mut signals).await;
        assert!(nested.probe_watch(id(1)).unwrap());
        assert!(!outer.probe_watch(id(1)).unwrap());
        assert_eq!(
            names(&list(&owner, &nested, 2, folder)),
            [native("changed")]
        );
    }
    fs::write(root.join(".env"), b"direct hidden file").unwrap();
    native_change(&mut outer_signals).await;
    assert!(outer.probe_watch(id(1)).unwrap());
    let next = names(&list(&owner, &outer, 2, "."));
    assert_eq!(next.len(), 4);
    for entry in [".env", ".hidden", "node_modules", ".git"] {
        assert!(next.contains(&native(entry)), "root omitted {entry}");
    }
}
