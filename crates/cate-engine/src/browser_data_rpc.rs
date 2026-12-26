use crate::{BulkSession, RuntimeEndpoint};
use cate_foundation::{JsonStore, StoreError, prepare_private_directory, sha256_hex};
use cate_protocol::{
    ClientFeature, Reply, RpcError, RpcErrorCode, RpcMethod,
    browser_data_rpc::{self as rpc, BookmarkSnapshot, BrowserBookmark},
};
use cate_transport::RpcRequest;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    future::Future,
    io,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, MissedTickBehavior, interval, timeout},
};
mod downloads;
mod history;
mod page_drivers;
mod page_operations;
mod uploads;
pub(crate) use page_drivers::{LeasedPageTitle, PageTitleAccess};
pub(crate) use page_operations::PageOperationRouter;

// Leave room for the reply envelope. Pretty-printed disk records are larger
// than the corresponding compact wire representation.
const MAX_STORE_BYTES: usize = cate_protocol::MAX_CONTROL_BYTES / 2;
const DISK_CHECK: Duration = Duration::from_secs(1);
const POLL_WINDOW: Duration = Duration::from_secs(25);

type Latest<T> = Option<Result<T, RpcError>>;

#[derive(Default)]
struct RefreshTimes {
    bookmarks: Option<Instant>,
    history: Option<Instant>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    bookmarks: Vec<BrowserBookmark>,
}
impl Stored {
    fn valid(&self) -> bool {
        rpc::valid_bookmarks(&self.bookmarks)
    }
}

#[derive(Clone)]
pub(crate) struct BrowserData {
    endpoint: Arc<RuntimeEndpoint>,
    document: crate::DocumentHandle,
    drivers: Arc<Mutex<page_drivers::PageDrivers>>,
    operations: PageOperationRouter,
    worker: Arc<Mutex<RefreshTimes>>,
    updates: watch::Sender<Latest<Arc<BookmarkSnapshot>>>,
    history_updates: watch::Sender<Latest<String>>,
    download_worker: Arc<Mutex<Option<Instant>>>,
    download_updates: watch::Sender<Latest<Arc<rpc::DownloadSnapshot>>>,
}
impl BrowserData {
    pub(crate) fn new(endpoint: Arc<RuntimeEndpoint>, document: crate::DocumentHandle) -> Self {
        Self {
            endpoint,
            document,
            drivers: Arc::default(),
            operations: PageOperationRouter::default(),
            worker: Arc::default(),
            updates: watch::channel(None).0,
            history_updates: watch::channel(None).0,
            download_worker: Arc::default(),
            download_updates: watch::channel(None).0,
        }
    }

    pub(crate) fn service(
        &self,
        bulk: Option<Arc<BulkSession>>,
        client: Option<&crate::LocalClient>,
    ) -> BrowserDataService {
        let driver_owner = client
            .filter(|client| client.features().contains(&ClientFeature::PageDriver))
            .map(|_| Arc::new(()));
        if let (Some(owner), Some(false)) = (&driver_owner, client.map(|c| c.host_local())) {
            self.operations.drives_from_away(owner);
        }
        BrowserDataService {
            data: self.clone(),
            driver_owner,
            polling: Mutex::new(()),
            history_polling: Mutex::new(()),
            download_polling: Mutex::new(()),
            downloads: downloads::DownloadSession::new(bulk.clone()),
            uploads: uploads::UploadSession::new(bulk),
        }
    }

    /// The route `cate browser` page operations take to driving clients.
    pub(crate) fn page_operations(&self) -> PageOperationRouter {
        self.operations.clone()
    }

    pub(crate) async fn drain(&self) {
        // Called after the server joins its request handlers. A canceled
        // request can still own native work until this lock becomes available.
        let _worker = self.worker.lock().await;
        let _downloads = self.download_worker.lock().await;
    }

