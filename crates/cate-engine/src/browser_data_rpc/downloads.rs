use super::{
    BrowserData, BrowserDataService, DISK_CHECK, failure, now_millis, poll_latest, publish_latest,
    rpc_error,
};
use crate::{BulkPublication, BulkResourceError, BulkSession, RuntimeEndpoint};
use cate_foundation::{
    JsonStore, fill_random, open_unlinked_file, prepare_private_directory, sha256_hex,
    sha256_reader,
};
use cate_protocol::{
    BulkHandle, Reply, RpcError, RpcErrorCode, RpcMethod,
    browser_data_rpc::{self as rpc, BrowserDownload, DownloadSnapshot, DownloadUpload},
};
use rustix::fs::{Mode, OFlags, RenameFlags, open, openat, renameat_with};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::Mutex,
    time::{Instant, timeout},
};

const REMOVING: &str = ".removing";
pub(super) const WORKER_WAIT: Duration = Duration::from_millis(250);

struct Grant {
    request: DownloadUpload,
    handle: BulkHandle,
    id: String,
    upload: Option<BulkPublication>,
    receipt: Option<BrowserDownload>,
    installed: bool,
}

pub(super) struct DownloadSession {
    bulk: Option<Arc<BulkSession>>,
    grant: Arc<Mutex<Option<Grant>>>,
    read: Mutex<Option<BulkPublication>>,
}

impl DownloadSession {
    pub(super) fn new(bulk: Option<Arc<BulkSession>>) -> Self {
        Self {
            bulk,
            grant: Arc::default(),
            read: Mutex::default(),
        }
    }

    pub(super) async fn prepare(
        &self,
        service: &BrowserDataService,
        request: DownloadUpload,
    ) -> Reply {
        if !request.valid() {
            return failure(
                RpcErrorCode::InvalidRequest,
                "invalid browser download metadata",
            );
        }
        if request.length > rpc::MAX_DOWNLOAD_BYTES {
            return failure(
                RpcErrorCode::ResourceExhausted,
                "browser download exceeds byte limit",
            );
        }
        let Some(bulk) = &self.bulk else {
            return unavailable();
        };
        let Ok(mut grant) = self.grant.try_lock() else {
            return busy();
        };
        let publisher = bulk.publisher();
        if let Some(previous) = grant.as_ref()
            && request.upload <= previous.request.upload
        {
            if previous.request == request
                && (previous.receipt.is_some() || publisher.available(&previous.handle))
            {
                return encode::<rpc::PrepareDownload>(&previous.handle);
            }
            return failure(RpcErrorCode::Conflict, "download upload ID already used");
        }
        if let Some(lease) = &request.lease
            && let Err(error) = service.driven_page(lease).await
        {
            return Reply::Error(error);
        }
        let mut nonce = [0; 16];
        if fill_random(&mut nonce).is_err() {
            return storage_failure();
        }
        let Ok(capture) = publisher.capture() else {
            return unavailable();
        };
        // A valid newer request supersedes the previous upload. Release its
        // reservation before charging the replacement against the session budget.
        if let Some(previous) = grant.as_mut() {
            previous.upload = None;
        }
        let Ok(upload) = capture
            .reserve_file_upload(request.length, request.sha256)
            .await
        else {
            return unavailable();
        };
        let handle = upload.handle().clone();
        *grant = Some(Grant {
            request,
            handle: handle.clone(),
            id: nonce.iter().map(|byte| format!("{byte:02x}")).collect(),
            upload: Some(upload),
            receipt: None,
            installed: false,
        });
        encode::<rpc::PrepareDownload>(&handle)
    }

