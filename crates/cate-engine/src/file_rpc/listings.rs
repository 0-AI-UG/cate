use super::{error, order, output, read_error};
use crate::text_buffers::RelocationSource;
use crate::workspace::{DirectoryEvents, FileOwner};
use cate_foundation::{DirectoryEntryKind, DirectoryListing, DirectoryObservation, sha256_reader};
use cate_protocol::{Message, Reply, RpcErrorCode, file_rpc as rpc};
use cate_transport::{Frame, encode};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::File,
    io::{self, Read, Seek},
    os::unix::ffi::OsStringExt,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::watch;

/// One extra cursor lets Files refresh cached rows without closing a live listing.
const MAX_LISTINGS: usize = rpc::MAX_FILE_VIEWS + 1;
/// Closed listing IDs fenced exactly; older ones fall below the floor.
const MAX_FENCED_LISTINGS: usize = 2 * MAX_LISTINGS;

/// The connection's directory listings: up to `MAX_LISTINGS` live at once,
/// each with its own cursor, cached page, observed entries and watch.
pub(super) struct Listings {
    open: AtomicBool,
    registry: Mutex<Registry>,
}
#[derive(Default)]
struct Registry {
    listings: BTreeMap<u64, Arc<Listing>>,
    fenced: BTreeSet<u64>,
    floor: u64,
}
struct Listing {
    open: AtomicBool,
    state: Mutex<State>,
    retired: watch::Sender<()>,
}
#[derive(Default)]
struct State {
    cursor: Option<DirectoryListing>,
    last: Option<(rpc::FileListRequest, rpc::FileListPage)>,
    /// Observations for the current group (at most `MAX_DIRECTORY_PAGES` pages).
    observed_entries: BTreeMap<rpc::FilePath, (DirectoryEntryKind, (u64, u64))>,
    watch: Option<ListingWatch>,
}
struct ListingWatch {
    observation: DirectoryObservation,
    registration: Option<Arc<DirectoryEvents>>,
    changed: bool,
}
pub(super) struct WatchSignals {
    pub events: Option<watch::Receiver<bool>>,
    pub retired: watch::Receiver<()>,
}
impl Registry {
    /// A closed ID never reopens, even when its queued start runs later.
    fn fence(&mut self, listing: u64) {
        self.fenced.insert(listing);
        if self.fenced.len() > MAX_FENCED_LISTINGS
            && let Some(oldest) = self.fenced.pop_first()
        {
            self.floor = self.floor.max(oldest);
        }
    }
    fn is_fenced(&self, listing: u64) -> bool {
        listing <= self.floor || self.fenced.contains(&listing)
    }
}
impl Listing {
    fn new() -> Self {
        Self {
            open: AtomicBool::new(true),
            state: Mutex::new(State::default()),
            retired: watch::channel(()).0,
        }
    }
    fn retire(&self) {
        self.open.store(false, Ordering::Release);
        self.retired.send_replace(());
    }
    fn page_state(&self, observed: rpc::FileSourcePage) -> Result<MutexGuard<'_, State>, Reply> {
        let state = self
            .state
            .lock()
            .map_err(|_| error(RpcErrorCode::Internal, "directory listing unavailable"))?;
        if !self.open.load(Ordering::Acquire) {
            return Err(error(RpcErrorCode::Gone, "directory listing retired"));
        }
        let Some((_, page)) = &state.last else {
            return Err(error(RpcErrorCode::Gone, "directory listing retired"));
        };
        if page.page != observed.page {
            return Err(error(RpcErrorCode::Conflict, "directory page changed"));
        }
        Ok(state)
    }

    fn observed_state(&self, source: rpc::FileSourcePage) -> Result<MutexGuard<'_, State>, Reply> {
        let state = self.page_state(source)?;
        if !state.watch.as_ref().is_some_and(|watch| !watch.changed) {
            return Err(error(
                RpcErrorCode::Conflict,
                "source directory listing changed",
            ));
        }
        Ok(state)
    }

    fn watched_state(&self) -> Result<MutexGuard<'_, State>, Reply> {
        let state = self
            .state
            .try_lock()
            .map_err(|_| error(RpcErrorCode::Conflict, "directory listing is busy"))?;
        if !self.open.load(Ordering::Acquire) || state.watch.is_none() {
            return Err(error(RpcErrorCode::Gone, "directory listing retired"));
        }
        Ok(state)
    }
}
impl Listings {
    pub(super) fn new() -> Self {
        Self {
            open: AtomicBool::new(true),
            registry: Mutex::new(Registry::default()),
        }
    }
    pub(super) fn close(&self) {
        self.open.store(false, Ordering::Release);
        let listings = match self.registry.lock() {
            Ok(mut registry) => std::mem::take(&mut registry.listings),
            Err(_) => return,
        };
        for listing in listings.into_values() {
            listing.retire();
        }
    }
    fn registry(&self) -> Result<MutexGuard<'_, Registry>, Reply> {
        let registry = self
            .registry
            .lock()
            .map_err(|_| error(RpcErrorCode::Internal, "directory listing unavailable"))?;
        if !self.open.load(Ordering::Acquire) {
            return Err(error(RpcErrorCode::Gone, "directory listing closed"));
        }
        Ok(registry)
    }
    fn listing(&self, listing: u64) -> Result<Arc<Listing>, Reply> {
        self.registry()?
            .listings
            .get(&listing)
            .cloned()
            .ok_or_else(|| error(RpcErrorCode::Gone, "directory listing retired"))
    }

    pub(super) fn import_destination_identity(
        &self,
        parent: &rpc::FilePath,
        observed: rpc::FileSourcePage,
    ) -> Result<(u64, u64), Reply> {
        let listing = self.listing(observed.listing)?;
        let state = listing.page_state(observed)?;
        let (request, _) = state.last.as_ref().expect("checked observed page");
        if &request.path == parent {
            // Remaining uploads in a batch can use this page after an import
            // changes its contents. Publication verifies the native identity.
            return Ok(state
                .watch
                .as_ref()
                .expect("listed directory")
                .observation
                .identity());
        }
        state
            .observed_entries
            .iter()
            .find_map(|(name, (kind, identity))| {
                (*kind == DirectoryEntryKind::Directory
                    && request.path.join_name(name).as_ref() == Some(parent))
                .then_some(*identity)
            })
            .ok_or_else(|| {
                error(
                    RpcErrorCode::Conflict,
                    "destination directory is not on the observed page",
                )
            })
    }

    /// The observed file or directory, or with `symlink` also a symlink (a
    /// removal unlinks the link itself).
    pub(super) fn relocation_source(
        &self,
        parent: &rpc::FilePath,
        name: &rpc::FilePath,
        observed: rpc::FileSourcePage,
        symlink: bool,
    ) -> Result<RelocationSource, Reply> {
        let listing = self.listing(observed.listing)?;
        let state = listing.observed_state(observed)?;
        let (request, _) = state.last.as_ref().expect("checked observed page");
        if &request.path == parent
            && let Some((kind, identity)) = state.observed_entries.get(name)
            && match kind {
                DirectoryEntryKind::File | DirectoryEntryKind::Directory => true,
                DirectoryEntryKind::Symlink => symlink,
                DirectoryEntryKind::Other => false,
            }
        {
            Ok(RelocationSource {
                directory: state
                    .watch
                    .as_ref()
                    .expect("checked observed watch")
                    .observation
                    .clone(),
                identity: *identity,
            })
        } else {
            Err(error(
                RpcErrorCode::Conflict,
                "source is not on the observed page",
            ))
        }
    }

    pub(super) fn capture_observed(
        &self,
        owner: &FileOwner,
        path: &rpc::FilePath,
        source: rpc::FileSourcePage,
        max_bytes: usize,
    ) -> Result<(File, u64, [u8; 32]), Reply> {
        let listing = self.listing(source.listing)?;
        let (name, identity, observation) = {
            let state = listing.observed_state(source)?;
            let (request, _) = state.last.as_ref().expect("checked observed page");
            let Some((rpc::FilePath::UnixBytes(name), (_, identity))) =
                state.observed_entries.iter().find(|(name, (kind, _))| {
                    *kind == DirectoryEntryKind::File
                        && request.path.join_name(name).as_ref() == Some(path)
                })
            else {
                return Err(error(
                    RpcErrorCode::Conflict,
                    "file is not on the observed page",
                ));
            };
            (
                OsString::from_vec(name.clone()),
                *identity,
                state
                    .watch
                    .as_ref()
                    .expect("checked observed watch")
                    .observation
                    .clone(),
            )
        };
        let mut file = owner.capture_file().map_err(read_error)?;
        let length = observation
            .copy_listed(&name, identity, max_bytes, &mut file)
            .map_err(read_error)?;
        file.rewind().map_err(read_error)?;
        let (hashed_length, digest) =
            sha256_reader((&file).take(length + 1)).map_err(read_error)?;
        if hashed_length != length {
            return Err(error(RpcErrorCode::Internal, "file capture size changed"));
        }
        drop(listing.observed_state(source)?);
        Ok((file, length, digest))
    }

    /// All native iteration and cache publication happen in the same bounded
    /// worker. Canceling a waiter cannot lose an already-advanced page.
    pub(super) fn list(&self, owner: &FileOwner, request: rpc::FileListRequest) -> Reply {
        let listing = {
            let mut registry = match self.registry() {
                Ok(registry) => registry,
                Err(failure) => return failure,
            };
            if let Some(listing) = registry.listings.get(&request.listing) {
                listing.clone()
            } else if registry.is_fenced(request.listing) {
                return error(RpcErrorCode::Gone, "directory listing retired");
            } else if registry.listings.len() >= MAX_LISTINGS {
                return error(
                    RpcErrorCode::ResourceExhausted,
                    "too many open directory listings",
                );
            } else {
                // Reserved while its first page runs; a failed start
                // consumes no ID.
                let listing = Arc::new(Listing::new());
                registry.listings.insert(request.listing, listing.clone());
                listing
            }
        };
        let (reply, abandoned) = Self::list_page(&listing, owner, request.clone());
        if abandoned {
            self.abandon_start(request.listing, &listing);
        }
        reply
    }

    /// Drops the reservation of a start that produced no page.
    fn abandon_start(&self, id: u64, listing: &Arc<Listing>) {
        let Ok(mut registry) = self.registry.lock() else {
            return;
        };
        if registry
            .listings
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, listing))
            && listing
                .state
                .try_lock()
                .is_ok_and(|state| state.last.is_none())
        {
            registry.listings.remove(&id);
        }
    }

    /// The page for `request` and whether a start left its listing unused.
    fn list_page(
        listing: &Listing,
        owner: &FileOwner,
        request: rpc::FileListRequest,
    ) -> (Reply, bool) {
        let Ok(mut state) = listing.state.try_lock() else {
            return (
                error(RpcErrorCode::Conflict, "directory listing is busy"),
                false,
            );
        };
        if !listing.open.load(Ordering::Acquire) {
            return (error(RpcErrorCode::Gone, "directory listing closed"), false);
        }
        let starting = state.last.is_none();
        if !starting && state.watch.as_ref().is_some_and(|watch| watch.changed) {
            return (
                error(RpcErrorCode::Gone, "directory listing invalidated"),
                false,
            );
        }
        if let Some((previous, page)) = &state.last
            && previous == &request
        {
            return (output::<rpc::List>(page), false);
        }
        let page_number;
        let mut candidate = None;
        let cursor = if starting {
            if request.after.is_some() {
                return (
                    error(
                        RpcErrorCode::Conflict,
                        "directory listing must start without a cursor",
                    ),
                    true,
                );
            }
            candidate = Some(match owner.list(request.path.clone()) {
                Ok(cursor) => cursor.in_order(order::TREE),
                Err(failure) => return (read_error(failure), true),
            });
            page_number = 1;
            candidate.as_mut().expect("opened candidate")
        } else {
            let Some((previous, page)) = &state.last else {
                return (
                    error(RpcErrorCode::Gone, "directory listing retired"),
                    false,
                );
            };
            if previous.path != request.path || request.after != Some(page.page) || page.complete {
                return (
                    error(
                        RpcErrorCode::Conflict,
                        "directory listing cursor does not match",
                    ),
                    false,
                );
            }
            page_number = match page.page.checked_add(1) {
                Some(page) => page,
                None => {
                    return (
                        error(
                            RpcErrorCode::ResourceExhausted,
                            "directory page IDs exhausted",
                        ),
                        false,
                    );
                }
            };
            let Some(cursor) = &mut state.cursor else {
                return (
                    error(RpcErrorCode::Gone, "directory listing invalidated"),
                    false,
                );
            };
            cursor
        };
        let mut observed_entries = BTreeMap::new();
        let page = match cursor.next_page(rpc::MAX_DIRECTORY_ENTRIES, rpc::MAX_DIRECTORY_NAME_UNITS)
        {
            Ok(page) => rpc::FileListPage {
                listing: request.listing,
                page: page_number,
                complete: page.complete,
                entries: page
                    .entries
                    .into_iter()
                    .map(|entry| {
                        let name = rpc::FilePath::UnixBytes(entry.name.into_vec());
                        if let Some(identity) = entry.identity {
                            observed_entries.insert(name.clone(), (entry.kind, identity));
                        }
                        rpc::FileEntry {
                            name,
                            kind: match entry.kind {
                                DirectoryEntryKind::File => rpc::FileEntryKind::File,
                                DirectoryEntryKind::Directory => rpc::FileEntryKind::Directory,
                                DirectoryEntryKind::Symlink => rpc::FileEntryKind::Symlink,
                                DirectoryEntryKind::Other => rpc::FileEntryKind::Other,
                            },
                        }
                    })
                    .collect(),
            },
            Err(failure) => {
                if !starting {
                    state.cursor = None;
                }
                return (read_error(failure), starting);
            }
        };
        if !listing.open.load(Ordering::Acquire) {
            *state = State::default();
            return (error(RpcErrorCode::Gone, "directory listing closed"), false);
        }
        let reply = output::<rpc::List>(&page);
        if !page.valid()
            || encode(&Frame::Control(Message::Response {
                id: u64::MAX,
                reply: reply.clone(),
            }))
            .is_err()
        {
            if !starting {
                state.cursor = None;
            }
            return (
                error(
                    RpcErrorCode::ResourceExhausted,
                    "directory page exceeds response bounds",
                ),
                starting,
            );
        }
        if starting {
            state.watch = candidate.as_ref().map(|listing| ListingWatch {
                observation: listing.observation(),
                registration: None,
                changed: false,
            });
            state.cursor = candidate;
        }
        if page.complete {
            state.cursor = None;
        }
        if (page.page - 1).is_multiple_of(rpc::MAX_DIRECTORY_PAGES) {
            state.observed_entries.clear();
        }
        state.last = Some((request, page));
        state.observed_entries.extend(observed_entries);
        (reply, false)
    }
    pub(super) fn close_listing(&self, request: rpc::FileListingId) -> Reply {
        let removed = {
            let mut registry = match self.registry() {
                Ok(registry) => registry,
                Err(failure) => return failure,
            };
            // Fence queued workers as well as the currently visible cursor.
            // A false result still retires this ID before delayed work starts.
            registry.fence(request.listing);
            registry.listings.remove(&request.listing)
        };
        let owned = removed.is_some_and(|listing| {
            listing.retire();
            // The close runs on the file worker. Wait for an in-flight watch
            // probe or registration so cleanup retires the listing.
            let Ok(mut state) = listing.state.lock() else {
                return false;
            };
            let owned = state.last.is_some();
            *state = State::default();
            owned
        });
        output::<rpc::CloseListing>(&owned)
    }

    pub(super) fn watch_signals(
        &self,
        request: rpc::FileListingId,
        open_registration: impl FnOnce(rpc::FilePath) -> Option<Arc<DirectoryEvents>>,
    ) -> Result<WatchSignals, Reply> {
        let listing = self.listing(request.listing)?;
        let mut state = listing.watched_state()?;
        let path = state
            .last
            .as_ref()
            .expect("watch requires a page")
            .0
            .path
            .clone();
        let watch = state.watch.as_mut().expect("checked live watch");
        let events = if watch.changed {
            None
        } else {
            if watch
                .registration
                .as_ref()
                .is_none_or(|events| !events.usable())
            {
                watch.registration = open_registration(path);
            }
            watch.registration.as_ref().map(|events| events.subscribe())
        };
        Ok(WatchSignals {
            events,
            retired: listing.retired.subscribe(),
        })
    }

    pub(super) fn probe_watch(&self, request: rpc::FileListingId) -> Result<bool, Reply> {
        let listing = self.listing(request.listing)?;
        let mut state = listing.watched_state()?;
        let watch = state.watch.as_mut().expect("checked live watch");
        if watch.changed {
            return Ok(true);
        }
        let changed = match watch.observation.unchanged() {
            Ok(unchanged) => !unchanged,
            Err(failure)
                if matches!(
                    failure.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                true
            }
            Err(failure) => {
                *state = State::default();
                listing.retire();
                return Err(read_error(failure));
            }
        };
        if changed {
            watch.changed = true;
            watch.registration = None;
            state.cursor = None;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{
        fs,
        path::Path,
        sync::{Arc, Condvar},
    };

    mod phase2_watch_pool;

    struct OpenGate(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for OpenGate {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }
    }

    #[tokio::test]
    async fn directory_watch_recovers_native_registration_on_the_same_listing() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        let folder = root.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = FileOwner::open(
            Arc::new(config.acquire_local_endpoint().unwrap()),
            crate::TextBufferOptions::default(),
        )
        .await
        .unwrap();
        let state = Listings::new();
        let listing = rpc::FileListingId { listing: 1 };
        let path = rpc::FilePath::Utf8("folder".into());
        assert!(matches!(
            state.list(
                &owner,
                rpc::FileListRequest {
                    listing: listing.listing,
                    path: path.clone(),
                    after: None,
                },
            ),
            Reply::Ok(_)
        ));

        let fallback = state
            .watch_signals(listing, |requested| {
                assert_eq!(requested, path);
                None
            })
            .unwrap();
        assert!(fallback.events.is_none());
        assert!(!state.probe_watch(listing).unwrap());

        let registration = owner.directory_events(path.clone()).unwrap();
        let mut old_events = state
            .watch_signals(listing, |_| Some(registration.clone()))
            .unwrap()
            .events
            .expect("the same listing should regain native registration");
        assert!(
            state
                .watch_signals(listing, |_| panic!(
                    "the native registration must be reused"
                ))
                .unwrap()
                .events
                .is_some()
        );

        // The backend may lose events without moving the directory or
        // invalidating the listing. Other consumers still own the old watch.
        registration.simulate_lost_events();
        old_events.changed().await.unwrap();
        assert!(!*old_events.borrow());
        assert!(!state.probe_watch(listing).unwrap());
        let mut events = state
            .watch_signals(listing, |requested| {
                assert_eq!(requested, path);
                let replacement = owner.directory_events(requested).unwrap();
                assert!(!Arc::ptr_eq(&replacement, &registration));
                Some(replacement)
            })
            .unwrap()
            .events
            .expect("the same listing should replace the retired native registration");
        assert!(*events.borrow());

        fs::write(folder.join("created"), []).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), events.changed())
            .await
            .expect("native directory event deadline")
            .expect("native registration retired unexpectedly");
        assert!(state.probe_watch(listing).unwrap());
    }

    #[tokio::test]
    async fn closing_directory_owners_fences_late_hints_and_releases_independent_registrations() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        for name in ["docs", "docs-neighbor"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("docs/existing"), b"initial contents").unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = FileOwner::open(
            Arc::new(config.acquire_local_endpoint().unwrap()),
            crate::TextBufferOptions::default(),
        )
        .await
        .unwrap();
        let id = rpc::FileListingId { listing: 1 };
        let attach = |name: &str| {
            let state = Listings::new();
            let path = rpc::FilePath::Utf8(name.into());
            assert!(matches!(
                state.list(
                    &owner,
                    rpc::FileListRequest {
                        listing: id.listing,
                        path: path.clone(),
                        after: None,
                    }
                ),
                Reply::Ok(_)
            ));
            let registration = owner.directory_events(path).unwrap();
            let signals = state
                .watch_signals(id, |_| Some(registration.clone()))
                .unwrap();
            (state, registration, signals)
        };
        let (left, left_registration, mut left_signals) = attach("docs");
        let (right, right_registration, mut right_signals) = attach("docs-neighbor");
        assert!(!Arc::ptr_eq(&left_registration, &right_registration));
        let left_events = left_signals.events.as_mut().unwrap();
        let right_events = right_signals.events.as_mut().unwrap();

        fs::write(
            root.join("docs/existing"),
            b"updated content with no new entry",
        )
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), left_events.changed())
            .await
            .expect("a content write reaches the native watcher")
            .unwrap();
        assert!(!left.probe_watch(id).unwrap());
        assert!(!right.probe_watch(id).unwrap());

        fs::write(root.join("docs/new"), b"new entry").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), left_events.changed())
            .await
            .expect("the real watcher sees its child")
            .unwrap();
        assert!(!right_events.has_changed().unwrap());
        assert!(left.probe_watch(id).unwrap());
        assert!(!right.probe_watch(id).unwrap());

        left.close();
        right.close();
        // A retired listing signals, or drops its sender once released.
        assert!(left_signals.retired.has_changed().unwrap_or(true));
        assert!(right_signals.retired.has_changed().unwrap_or(true));
        left_registration.simulate_lost_events();
        right_registration.simulate_lost_events();
        assert!(
            matches!(left.probe_watch(id), Err(Reply::Error(error)) if error.code == RpcErrorCode::Gone)
        );
        assert!(
            matches!(right.probe_watch(id), Err(Reply::Error(error)) if error.code == RpcErrorCode::Gone)
        );
        let left_released = Arc::downgrade(&left_registration);
        let right_released = Arc::downgrade(&right_registration);
        drop((left, right, left_registration, right_registration));
        assert!(left_released.upgrade().is_none());
        assert!(right_released.upgrade().is_none());
        assert!(left_events.has_changed().is_err());
        assert!(right_events.has_changed().is_err());
    }

    #[test]
    fn closing_a_queued_listing_id_prevents_late_native_work_from_reopening_it() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p"); fs::create_dir(&root).unwrap();
            let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let owner = FileOwner::open(Arc::new(config.acquire_local_endpoint().unwrap()), crate::TextBufferOptions::default()).await.unwrap();
            let state = Listings::new();
            assert_eq!(state.close_listing(rpc::FileListingId { listing: 1 }), Reply::Ok(serde_json::json!(false)));
            let reply = state.list(&owner, rpc::FileListRequest { listing: 1, path: rpc::FilePath::Utf8(".".into()), after: None });
            assert!(matches!(reply, Reply::Error(ref failure) if failure.code == RpcErrorCode::Gone), "retired work reopened a cursor: {reply:?}");
        });
    }
    #[test]
    fn canceled_waiter_can_recover_the_page_committed_by_actual_native_work() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    // This fixture verifies page ownership, not device admission.
                    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    fs::create_dir(&root).unwrap();
                    for index in 0..300 {
                        fs::write(root.join(format!("entry-{index:03}")), []).unwrap();
                    }
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let owner = FileOwner::open(
                        Arc::new(config.acquire_local_endpoint().unwrap()),
                        crate::TextBufferOptions::default(),
                    )
                    .await
                    .unwrap();
                    let state = Arc::new(Listings::new());
                    let request = rpc::FileListRequest {
                        listing: 1,
                        path: rpc::FilePath::Utf8(".".into()),
                        after: None,
                    };
                    let gate = Arc::new((Mutex::new(false), Condvar::new()));
                    let unblock = OpenGate(gate.clone());
                    let (entered, observed) = tokio::sync::oneshot::channel();
                    let (done, finished) = tokio::sync::oneshot::channel();
                    let worker_state = state.clone();
                    let worker_owner = owner.clone();
                    let first = request.clone();
                    let waiter = tokio::spawn(async move {
                        tokio::task::spawn_blocking(move || {
                            let reply = worker_state.list(&worker_owner, first);
                            entered.send(reply.clone()).unwrap();
                            let mut open = gate.0.lock().unwrap();
                            while !*open {
                                open = gate.1.wait(open).unwrap();
                            }
                            done.send(()).unwrap();
                            reply
                        })
                        .await
                        .unwrap()
                    });
                    let committed = observed.await.unwrap();
                    waiter.abort();
                    assert!(waiter.await.unwrap_err().is_cancelled());
                    assert_eq!(state.list(&owner, request.clone()), committed);
                    let Reply::Ok(value) = committed else {
                        panic!("first page failed")
                    };
                    let page: rpc::FileListPage = serde_json::from_value(value).unwrap();
                    assert!(!page.complete);
                    let reply = state.list(
                        &owner,
                        rpc::FileListRequest {
                            after: Some(page.page),
                            ..request.clone()
                        },
                    );
                    let Reply::Ok(value) = reply else {
                        panic!("continuation failed")
                    };
                    let page: rpc::FileListPage = serde_json::from_value(value).unwrap();
                    assert_eq!(page.page, 2);
                    assert_eq!(page.entries.len(), rpc::MAX_DIRECTORY_ENTRIES);
                    drop(unblock);
                    finished.await.unwrap();
                    assert_eq!(
                        state.close_listing(rpc::FileListingId { listing: 1 }),
                        Reply::Ok(serde_json::json!(true))
                    );
                })
                .await
                .expect("directory cache cancellation deadline");
            });
    }

    #[tokio::test]
    async fn listings_stay_live_side_by_side_until_each_is_closed() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        for name in ["left", "right"] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join("entry"), []).unwrap();
        }
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = FileOwner::open(
            Arc::new(config.acquire_local_endpoint().unwrap()),
            crate::TextBufferOptions::default(),
        )
        .await
        .unwrap();
        let state = Listings::new();
        let open = |listing: u64, path: &str| {
            state.list(
                &owner,
                rpc::FileListRequest {
                    listing,
                    path: rpc::FilePath::Utf8(path.into()),
                    after: None,
                },
            )
        };
        assert!(matches!(open(2, "right"), Reply::Ok(_)));
        // A lower ID that never started still opens beside the newer one.
        assert!(matches!(open(1, "left"), Reply::Ok(_)));
        let page = |listing| rpc::FileSourcePage { listing, page: 1 };
        let entry = rpc::FilePath::UnixBytes(b"entry".to_vec());
        for (listing, parent) in [(1, "left"), (2, "right")] {
            assert!(
                state
                    .relocation_source(
                        &rpc::FilePath::Utf8(parent.into()),
                        &entry,
                        page(listing),
                        false
                    )
                    .is_ok(),
                "listing {listing} lost its observed page"
            );
        }
        assert_eq!(
            state.close_listing(rpc::FileListingId { listing: 1 }),
            Reply::Ok(serde_json::json!(true))
        );
        assert!(
            matches!(open(1, "left"), Reply::Error(ref failure) if failure.code == RpcErrorCode::Gone)
        );
        assert!(
            state
                .relocation_source(&rpc::FilePath::Utf8("right".into()), &entry, page(2), false)
                .is_ok(),
            "closing one listing retired another"
        );
        for listing in 3..=MAX_LISTINGS as u64 + 1 {
            assert!(matches!(open(listing, "left"), Reply::Ok(_)));
        }
        assert!(matches!(
            open(MAX_LISTINGS as u64 + 2, "left"),
            Reply::Error(ref failure) if failure.code == RpcErrorCode::ResourceExhausted
        ));
    }

    #[tokio::test]
    async fn a_large_listing_serves_its_tail_and_retires_the_previous_groups_observations() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let limit = rpc::MAX_DIRECTORY_PAGES as usize * rpc::MAX_DIRECTORY_ENTRIES;
        for index in 0..=limit {
            fs::write(root.join(format!("entry-{index:05}")), []).unwrap();
        }
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = FileOwner::open(
            Arc::new(config.acquire_local_endpoint().unwrap()),
            crate::TextBufferOptions::default(),
        )
        .await
        .unwrap();
        let state = Listings::new();
        let list = |after| {
            let reply = state.list(
                &owner,
                rpc::FileListRequest {
                    listing: 1,
                    path: rpc::FilePath::Utf8(".".into()),
                    after,
                },
            );
            match reply {
                Reply::Ok(value) => Ok(serde_json::from_value::<rpc::FileListPage>(value).unwrap()),
                Reply::Error(failure) => Err(failure.code),
            }
        };
        let first = list(None).unwrap();
        let early = first.entries[0].name.clone();
        let mut last = first;
        while !last.complete && last.page < rpc::MAX_DIRECTORY_PAGES {
            last = list(Some(last.page)).unwrap();
        }
        assert_eq!(last.page, rpc::MAX_DIRECTORY_PAGES);
        assert!(!last.complete, "one entry lies in the next group");
        let root_path = rpc::FilePath::Utf8(".".into());
        let observed = |page| rpc::FileSourcePage { listing: 1, page };
        // The final receipt vouches for both the early row and a late row.
        let late = &last.entries.last().unwrap().name;
        for name in [&early, late] {
            assert!(
                state
                    .relocation_source(&root_path, name, observed(last.page), false)
                    .is_ok()
            );
        }
        assert!(matches!(
            state.relocation_source(&root_path, &early, observed(1), false),
            Err(Reply::Error(ref failure)) if failure.code == RpcErrorCode::Conflict
        ));
        let tail = list(Some(last.page)).unwrap();
        assert_eq!(tail.page, last.page + 1);
        assert!(tail.complete);
        assert_eq!(tail.entries.len(), 1);
        assert!(
            state
                .relocation_source(
                    &root_path,
                    &tail.entries[0].name,
                    observed(tail.page),
                    false
                )
                .is_ok()
        );
        assert!(
            state
                .relocation_source(&root_path, &early, observed(tail.page), false)
                .is_err()
        );
    }
}