    async fn refresh(&self) -> Result<(), tokio::task::JoinError> {
        let Ok(mut worker) = self.worker.clone().try_lock_owned() else {
            return Ok(());
        };
        if worker
            .bookmarks
            .is_some_and(|last| last.elapsed() < DISK_CHECK)
        {
            return Ok(());
        }
        let endpoint = self.endpoint.clone();
        let updates = self.updates.clone();
        tokio::task::spawn_blocking(move || {
            let result = load(&endpoint).map(|(_, _, state)| state);
            publish(&updates, result);
            worker.bookmarks = Some(Instant::now());
        })
        .await
    }

    async fn poll(&self, after: Option<String>) -> Reply {
        match poll_latest(
            self.updates.subscribe(),
            || self.refresh(),
            |snapshot| after.as_ref() != Some(&snapshot.cursor),
        )
        .await
        {
            Ok(snapshot) => encode_poll(snapshot.as_deref()),
            Err(error) => Reply::Error(error),
        }
    }
}

async fn poll_latest<
    T: Clone + Send + Sync,
    Refresh: Future<Output = Result<(), tokio::task::JoinError>> + Send,
>(
    mut updates: watch::Receiver<Latest<T>>,
    refresh: impl Fn() -> Refresh + Send,
    changed_since: impl Fn(&T) -> bool + Send,
) -> Result<Option<T>, RpcError> {
    let mut checks = interval(DISK_CHECK);
    checks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    match timeout(POLL_WINDOW, async {
        loop {
            tokio::select! {
                _ = checks.tick() => {
                    if refresh().await.is_err() {
                        return Err(rpc_error(RpcErrorCode::Internal, "browser data worker failed"));
                    }
                }
                changed = updates.changed() => {
                    if changed.is_err() {
                        return Err(rpc_error(RpcErrorCode::Gone, "browser data stopped"));
                    }
                }
            }
            match updates.borrow_and_update().clone() {
                Some(Ok(value)) if changed_since(&value) => return Ok(Some(value)),
                Some(Err(error)) => return Err(error),
                _ => {}
            }
        }
    })
    .await
    {
        Ok(result) => result,
        Err(_) if updates.borrow().is_none() => Err(rpc_error(
            RpcErrorCode::DeadlineExceeded,
            "browser data snapshot deadline",
        )),
        Err(_) => Ok(None),
    }
}