    pub(super) async fn commit(&self, data: &BrowserData, handle: BulkHandle) -> Reply {
        let Some(bulk) = &self.bulk else {
            return unavailable();
        };
        let Ok(mut grant) = self.grant.clone().try_lock_owned() else {
            return busy();
        };
        let Some(current) = grant.as_ref().filter(|current| current.handle == handle) else {
            return failure(
                RpcErrorCode::Gone,
                "download grant unavailable to this control owner",
            );
        };
        if let Some(receipt) = &current.receipt {
            return encode::<rpc::CommitDownload>(receipt);
        }
        let publisher = bulk.publisher();
        let uploaded = match publisher.uploaded_file(&handle) {
            Ok(uploaded) => uploaded,
            Err(BulkResourceError::Busy) => {
                return failure(RpcErrorCode::Conflict, "upload is not complete");
            }
            Err(_) => return failure(RpcErrorCode::Gone, "download grant expired or released"),
        };
        let Ok(mut worker) = timeout(WORKER_WAIT, data.download_worker.clone().lock_owned()).await
        else {
            return busy();
        };
        let Ok(capture) = publisher.capture() else {
            return unavailable();
        };
        let data = data.clone();
        match capture
            .process_uploaded_file(uploaded, move |file| {
                let current = grant.as_mut().expect("checked browser download grant");
                let result = persist(&data.endpoint, current, file);
                if let Ok(receipt) = &result {
                    current.receipt = Some(receipt.clone());
                    current.upload = None;
                }
                collection_changed(&data, &mut worker);
                result
            })
            .await
        {
            Ok(Ok(record)) => encode::<rpc::CommitDownload>(&record),
            Ok(Err(error)) => Reply::Error(error),
            Err(_) => unavailable(),
        }
    }

    pub(super) async fn open(&self, data: &BrowserData, id: &str) -> Reply {
        if !rpc::valid_download_id(id) {
            return failure(RpcErrorCode::InvalidRequest, "invalid browser download ID");
        }
        let Some(bulk) = &self.bulk else {
            return unavailable();
        };
        let Ok(mut read) = self.read.try_lock() else {
            return busy();
        };
        let Ok(worker) = timeout(WORKER_WAIT, data.download_worker.clone().lock_owned()).await
        else {
            return busy();
        };
        let Ok(capture) = bulk.publisher().capture() else {
            return unavailable();
        };
        let endpoint = data.endpoint.clone();
        let id = id.to_owned();
        match capture
            .publish_download_file(move || {
                let _worker = worker;
                let directory = downloads_directory(&endpoint).map_err(|_| storage_error())?;
                let record = read_record(&directory, &id)
                    .map_err(|_| storage_error())?
                    .ok_or_else(|| rpc_error(RpcErrorCode::Gone, "browser download not found"))?;
                let snapshot =
                    snapshot_payload(&directory, &record).map_err(|_| storage_error())?;
                Ok((snapshot, record.length, record.sha256))
            })
            .await
        {
            Ok(Ok(publication)) => {
                let reply = encode::<rpc::OpenDownload>(publication.handle());
                *read = Some(publication);
                reply
            }
            Ok(Err(error)) => Reply::Error(error),
            Err(_) => unavailable(),
        }
    }
}

pub(super) async fn list(data: &BrowserData) -> Reply {
    let Ok(worker) = timeout(WORKER_WAIT, data.download_worker.clone().lock_owned()).await else {
        return busy();
    };
    let endpoint = data.endpoint.clone();
    match tokio::task::spawn_blocking(move || {
        let _worker = worker;
        load_collection(&endpoint)
    })
    .await
    {
        Ok(Ok(records)) => encode::<rpc::Downloads>(&records),
        _ => storage_failure(),
    }
}

pub(super) async fn poll(data: &BrowserData, after: Option<String>) -> Reply {
    match poll_latest(
        data.download_updates.subscribe(),
        || refresh(data),
        |snapshot| after.as_ref() != Some(&snapshot.cursor),
    )
    .await
    {
        Ok(snapshot) => serde_json::to_value(snapshot.as_deref())
            .map(Reply::Ok)
            .unwrap_or_else(|_| storage_failure()),
        Err(error) => Reply::Error(error),
    }
}

async fn refresh(data: &BrowserData) -> Result<(), tokio::task::JoinError> {
    let Ok(mut worker) = data.download_worker.clone().try_lock_owned() else {
        return Ok(());
    };
    if worker.is_some_and(|last| last.elapsed() < DISK_CHECK) {
        return Ok(());
    }
    let data = data.clone();
    tokio::task::spawn_blocking(move || publish_collection(&data, &mut worker)).await
}

fn collection_changed(data: &BrowserData, checked: &mut Option<Instant>) {
    if data.download_updates.receiver_count() == 0 {
        *checked = None;
        data.download_updates
            .send_if_modified(|value| value.take().is_some());
    } else {
        publish_collection(data, checked);
    }
}

fn publish_collection(data: &BrowserData, checked: &mut Option<Instant>) {
    let result = load_collection(&data.endpoint)
        .and_then(|downloads| {
            let cursor = sha256_hex(&serde_json::to_vec(&downloads).map_err(io::Error::other)?);
            Ok(Arc::new(DownloadSnapshot { cursor, downloads }))
        })
        .map_err(|_| storage_error());
    publish_latest(&data.download_updates, result);
    *checked = Some(Instant::now());
}