pub(crate) struct BrowserDataService {
    data: BrowserData,
    driver_owner: Option<Arc<()>>,
    polling: Mutex<()>,
    history_polling: Mutex<()>,
    download_polling: Mutex<()>,
    downloads: downloads::DownloadSession,
    uploads: uploads::UploadSession,
}
impl BrowserDataService {
    pub(crate) async fn call(&self, request: RpcRequest) -> Reply {
        let call = match rpc::Call::decode(request.method, request.params) {
            Ok(call) => call,
            Err(error) => return Reply::Error(error),
        };
        let call = match call {
            rpc::Call::ClaimPage(target) => {
                return encode_result::<rpc::ClaimPage>(self.claim_page(target).await);
            }
            rpc::Call::ReleasePage(lease) => {
                return encode_result::<rpc::ReleasePage>(self.release_page(&lease).await);
            }
            rpc::Call::ReportPageTitle(report) => {
                return encode_result::<rpc::ReportPageTitle>(self.report_page_title(report).await);
            }
            rpc::Call::NextPageOperation(pages) => {
                let result = match &self.driver_owner {
                    Some(owner) => self.data.operations.next(owner, pages).await,
                    None => Err(no_page_driving()),
                };
                return encode_result::<rpc::NextPageOperation>(result);
            }
            rpc::Call::ReportPageOperation(report) => {
                let result = match &self.driver_owner {
                    Some(owner) => self.data.operations.report(owner, report),
                    None => Err(no_page_driving()),
                };
                return encode_result::<rpc::ReportPageOperation>(result);
            }
            rpc::Call::ReportPageResult(report) => {
                let result = match &self.driver_owner {
                    Some(owner) => self.data.operations.report_result(owner, report),
                    None => Err(no_page_driving()),
                };
                return encode_result::<rpc::ReportPageResult>(result);
            }
            rpc::Call::PrepareDownload(request) => {
                return self.downloads.prepare(self, request).await;
            }
            rpc::Call::CommitDownload(handle) => {
                return self.downloads.commit(&self.data, handle).await;
            }
            rpc::Call::Downloads(()) => return downloads::list(&self.data).await,
            rpc::Call::PollDownloads(poll) => {
                if poll
                    .after
                    .as_deref()
                    .is_some_and(|cursor| !rpc::valid_browser_data_cursor(cursor))
                {
                    return failure(RpcErrorCode::InvalidRequest, "invalid download cursor");
                }
                let Ok(_poll) = timeout(downloads::WORKER_WAIT, self.download_polling.lock()).await
                else {
                    return failure(RpcErrorCode::Conflict, "another download poll is pending");
                };
                return downloads::poll(&self.data, poll.after).await;
            }
            rpc::Call::PrepareFileUpload(request) => {
                return self.uploads.prepare(&self.data, request).await;
            }
            rpc::Call::OpenDownload(target) => {
                return self.downloads.open(&self.data, &target.id).await;
            }
            rpc::Call::RemoveDownload(target) => {
                return downloads::remove(&self.data, target.id).await;
            }
            bookmarks => bookmarks,
        };
        let valid = match &call {
            rpc::Call::Bookmarks(()) => true,
            rpc::Call::AddBookmark(draft) => draft.valid(),
            rpc::Call::RemoveBookmark(target) => target.valid(),
            rpc::Call::PollBookmarks(poll) => {
                if poll
                    .after
                    .as_ref()
                    .is_some_and(|cursor| !rpc::valid_browser_data_cursor(cursor))
                {
                    return failure(RpcErrorCode::InvalidRequest, "invalid bookmark cursor");
                }
                let Ok(_polling) = self.polling.try_lock() else {
                    return failure(RpcErrorCode::Conflict, "another bookmark poll is pending");
                };
                return self.data.poll(poll.after.clone()).await;
            }
            _ => unreachable!("download RPC dispatched separately"),
        };
        if !valid {
            return failure(RpcErrorCode::InvalidRequest, "invalid browser bookmark");
        }
        let Ok(mut worker) = self.data.worker.clone().try_lock_owned() else {
            return failure(RpcErrorCode::ResourceExhausted, "browser data worker busy");
        };
        let endpoint = self.data.endpoint.clone();
        let updates = self.data.updates.clone();
        match tokio::task::spawn_blocking(move || {
            let (reply, state) = bookmarks(&endpoint, call)?;
            publish(&updates, Ok(state));
            worker.bookmarks = Some(Instant::now());
            Ok(reply)
        })
        .await
        {
            Ok(Ok(reply)) => reply,
            Ok(Err(error)) => Reply::Error(storage_error(error)),
            Err(_) => failure(RpcErrorCode::Internal, "browser bookmark storage failed"),
        }
    }
}

fn encode_result<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    match result {
        Ok(value) => M::reply(&value)
            .unwrap_or_else(|_| failure(RpcErrorCode::Internal, "browser reply encoding failed")),
        Err(error) => Reply::Error(error),
    }
}

fn load(endpoint: &RuntimeEndpoint) -> Result<(PathBuf, JsonStore<Stored>, Stored), StoreError> {
    load_browser_store(endpoint, "bookmarks.json", MAX_STORE_BYTES, Stored::valid)
}

fn load_browser_store<T: Default + Serialize + DeserializeOwned>(
    endpoint: &RuntimeEndpoint,
    filename: &str,
    max_bytes: usize,
    valid: fn(&T) -> bool,
) -> Result<(PathBuf, JsonStore<T>, T), StoreError> {
    let directory = endpoint.paths().directory().join("browser");
    prepare_private_directory(&directory)?;
    let mut store = JsonStore::new(&directory.join(filename), max_bytes, valid)?;
    let state = store.load_strict()?.unwrap_or_default();
    Ok((directory, store, state))
}

fn bookmarks(endpoint: &RuntimeEndpoint, call: rpc::Call) -> Result<(Reply, Stored), StoreError> {
    let (directory, store, mut state) = load(endpoint)?;
    let changed = match call {
        rpc::Call::Bookmarks(()) => {
            let reply = rpc::Bookmarks::reply(&state.bookmarks).map_err(io::Error::other)?;
            return Ok((reply, state));
        }
        rpc::Call::AddBookmark(draft) => {
            if state.bookmarks.iter().any(|entry| entry.url == draft.url) {
                false
            } else {
                state.bookmarks.insert(
                    0,
                    BrowserBookmark {
                        url: draft.url,
                        title: draft.title,
                        added_at: now_millis()?,
                    },
                );
                true
            }
        }
        rpc::Call::RemoveBookmark(target) => {
            let before = state.bookmarks.len();
            state.bookmarks.retain(|entry| entry.url != target.url);
            before != state.bookmarks.len()
        }
        _ => unreachable!("non-bookmark mutation dispatched separately"),
    };
    save_browser_change(endpoint, directory, store, &state, changed)?;
    Ok((Reply::Ok(serde_json::Value::Null), state))
}

fn now_millis() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis()
        .try_into()
        .map_err(io::Error::other)
}

fn save_browser_change<T: Serialize + DeserializeOwned>(
    endpoint: &RuntimeEndpoint,
    directory: PathBuf,
    mut store: JsonStore<T>,
    state: &T,
    changed: bool,
) -> Result<(), StoreError> {
    if changed {
        store.save(state)?;
    } else {
        // A retry can observe a previous save whose directory sync failed.
        File::open(&directory)?.sync_all()?;
    }
    // The browser directory can have been created by this or an earlier read.
    File::open(endpoint.paths().directory())?.sync_all()?;
    Ok(())
}

fn publish(
    updates: &watch::Sender<Latest<Arc<BookmarkSnapshot>>>,
    state: Result<Stored, StoreError>,
) {
    let latest = match state {
        Ok(state) => {
            if updates.borrow().as_ref().is_some_and(
                |value| matches!(value, Ok(snapshot) if snapshot.bookmarks == state.bookmarks),
            ) {
                return;
            }
            serde_json::to_vec(&state.bookmarks)
                .map(|bytes| {
                    Arc::new(BookmarkSnapshot {
                        cursor: sha256_hex(&bytes),
                        bookmarks: state.bookmarks,
                    })
                })
                .map_err(|error| storage_error(io::Error::other(error).into()))
        }
        Err(error) => Err(storage_error(error)),
    };
    publish_latest(updates, latest);
}

fn publish_latest<T: PartialEq>(updates: &watch::Sender<Latest<T>>, latest: Result<T, RpcError>) {
    updates.send_if_modified(|current| {
        if current.as_ref() == Some(&latest) {
            return false;
        }
        *current = Some(latest);
        true
    });
}

fn encode_poll(snapshot: Option<impl Serialize>) -> Reply {
    serde_json::to_value(snapshot)
        .map(Reply::Ok)
        .unwrap_or_else(|_| failure(RpcErrorCode::Internal, "could not encode bookmark poll"))
}

fn storage_error(error: StoreError) -> RpcError {
    let (code, message) = match error {
        StoreError::Conflict => (
            RpcErrorCode::Conflict,
            "browser bookmarks changed during update",
        ),
        StoreError::TooLarge => (
            RpcErrorCode::ResourceExhausted,
            "browser bookmark storage limit",
        ),
        _ => (RpcErrorCode::Internal, "browser bookmark storage failed"),
    };
    RpcError {
        code,
        message: message.into(),
    }
}

fn failure(code: RpcErrorCode, message: &str) -> Reply {
    Reply::Error(rpc_error(code, message))
}

impl Drop for BrowserDataService {
    fn drop(&mut self) {
        if let Some(owner) = &self.driver_owner {
            self.data.operations.retire(owner);
        }
    }
}

fn no_page_driving() -> RpcError {
    rpc_error(
        RpcErrorCode::Unauthorized,
        "client does not declare browser page driving",
    )
}

fn rpc_error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}