fn load_collection(endpoint: &RuntimeEndpoint) -> io::Result<Vec<BrowserDownload>> {
    let directory = downloads_directory(endpoint)?;
    finish_removal(&directory, &File::open(&directory)?)?;
    let mut records = Vec::new();
    for id in download_ids(&directory)? {
        records.push(
            read_record(&directory, &id)?
                .ok_or_else(|| io::Error::other("download record missing"))?,
        );
    }
    records.sort_unstable_by(|left, right| {
        right
            .completed_at
            .cmp(&left.completed_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(records)
}

pub(super) async fn remove(data: &BrowserData, id: String) -> Reply {
    if !rpc::valid_download_id(&id) {
        return failure(RpcErrorCode::InvalidRequest, "invalid browser download ID");
    }
    let Ok(mut worker) = timeout(WORKER_WAIT, data.download_worker.clone().lock_owned()).await
    else {
        return busy();
    };
    let data = data.clone();
    match tokio::task::spawn_blocking(move || {
        let result = downloads_directory(&data.endpoint)
            .and_then(|directory| remove_package(&directory, &id));
        collection_changed(&data, &mut worker);
        result
    })
    .await
    {
        Ok(Ok(())) => encode::<rpc::RemoveDownload>(&()),
        _ => storage_failure(),
    }
}

fn remove_package(directory: &Path, id: &str) -> io::Result<()> {
    let parent = File::open(directory)?;
    finish_removal(directory, &parent)?;
    if read_record(directory, id)?.is_some() {
        // Remove the complete package from the visible collection in one step.
        renameat_with(&parent, id, &parent, REMOVING, RenameFlags::NOREPLACE)?;
        finish_removal(directory, &parent)?;
    }
    // An absent ID can also be a retry after an interrupted directory sync.
    sync_directories(directory, &parent)
}

fn finish_removal(directory: &Path, parent: &File) -> io::Result<()> {
    let removing = directory.join(REMOVING);
    match fs::symlink_metadata(&removing) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => {
            result?;
        }
    }
    prepare_private_directory(&removing)?;
    // Make the rename durable before deleting either part of the package.
    parent.sync_all()?;
    fs::remove_dir_all(removing)?;
    parent.sync_all()
}

fn sync_directories(directory: &Path, parent: &File) -> io::Result<()> {
    parent.sync_all()?;
    for ancestor in directory.ancestors().skip(1).take(2) {
        File::open(ancestor)?.sync_all()?;
    }
    Ok(())
}

fn downloads_directory(endpoint: &RuntimeEndpoint) -> io::Result<PathBuf> {
    let browser = endpoint.paths().directory().join("browser");
    prepare_private_directory(&browser)?;
    let directory = browser.join("downloads");
    prepare_private_directory(&directory)?;
    Ok(directory)
}

fn download_ids(directory: &Path) -> io::Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if rpc::valid_download_id(&name) {
            if ids.len() == rpc::MAX_DOWNLOADS {
                return Err(io::Error::other("too many browser download packages"));
            }
            ids.push(name);
        }
    }
    Ok(ids)
}

fn read_record(directory: &Path, id: &str) -> io::Result<Option<BrowserDownload>> {
    let package = directory.join(id);
    match fs::symlink_metadata(&package) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => {
            result?;
        }
    }
    prepare_private_directory(&package)?;
    let mut store = record_store(&package)?;
    match store.load_strict().map_err(io::Error::other)? {
        Some(record) if record.id == id => Ok(Some(record)),
        _ => Err(io::Error::other("invalid browser download record")),
    }
}

fn open_payload(directory: &Path, record: &BrowserDownload) -> io::Result<File> {
    let package = open(
        directory.join(&record.id),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let payload = File::from(openat(
        &package,
        "payload",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let metadata = payload.metadata()?;
    if !metadata.is_file() || metadata.len() != record.length {
        return Err(io::Error::other("invalid browser download payload file"));
    }
    Ok(payload)
}

fn verify_payload(reader: impl Read, record: &BrowserDownload) -> io::Result<()> {
    if sha256_reader(reader.take(record.length + 1))? != (record.length, record.sha256) {
        return Err(io::Error::other(
            "browser download payload does not match record",
        ));
    }
    Ok(())
}

fn snapshot_payload(directory: &Path, record: &BrowserDownload) -> io::Result<File> {
    let mut source = open_payload(directory, record)?.take(record.length + 1);
    let mut snapshot = open_unlinked_file(directory)?;
    io::copy(&mut source, &mut snapshot)?;
    snapshot.rewind()?;
    verify_payload(&mut snapshot, record)?;
    Ok(snapshot)
}

fn record_store(package: &Path) -> io::Result<JsonStore<BrowserDownload>> {
    JsonStore::new(
        &package.join("record.json"),
        16 * 1024,
        BrowserDownload::valid,
    )
    .map_err(io::Error::other)
}

fn persist(
    endpoint: &RuntimeEndpoint,
    grant: &mut Grant,
    source: &File,
) -> Result<BrowserDownload, RpcError> {
    let directory = downloads_directory(endpoint).map_err(|_| storage_error())?;
    let parent = File::open(&directory).map_err(|_| storage_error())?;
    finish_removal(&directory, &parent).map_err(|_| storage_error())?;
    let record =
        if let Some(record) = read_record(&directory, &grant.id).map_err(|_| storage_error())? {
            if record.url != grant.request.url
                || record.filename != grant.request.filename
                || record.length != grant.request.length
                || record.sha256 != grant.request.sha256
                || record.origin.as_ref() != grant.request.origin()
            {
                return Err(rpc_error(
                    RpcErrorCode::Conflict,
                    "browser download ID already in use",
                ));
            }
            verify_payload(
                open_payload(&directory, &record).map_err(|_| storage_error())?,
                &record,
            )
            .map_err(|_| storage_error())?;
            record
        } else {
            if grant.installed {
                return Err(rpc_error(
                    RpcErrorCode::Gone,
                    "browser download was removed",
                ));
            }
            if download_ids(&directory).map_err(|_| storage_error())?.len() == rpc::MAX_DOWNLOADS {
                return Err(rpc_error(
                    RpcErrorCode::ResourceExhausted,
                    "browser download store is full",
                ));
            }
            let record = BrowserDownload {
                id: grant.id.clone(),
                url: grant.request.url.clone(),
                filename: grant.request.filename.clone(),
                length: grant.request.length,
                sha256: grant.request.sha256,
                origin: grant.request.origin().cloned(),
                completed_at: now_millis().map_err(|_| storage_error())?,
            };
            write_package(&directory, &parent, &record, source).map_err(|_| storage_error())?;
            record
        };
    // Remember publication even if the sync fails, so a retry cannot restore
    // a package which another connection has since removed.
    grant.installed = true;
    sync_directories(&directory, &parent).map_err(|_| storage_error())?;
    Ok(record)
}

fn write_package(
    directory: &Path,
    parent: &File,
    record: &BrowserDownload,
    mut source: &File,
) -> io::Result<()> {
    // The workspace worker serializes package writes under the runtime lock.
    const STAGE: &str = ".staging";
    let staged = directory.join(STAGE);
    let builder = fs::DirBuilder::new().mode(0o700).create(&staged);
    match builder {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            prepare_private_directory(&staged)?;
            fs::remove_dir_all(&staged)?;
            fs::DirBuilder::new().mode(0o700).create(&staged)?;
        }
        result => result?,
    }
    let result = (|| {
        let mut payload = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(staged.join("payload"))?;
        source.rewind()?;
        io::copy(&mut source.take(record.length + 1), &mut payload)?;
        payload.rewind()?;
        verify_payload(&mut payload, record)?;
        payload.sync_all()?;
        let mut store = record_store(&staged)?;
        store.load_strict().map_err(io::Error::other)?;
        store.save(record).map_err(io::Error::other)?;
        File::open(&staged)?.sync_all()?;
        renameat_with(parent, STAGE, parent, &record.id, RenameFlags::NOREPLACE)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(staged);
    }
    result
}

fn encode<M: RpcMethod>(value: &M::Output) -> Reply {
    M::reply(value).unwrap_or_else(|_| storage_failure())
}

fn busy() -> Reply {
    failure(
        RpcErrorCode::Conflict,
        "browser download operation already pending",
    )
}

fn unavailable() -> Reply {
    failure(
        RpcErrorCode::ResourceExhausted,
        "browser download transfer unavailable",
    )
}

fn storage_failure() -> Reply {
    Reply::Error(storage_error())
}

fn storage_error() -> RpcError {
    rpc_error(RpcErrorCode::Internal, "browser download storage failed")
}
