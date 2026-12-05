#![cfg(unix)]
use cate_engine::{EngineConfig, PanelDocumentGuard};
use cate_protocol::{
    BulkHandle, ClientDeclaration, Message, Reply, RpcErrorCode, RpcMethod, VersionInfo,
    file_rpc::{self as rpc, FilePath, FileReadRequest},
};
use cate_test_support::TestRun;
use cate_transport::{
    BulkChannel, BulkTransferLimits, Frame, FrameReader, FrameWriter, NegotiatedConnection,
    connect_local,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    future::{Future, pending},
    io,
    os::unix::fs::{MetadataExt, symlink},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    time::{Instant, timeout},
};

#[path = "files/legacy_desktop_files.rs"]
mod legacy_desktop_files;
#[path = "files/legacy_editor_session.rs"]
mod legacy_editor_session;
#[path = "files/legacy_file_serving.rs"]
mod legacy_file_serving;
#[path = "files/legacy_repository.rs"]
mod legacy_repository;
#[path = "files/legacy_skill_metadata.rs"]
mod legacy_skill_metadata;
#[path = "files/phase2_file_ops.rs"]
mod phase2_file_ops;
#[path = "files/phase2_path_scope.rs"]
mod phase2_path_scope;
#[path = "files/phase2_search_modes.rs"]
mod phase2_search_modes;
#[path = "files/phase2_workspace_files_owner.rs"]
mod phase2_workspace_files_owner;

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), test)
                .await
                .expect("native file RPC fixture deadline");
        });
}
fn config() -> (TestRun, EngineConfig) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().join("p");
    fs::create_dir(&root).unwrap();
    let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
    (fixture, config)
}
fn declaration(key: u8) -> ClientDeclaration {
    ClientDeclaration {
        public_key: vec![key],
        name: format!("file-fixture-{key}"),
        features: vec![],
    }
}
async fn start(config: &EngineConfig) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let runtime = config
        .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
        .await
        .unwrap();
    serve(runtime)
}

fn serve(runtime: cate_engine::LocalRuntime) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        runtime
            .serve(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    (stop, task)
}
struct Peer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}
impl Peer {
    async fn open(config: &EngineConfig, key: Option<u8>, incompatible: bool) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let mut version = VersionInfo::default();
        if incompatible {
            version.compatibility -= 1;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let connection = match key {
            Some(key) => {
                NegotiatedConnection::connect_client(stream, version, declaration(key), deadline)
                    .await
            }
            None => NegotiatedConnection::connect(stream, version, deadline).await,
        }
        .unwrap();
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 0,
        }
    }
    async fn send<M: RpcMethod>(&mut self, request: &M::Params) -> u64 {
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(M::request(self.next, request).unwrap()))
            .unwrap();
        self.write.flush().await.unwrap();
        self.next
    }
    async fn receive(&mut self) -> (u64, Reply) {
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.read.next_frame().await.unwrap()
        else {
            panic!("missing file RPC reply")
        };
        (id, reply)
    }
    /// One RPC. A disk watcher can hold the native text worker between
    /// calls; the owner refuses with "text owner busy" before admitting any
    /// work, so the call is retried, like the desktop editor session does.
    async fn call<M: RpcMethod>(&mut self, request: &M::Params) -> Reply {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let sent = self.send::<M>(request).await;
            let (id, reply) = self.receive().await;
            assert_eq!(id, sent);
            match reply {
                Reply::Error(ref error) if text_owner_busy(error) => {
                    assert!(Instant::now() < deadline, "text owner remained busy");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                reply => return reply,
            }
        }
    }
    async fn read_file(&mut self, request: &FileReadRequest) -> BulkHandle {
        let reply = self.call::<rpc::Read>(request).await;
        let Reply::Ok(value) = reply else {
            panic!("file read rejected: {reply:?}")
        };
        rpc::Read::decode_output(value).unwrap()
    }
    async fn release(&mut self, handle: &BulkHandle) -> bool {
        let Reply::Ok(value) = self.call::<rpc::Release>(handle).await else {
            panic!("file release rejected")
        };
        rpc::Release::decode_output(value).unwrap()
    }
}
fn request(read: u64, path: &str, max_bytes: u32) -> FileReadRequest {
    FileReadRequest {
        read,
        path: FilePath::Utf8(path.into()),
        max_bytes,
        observed: None,
    }
}
fn text_owner_busy(error: &cate_protocol::RpcError) -> bool {
    error.code == RpcErrorCode::Conflict && error.message == "text owner busy"
}

/// Submits an editor command and waits for its result, resubmitting while
/// the text owner is busy (see `Peer::call`).
async fn editor_result(
    session: &mut cate_desktop::LocalDocumentSession,
    submit: impl Fn(&mut cate_desktop::LocalDocumentSession),
) -> cate_client::EditorResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        submit(session);
        let result = loop {
            if let Some(result) = session.take_editor_result(cate_desktop::FilesView::new(1)) {
                break result;
            }
            session.step().await.unwrap();
        };
        match &result.outcome {
            Err(cate_client::EditorFailure::Remote(error)) if text_owner_busy(error) => {
                assert!(Instant::now() < deadline, "text owner remained busy");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            _ => return result,
        }
    }
}
fn rejected(reply: Reply, code: RpcErrorCode) {
    assert!(
        matches!(reply, Reply::Error(ref error) if error.code == code),
        "unexpected reply: {reply:?}"
    );
}
async fn ok<M: RpcMethod>(peer: &mut Peer, input: &M::Params) -> M::Output {
    let reply = peer.call::<M>(input).await;
    let Reply::Ok(value) = reply else {
        panic!("text RPC refused: {reply:?}")
    };
    M::decode_output(value).unwrap()
}
async fn resource(
    config: &EngineConfig,
    key: u8,
    handle: BulkHandle,
) -> NegotiatedConnection<UnixStream> {
    NegotiatedConnection::connect_bulk(
        connect_local(&config.runtime.socket()).await.unwrap(),
        VersionInfo::default(),
        declaration(key),
        handle,
        Instant::now() + Duration::from_secs(3),
    )
    .await
    .unwrap()
}
async fn download(config: &EngineConfig, key: u8, handle: BulkHandle) -> io::Result<Vec<u8>> {
    let (read, write) = resource(config, key, handle.clone()).await.into_parts();
    BulkChannel::from_parts(read, write)?
        .receive(
            Vec::new(),
            handle.descriptor,
            BulkTransferLimits {
                max_bytes: rpc::MAX_FILE_READ_BYTES as u64,
                idle_timeout: Duration::from_secs(3),
            },
            pending(),
        )
        .await
}

async fn upload_file(
    config: &EngineConfig,
    key: u8,
    handle: &BulkHandle,
    bytes: &[u8],
) -> io::Result<()> {
    let (read, write) = resource(config, key, handle.clone()).await.into_parts();
    BulkChannel::from_parts(read, write)?
        .send(
            bytes,
            handle.descriptor.clone(),
            BulkTransferLimits {
                max_bytes: u64::from(rpc::MAX_FILE_READ_BYTES),
                idle_timeout: Duration::from_secs(3),
            },
            pending(),
        )
        .await
        .map(|_| ())
}

#[test]
fn admitted_file_copy_uses_two_runtime_owners_and_never_overwrites() {
    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("file copy refused: {reply:?}");
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (_source_fixture, source_config) = config();
        let (target_fixture, target_config) = config();
        let source_path = source_config.runtime.workspace().join("image.raw");
        let target_root = target_config.runtime.workspace();
        let bytes: Vec<_> = (0..256_u16)
            .map(|byte| byte as u8)
            .cycle()
            .take(150_000)
            .collect();
        fs::write(&source_path, &bytes).unwrap();
        let (stop_source, source_task) = start(&source_config).await;
        let (stop_target, target_task) = start(&target_config).await;
        let mut source = Peer::open(&source_config, Some(1), false).await;
        let mut owner = Peer::open(&target_config, Some(1), false).await;
        let mut other = Peer::open(&target_config, Some(1), false).await;
        let mut visitor = Peer::open(&target_config, None, false).await;
        let capture = source
            .read_file(&request(1, "image.raw", rpc::MAX_FILE_READ_BYTES))
            .await;
        assert_eq!(capture.descriptor.length, bytes.len() as u64);
        let captured = download(&source_config, 1, capture.clone()).await.unwrap();
        assert_eq!(captured, bytes);
        assert!(source.release(&capture).await);
        let import = |operation, parent: &str, name: &str| rpc::ImportFileRequest {
            operation,
            destination: rpc::CreateEntryRequest {
                parent: FilePath::Utf8(parent.into()),
                name: FilePath::Utf8(name.into()),
            },
            observed: None,
            length: captured.len() as u64,
            sha256: Sha256::digest(&captured).into(),
        };
        let first = import(1, ".cate/tmp", "image.raw");
        rejected(
            visitor.call::<rpc::PrepareImport>(&first).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            owner
                .call::<rpc::PrepareImport>(&import(1, "..", "escape"))
                .await,
            RpcErrorCode::InvalidRequest,
        );
        let grant = output::<rpc::PrepareImport>(owner.call::<rpc::PrepareImport>(&first).await);
        assert_eq!(
            grant,
            output::<rpc::PrepareImport>(owner.call::<rpc::PrepareImport>(&first).await)
        );
        assert_eq!(grant.descriptor.length, capture.descriptor.length);
        assert_eq!(grant.descriptor.sha256, capture.descriptor.sha256);
        rejected(
            source.call::<rpc::CommitImport>(&grant).await,
            RpcErrorCode::Gone,
        );
        rejected(
            other.call::<rpc::CommitImport>(&grant).await,
            RpcErrorCode::Gone,
        );
        rejected(
            owner.call::<rpc::CommitImport>(&grant).await,
            RpcErrorCode::Conflict,
        );
        assert!(!target_root.join(".cate").exists());
        assert!(!target_fixture.root().join("escape").exists());

        upload_file(&target_config, 1, &grant, &captured)
            .await
            .unwrap();
        let target = output::<rpc::CommitImport>(owner.call::<rpc::CommitImport>(&grant).await);
        assert_eq!(target, FilePath::Utf8(".cate/tmp/image.raw".into()));
        assert_eq!(
            target,
            output::<rpc::CommitImport>(owner.call::<rpc::CommitImport>(&grant).await)
        );
        let published = target_root.join(".cate/tmp/image.raw");
        assert_eq!(fs::read(&published).unwrap(), bytes);
        assert_eq!(fs::read(source_path).unwrap(), bytes);

        let collision = import(2, ".", "occupied.raw");
        let grant =
            output::<rpc::PrepareImport>(owner.call::<rpc::PrepareImport>(&collision).await);
        upload_file(&target_config, 1, &grant, &captured)
            .await
            .unwrap();
        let occupied = target_root.join("occupied.raw");
        fs::write(&occupied, b"competing writer").unwrap();
        let refusal = owner.call::<rpc::CommitImport>(&grant).await;
        rejected(refusal.clone(), RpcErrorCode::Conflict);
        assert_eq!(fs::read(&occupied).unwrap(), b"competing writer");
        fs::remove_file(&occupied).unwrap();
        assert_eq!(owner.call::<rpc::CommitImport>(&grant).await, refusal);
        assert!(!occupied.exists());

        let canceled = output::<rpc::PrepareImport>(
            owner
                .call::<rpc::PrepareImport>(&import(3, ".", "canceled.raw"))
                .await,
        );
        assert!(owner.release(&canceled).await);
        rejected(
            owner.call::<rpc::CommitImport>(&canceled).await,
            RpcErrorCode::Gone,
        );
        assert!(!target_root.join("canceled.raw").exists());

        stop_source.send(()).unwrap();
        stop_target.send(()).unwrap();
        source_task.await.unwrap();
        target_task.await.unwrap();
    });
}

#[test]
#[ignore = "gap: workspace-temp-import-write-once-gitignore"]
fn legacy_workspace_temp_import_preserves_write_once_gitignore() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let bytes = b"private attachment";
        let request = |operation, name: &str| rpc::ImportFileRequest {
            operation,
            destination: rpc::CreateEntryRequest {
                parent: FilePath::Utf8(".cate/tmp".into()),
                name: FilePath::Utf8(name.into()),
            },
            observed: None,
            length: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        };
        let Reply::Ok(first) = peer
            .call::<rpc::PrepareImport>(&request(1, "first.txt"))
            .await
        else {
            panic!("prepare first workspace temp import");
        };
        let first = rpc::PrepareImport::decode_output(first).unwrap();
        upload_file(&config, 1, &first, bytes).await.unwrap();
        assert!(matches!(
            peer.call::<rpc::CommitImport>(&first).await,
            Reply::Ok(_)
        ));
        assert_eq!(fs::read(root.join(".cate/tmp/first.txt")).unwrap(), bytes);

        let ignore = root.join(".cate/.gitignore");
        let contents = fs::read_to_string(&ignore)
            .expect("creating workspace temp files must initialize .cate/.gitignore");
        let rules: Vec<_> = contents
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        assert_eq!(rules, ["*", "!.gitignore", "!skills.json"]);
        fs::write(&ignore, "custom\n").unwrap();

        let Reply::Ok(second) = peer
            .call::<rpc::PrepareImport>(&request(2, "second.txt"))
            .await
        else {
            panic!("prepare second workspace temp import");
        };
        let second = rpc::PrepareImport::decode_output(second).unwrap();
        upload_file(&config, 1, &second, bytes).await.unwrap();
        assert!(matches!(
            peer.call::<rpc::CommitImport>(&second).await,
            Reply::Ok(_)
        ));
        assert_eq!(fs::read_to_string(ignore).unwrap(), "custom\n");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_observed_imports_bind_the_current_page_and_native_parent() {
    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("observed import fixture RPC refused: {reply:?}");
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let inbox = root.join("inbox");
        let original = root.join("original");
        fs::create_dir(&inbox).unwrap();
        symlink(&inbox, root.join("alias")).unwrap();
        let (stop, task) = start(&config).await;
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut other = Peer::open(&config, Some(1), false).await;

        let list = |listing| rpc::FileListRequest {
            listing,
            path: FilePath::Utf8(".".into()),
            after: None,
        };
        let page = output::<rpc::List>(owner.call::<rpc::List>(&list(1)).await);
        let inbox_path = list(1)
            .path
            .join_name(&FilePath::UnixBytes(b"inbox".to_vec()))
            .unwrap();
        let bytes = b"drop contents";
        let import = |operation, parent, name: &str| rpc::ImportFileRequest {
            operation,
            destination: rpc::CreateEntryRequest {
                parent,
                name: FilePath::Utf8(name.into()),
            },
            observed: Some(rpc::FileSourcePage {
                listing: page.listing,
                page: page.page,
            }),
            length: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        };

        let first = import(1, list(1).path, "first");
        rejected(
            other.call::<rpc::PrepareImport>(&first).await,
            RpcErrorCode::Gone,
        );
        let wrong_page = rpc::ImportFileRequest {
            observed: Some(rpc::FileSourcePage {
                listing: page.listing,
                page: page.page + 1,
            }),
            ..first.clone()
        };
        rejected(
            owner.call::<rpc::PrepareImport>(&wrong_page).await,
            RpcErrorCode::Conflict,
        );
        let alias = import(1, FilePath::UnixBytes(b"alias".to_vec()), "first");
        rejected(
            owner.call::<rpc::PrepareImport>(&alias).await,
            RpcErrorCode::Conflict,
        );
        let grant = output::<rpc::PrepareImport>(owner.call::<rpc::PrepareImport>(&first).await);
        upload_file(&config, 1, &grant, bytes).await.unwrap();
        assert_eq!(
            output::<rpc::CommitImport>(owner.call::<rpc::CommitImport>(&grant).await),
            FilePath::Utf8("first".into())
        );
        assert_eq!(fs::read(root.join("first")).unwrap(), bytes);
        assert!(
            output::<rpc::WatchListing>(
                owner
                    .call::<rpc::WatchListing>(&rpc::FileListingId {
                        listing: page.listing,
                    })
                    .await
            )
            .changed
        );

        let second = import(2, inbox_path.clone(), "second");
        let grant = output::<rpc::PrepareImport>(owner.call::<rpc::PrepareImport>(&second).await);
        upload_file(&config, 1, &grant, bytes).await.unwrap();
        assert_eq!(
            output::<rpc::CommitImport>(owner.call::<rpc::CommitImport>(&grant).await),
            FilePath::UnixBytes(b"inbox/second".to_vec())
        );
        assert_eq!(fs::read(inbox.join("second")).unwrap(), bytes);

        fs::rename(&inbox, &original).unwrap();
        fs::create_dir(&inbox).unwrap();
        let stale = import(3, inbox_path.clone(), "stale");
        let grant = output::<rpc::PrepareImport>(owner.call::<rpc::PrepareImport>(&stale).await);
        upload_file(&config, 1, &grant, bytes).await.unwrap();
        let refusal = owner.call::<rpc::CommitImport>(&grant).await;
        rejected(refusal.clone(), RpcErrorCode::Conflict);
        assert!(!inbox.join("stale").exists());
        assert!(!original.join("stale").exists());
        fs::remove_dir(&inbox).unwrap();
        fs::rename(&original, &inbox).unwrap();
        assert_eq!(owner.call::<rpc::CommitImport>(&grant).await, refusal);
        assert!(!inbox.join("stale").exists());

        let fresh = import(4, inbox_path, "fresh");
        assert!(output::<rpc::CloseListing>(
            owner
                .call::<rpc::CloseListing>(&rpc::FileListingId {
                    listing: page.listing,
                })
                .await
        ));
        let next = output::<rpc::List>(owner.call::<rpc::List>(&list(2)).await);
        rejected(
            owner.call::<rpc::PrepareImport>(&fresh).await,
            RpcErrorCode::Gone,
        );
        let fresh = rpc::ImportFileRequest {
            observed: Some(rpc::FileSourcePage {
                listing: next.listing,
                page: next.page,
            }),
            ..fresh
        };
        assert!(output::<rpc::CloseListing>(
            owner
                .call::<rpc::CloseListing>(&rpc::FileListingId {
                    listing: next.listing,
                })
                .await
        ));
        rejected(
            owner.call::<rpc::PrepareImport>(&fresh).await,
            RpcErrorCode::Gone,
        );

        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

async fn denied(config: &EngineConfig, key: u8, handle: BulkHandle) {
    let (mut read, _write) = resource(config, key, handle).await.into_parts();
    assert_eq!(
        timeout(Duration::from_secs(4), read.next_frame())
            .await
            .unwrap()
            .unwrap(),
        None
    );
}

#[test]
fn admitted_native_reads_capture_raw_bytes_retry_immutably_and_release_explicitly() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let bytes: Vec<_> = (0..2 * 1024 * 1024 + 17).map(|n| (n % 256) as u8).collect();
        fs::write(root.join("large"), &bytes).unwrap();
        fs::write(root.join("empty"), []).unwrap();
        fs::write(root.join("日本語"), b"unicode").unwrap();
        symlink("日本語", root.join("link")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let read = request(1, "large", rpc::MAX_FILE_READ_BYTES);
        let first = peer.read_file(&read).await;
        assert_eq!(first.descriptor.length, bytes.len() as u64);
        assert_eq!(
            first.descriptor.sha256,
            <[u8; 32]>::from(Sha256::digest(&bytes))
        );
        fs::write(root.join("large"), b"new contents").unwrap();
        assert_eq!(peer.read_file(&read).await, first);
        assert_eq!(download(&config, 1, first.clone()).await.unwrap(), bytes);
        let mut changed = read.clone();
        changed.max_bytes -= 1;
        rejected(
            peer.call::<rpc::Read>(&changed).await,
            RpcErrorCode::Conflict,
        );
        assert!(peer.release(&first).await);
        assert!(!peer.release(&first).await);
        rejected(peer.call::<rpc::Read>(&read).await, RpcErrorCode::Conflict);
        let fresh = peer.read_file(&request(2, "large", 12)).await;
        assert_eq!(
            download(&config, 1, fresh.clone()).await.unwrap(),
            b"new contents"
        );
        assert!(peer.release(&fresh).await);
        rejected(
            peer.call::<rpc::Read>(&request(3, "large", 1)).await,
            RpcErrorCode::ResourceExhausted,
        );
        let empty = peer.read_file(&request(3, "empty", 0)).await;
        assert_eq!(download(&config, 1, empty.clone()).await.unwrap(), b"");
        assert!(peer.release(&empty).await);
        let native = FileReadRequest {
            read: 4,
            path: FilePath::UnixBytes(b"link".to_vec()),
            max_bytes: 7,
            observed: None,
        };
        let unicode = peer.read_file(&native).await;
        assert_eq!(download(&config, 1, unicode).await.unwrap(), b"unicode");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn admitted_listed_reads_bind_source_before_capture_and_retry_immutably() {
    async fn list(peer: &mut Peer, listing: u64, path: &str) -> rpc::FileListPage {
        let reply = peer
            .call::<rpc::List>(&rpc::FileListRequest {
                listing,
                path: FilePath::Utf8(path.into()),
                after: None,
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("listed read fixture could not open a directory: {reply:?}");
        };
        let page = rpc::List::decode_output(value).unwrap();
        assert!(page.valid() && page.complete);
        assert_eq!((page.listing, page.page), (listing, 1));
        page
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        let selected = folder.join("selected");
        let original = [0, 255, 10, 7].repeat(cate_protocol::BULK_WINDOW_BYTES as usize);
        let replacement = [1, 255, 10, 7];
        fs::write(&selected, &original).unwrap();
        fs::write(root.join("replacement"), replacement).unwrap();
        fs::write(root.join("unlisted"), b"another regular file").unwrap();
        symlink("../unlisted", folder.join("alias")).unwrap();
        let (stop, task) = start(&config).await;
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut other = Peer::open(&config, Some(1), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let observed = list(&mut owner, 1, "folder").await;
        let listed_path = |page: &rpc::FileListPage, kind| {
            let entry = page
                .entries
                .iter()
                .find(|entry| entry.name == FilePath::UnixBytes(b"selected".to_vec()))
                .unwrap();
            assert_eq!(entry.kind, kind);
            FilePath::Utf8("folder".into())
                .join_name(&entry.name)
                .unwrap()
        };
        let selected_file_path = listed_path(&observed, rpc::FileEntryKind::File);
        let listed_read = |read, path, listing, page| FileReadRequest {
            read,
            path,
            max_bytes: original.len().try_into().unwrap(),
            observed: Some(rpc::FileSourcePage { listing, page }),
        };
        let initial = listed_read(
            1,
            selected_file_path.clone(),
            observed.listing,
            observed.page,
        );
        rejected(
            visitor.call::<rpc::Read>(&initial).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(other.call::<rpc::Read>(&initial).await, RpcErrorCode::Gone);
        list(&mut other, observed.listing, ".").await;
        rejected(
            other.call::<rpc::Read>(&initial).await,
            RpcErrorCode::Conflict,
        );
        for wrong_request in [
            listed_read(
                1,
                selected_file_path.clone(),
                observed.listing,
                observed.page + 1,
            ),
            listed_read(
                1,
                FilePath::UnixBytes(b"unlisted".to_vec()),
                observed.listing,
                observed.page,
            ),
            listed_read(
                1,
                FilePath::UnixBytes(b"folder/alias".to_vec()),
                observed.listing,
                observed.page,
            ),
            listed_read(
                1,
                FilePath::Utf8("folder/selected".into()),
                observed.listing,
                observed.page,
            ),
        ] {
            rejected(
                owner.call::<rpc::Read>(&wrong_request).await,
                RpcErrorCode::Conflict,
            );
        }
        let handle = owner.read_file(&initial).await;
        assert_eq!(handle.descriptor.length, original.len() as u64);
        assert_eq!(
            handle.descriptor.sha256,
            <[u8; 32]>::from(Sha256::digest(&original))
        );

        fs::rename(root.join("replacement"), &selected).unwrap();
        let stale = listed_read(
            2,
            selected_file_path.clone(),
            observed.listing,
            observed.page,
        );
        rejected(
            owner.call::<rpc::Read>(&stale).await,
            RpcErrorCode::Conflict,
        );
        let close = owner
            .call::<rpc::CloseListing>(&rpc::FileListingId {
                listing: observed.listing,
            })
            .await;
        assert_eq!(close, Reply::Ok(serde_json::json!(true)));
        rejected(owner.call::<rpc::Read>(&stale).await, RpcErrorCode::Gone);
        assert_eq!(owner.read_file(&initial).await, handle);
        let (read, write) = resource(&config, 1, handle.clone()).await.into_parts();
        BulkChannel::from_parts(read, write)
            .unwrap()
            .receive(
                tokio::io::sink(),
                handle.descriptor.clone(),
                BulkTransferLimits {
                    max_bytes: u64::from(rpc::MAX_FILE_READ_BYTES),
                    idle_timeout: Duration::from_secs(3),
                },
                pending(),
            )
            .await
            .unwrap();
        assert!(owner.release(&handle).await);
        rejected(
            owner.call::<rpc::Read>(&initial).await,
            RpcErrorCode::Conflict,
        );
        assert!(download(&config, 1, handle).await.is_err());

        let fresh = list(&mut owner, 2, "folder").await;
        let current = listed_read(
            2,
            listed_path(&fresh, rpc::FileEntryKind::File),
            fresh.listing,
            fresh.page,
        );
        let handle = owner.read_file(&current).await;
        assert_eq!(
            download(&config, 1, handle.clone()).await.unwrap(),
            replacement
        );
        assert!(owner.release(&handle).await);

        fs::remove_file(&selected).unwrap();
        symlink("../unlisted", &selected).unwrap();
        let stale = listed_read(3, selected_file_path, fresh.listing, fresh.page);
        rejected(
            owner.call::<rpc::Read>(&stale).await,
            RpcErrorCode::Conflict,
        );
        let fresh = list(&mut owner, 3, "folder").await;
        let link = listed_read(
            3,
            listed_path(&fresh, rpc::FileEntryKind::Symlink),
            fresh.listing,
            fresh.page,
        );
        rejected(owner.call::<rpc::Read>(&link).await, RpcErrorCode::Conflict);
        let unscoped = owner.read_file(&request(3, "folder/selected", 32)).await;
        assert_eq!(
            download(&config, 1, unscoped.clone()).await.unwrap(),
            b"another regular file"
        );
        assert!(owner.release(&unscoped).await);

        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_pdf_capture_has_a_distinct_bounded_immutable_resource() {
    async fn listing(peer: &mut Peer, listing: u64) -> rpc::FileListPage {
        ok::<rpc::List>(
            peer,
            &rpc::FileListRequest {
                listing,
                path: FilePath::Utf8("folder".into()),
                after: None,
            },
        )
        .await
    }

    fn listed_pdf(page: &rpc::FileListPage, id: u64, name: &[u8]) -> rpc::FilePdfCaptureRequest {
        let entry = page
            .entries
            .iter()
            .find(|entry| entry.name == FilePath::UnixBytes(name.to_vec()))
            .unwrap();
        rpc::FilePdfCaptureRequest {
            id,
            path: FilePath::Utf8("folder".into())
                .join_name(&entry.name)
                .unwrap(),
            observed: rpc::FileSourcePage {
                listing: page.listing,
                page: page.page,
            },
        }
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        let report = folder.join("report.PDF");
        let mut file = fs::File::create(&report).unwrap();
        io::Write::write_all(&mut file, b"%PDF-1.4\n").unwrap();
        let length = 25 * 1024 * 1024 + 17;
        file.set_len(length).unwrap();
        drop(file);
        let digest = cate_foundation::sha256_reader(fs::File::open(&report).unwrap()).unwrap();
        assert_eq!(digest.0, length);
        fs::write(folder.join("small.pdf"), b"%PDF-1.4\nsmall").unwrap();
        fs::write(folder.join("invalid.pdf"), b"invalid").unwrap();
        fs::write(folder.join("report.bin"), b"%PDF-1.4\nwrong extension").unwrap();
        symlink("report.PDF", folder.join("alias.pdf")).unwrap();
        let oversized = fs::File::create(folder.join("oversize.pdf")).unwrap();
        oversized
            .set_len(u64::from(rpc::MAX_FILE_PDF_CAPTURE_BYTES) + 1)
            .unwrap();
        drop(oversized);
        fs::write(root.join("replacement"), b"%PDF-1.4\nreplacement").unwrap();

        let (stop, task) = start(&config).await;
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut other = Peer::open(&config, Some(2), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let shown = listing(&mut owner, 1).await;
        assert!(shown.complete);
        let capture = listed_pdf(&shown, 1, b"report.PDF");
        rejected(
            visitor.call::<rpc::CapturePdf>(&capture).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            other.call::<rpc::CapturePdf>(&capture).await,
            RpcErrorCode::Gone,
        );
        let ordinary = FileReadRequest {
            read: 1,
            path: capture.path.clone(),
            max_bytes: rpc::MAX_FILE_READ_BYTES,
            observed: Some(capture.observed),
        };
        rejected(
            owner.call::<rpc::Read>(&ordinary).await,
            RpcErrorCode::ResourceExhausted,
        );
        for (name, code) in [
            (b"alias.pdf".as_slice(), RpcErrorCode::Conflict),
            (b"invalid.pdf".as_slice(), RpcErrorCode::InvalidRequest),
            (b"report.bin".as_slice(), RpcErrorCode::InvalidRequest),
            (b"oversize.pdf".as_slice(), RpcErrorCode::ResourceExhausted),
        ] {
            rejected(
                owner
                    .call::<rpc::CapturePdf>(&listed_pdf(&shown, 1, name))
                    .await,
                code,
            );
        }

        let handle = ok::<rpc::CapturePdf>(&mut owner, &capture).await;
        assert_eq!(handle.descriptor.length, length);
        assert_eq!(handle.descriptor.sha256, digest.1);
        assert!(!other.release(&handle).await);
        denied(&config, 2, handle.clone()).await;
        rejected(
            owner.call::<rpc::Read>(&ordinary).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            owner
                .call::<rpc::CapturePdf>(&listed_pdf(&shown, 2, b"small.pdf"))
                .await,
            RpcErrorCode::ResourceExhausted,
        );

        fs::rename(root.join("replacement"), &report).unwrap();
        assert_eq!(ok::<rpc::CapturePdf>(&mut owner, &capture).await, handle);
        let newer = rpc::FilePdfCaptureRequest {
            id: 2,
            ..capture.clone()
        };
        rejected(
            owner.call::<rpc::CapturePdf>(&newer).await,
            RpcErrorCode::Conflict,
        );
        let (read, write) = resource(&config, 1, handle.clone()).await.into_parts();
        BulkChannel::from_parts(read, write)
            .unwrap()
            .receive(
                tokio::io::sink(),
                handle.descriptor.clone(),
                BulkTransferLimits {
                    max_bytes: u64::from(rpc::MAX_FILE_PDF_CAPTURE_BYTES),
                    idle_timeout: Duration::from_secs(3),
                },
                pending(),
            )
            .await
            .unwrap();
        assert!(owner.release(&handle).await);
        denied(&config, 1, handle).await;
        rejected(
            owner.call::<rpc::CapturePdf>(&capture).await,
            RpcErrorCode::Conflict,
        );

        let shown = listing(&mut owner, 2).await;
        let capture = listed_pdf(&shown, 2, b"report.PDF");
        let replacement = ok::<rpc::CapturePdf>(&mut owner, &capture).await;
        assert_eq!(
            download(&config, 1, replacement.clone()).await.unwrap(),
            b"%PDF-1.4\nreplacement"
        );
        drop(owner);
        timeout(Duration::from_secs(3), async {
            while download(&config, 1, replacement.clone()).await.is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a disconnected Files owner must revoke its PDF capture");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn bundled_skill_reads_are_bounded_and_require_workspace_admission() {
    use cate_foundation::{ENGINE_SKILL_CATALOG, sha256_hex};
    use cate_protocol::skill_rpc as skill;

    run(async {
        let (fixture, config) = config();
        let bundle = fixture.root().join("bundle");
        let skill_path = bundle.join("skills/fixture/SKILL.md");
        let license = b"fixture license";
        let original = vec![b's'; skill::MAX_BUNDLED_SKILL_CHUNK + 17];
        fs::create_dir_all(skill_path.parent().unwrap()).unwrap();
        fs::create_dir(bundle.join("licenses")).unwrap();
        fs::write(&skill_path, &original).unwrap();
        fs::write(bundle.join("licenses/fixture.txt"), license).unwrap();
        fs::write(bundle.join(ENGINE_SKILL_CATALOG), serde_json::json!({
            "schema": 2, "pending": [], "assets": [{
                "path": "assets/skills/fixture/SKILL.md", "sha256": sha256_hex(&original),
                "source": "https://fixture.invalid/skill", "license": "MIT",
                "license_file": "assets/licenses/fixture.txt", "license_sha256": sha256_hex(license)
            }]
        }).to_string()).unwrap();
        let config = config.with_bundled_skill_root(&bundle).unwrap();
        let (stop, task) = start(&config).await;
        let list = skill::BundledSkillRequest { after: None };
        let preview = skill::SkillPreviewRequest {
            id: "cate/fixture".into(),
        };
        for (key, incompatible, code) in [
            (None, false, RpcErrorCode::Unauthorized),
            (Some(91), true, RpcErrorCode::Incompatible),
        ] {
            let mut peer = Peer::open(&config, key, incompatible).await;
            rejected(peer.call::<skill::Bundled>(&list).await, code);
            rejected(peer.call::<skill::Preview>(&preview).await, code);
        }
        let mut peer = Peer::open(&config, Some(92), false).await;
        let Reply::Ok(page) = peer.call::<skill::Bundled>(&list).await else {
            panic!("bundled skills unavailable");
        };
        let page = skill::Bundled::decode_output(page).unwrap();
        assert_eq!(
            page.skills,
            vec![skill::BundledSkill {
                id: "cate/fixture".into(),
                file_count: 1
            }]
        );
        assert_eq!(page.next, None);

        let mut file = skill::BundledSkillFileRequest {
            id: "cate/fixture".into(),
            path: "SKILL.md".into(),
            offset: 0,
        };
        let Reply::Ok(first) = peer.call::<skill::ReadBundled>(&file).await else {
            panic!("first skill chunk unavailable");
        };
        let first = skill::ReadBundled::decode_output(first).unwrap();
        assert_eq!(first.bytes, original[..skill::MAX_BUNDLED_SKILL_CHUNK]);
        assert_eq!(first.total_bytes, original.len() as u32);
        file.offset = first.next_offset.unwrap();
        fs::write(&skill_path, b"changed after validation").unwrap();
        let Reply::Ok(last) = peer.call::<skill::ReadBundled>(&file).await else {
            panic!("final skill chunk unavailable");
        };
        let last = skill::ReadBundled::decode_output(last).unwrap();
        assert_eq!(last.bytes, original[skill::MAX_BUNDLED_SKILL_CHUNK..]);
        assert_eq!(last.next_offset, None);
        let Reply::Ok(value) = peer.call::<skill::Preview>(&preview).await else {
            panic!("bundled preview unavailable");
        };
        let preview = skill::Preview::decode_output(value).unwrap();
        assert_eq!(preview.id, "cate/fixture");
        assert_eq!(preview.origin, skill::SkillCatalogOrigin::Bundled);
        assert_eq!(preview.markdown.as_bytes(), original);
        rejected(
            peer.call::<skill::Preview>(&skill::SkillPreviewRequest {
                id: "unknown/missing".into(),
            })
            .await,
            RpcErrorCode::Gone,
        );
        file.path = "../fixture/SKILL.md".into();
        rejected(
            peer.call::<skill::ReadBundled>(&file).await,
            RpcErrorCode::InvalidRequest,
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        let failed = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await;
        assert!(
            matches!(failed, Err(error) if error.to_string().contains("pinned bundled file digest mismatch"))
        );
        assert!(!config.runtime.socket().exists());
    });
}

fn installed_skill_fixture(
    fixture: &TestRun,
    config: EngineConfig,
) -> (EngineConfig, cate_foundation::EngineSkillBundle) {
    let bundle = fixture.root().join("signed bundle");
    fs::create_dir(&bundle).unwrap();
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packaged = cate_foundation::package_engine_skills(&checkout).unwrap();
    fs::write(
        bundle.join(cate_foundation::ENGINE_SKILL_CATALOG),
        &packaged.catalog,
    )
    .unwrap();
    for (name, bytes) in &packaged.files {
        let path = bundle.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let config = config.with_bundled_skill_root(&bundle).unwrap();
    (config, packaged)
}

#[test]
fn bundled_skill_install_is_atomic_trust_gated_and_preserves_edits() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    fn installed(reply: Reply) -> skill::BundledSkillInstallation {
        let Reply::Ok(value) = reply else {
            panic!("skill installation failed: {reply:?}");
        };
        skill::InstallBundled::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let (config, packaged) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(72), false).await;
        let mut other = Peer::open(&config, Some(73), false).await;
        let request = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        rejected(
            peer.call::<skill::InstallBundled>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!workspace.join(".codex").exists());
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, workspace.join(".grok")).unwrap();
        rejected(
            peer.call::<skill::InstallBundled>(&skill::BundledSkillTarget {
                provider: AgentProvider::Grok,
                ..request.clone()
            })
            .await,
            RpcErrorCode::Conflict,
        );
        assert!(fs::read_dir(&outside).unwrap().next().is_none());

        let (first, second) = tokio::join!(
            peer.call::<skill::InstallBundled>(&request),
            other.call::<skill::InstallBundled>(&request)
        );
        let first = match first {
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                peer.call::<skill::InstallBundled>(&request).await
            }
            reply => reply,
        };
        let second = match second {
            Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted => {
                other.call::<skill::InstallBundled>(&request).await
            }
            reply => reply,
        };
        let first = installed(first);
        let second = installed(second);
        assert_ne!(first.reused, second.reused);
        assert_eq!(first.entry, ".codex/skills/cate-cli/SKILL.md");
        assert_eq!(first.entry, second.entry);
        let entry = workspace.join(&first.entry);
        let directory = entry.parent().unwrap();
        assert_eq!(
            fs::read(&entry).unwrap(),
            packaged.files["skills/cate-cli/SKILL.md"]
        );
        assert_eq!(
            fs::read(directory.join("references/agents.md")).unwrap(),
            packaged.files["skills/cate-cli/references/agents.md"]
        );
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.join(".cate-skill.json")).unwrap()).unwrap();
        assert_eq!(manifest["id"], "cate/cate-cli");
        assert_eq!(manifest["provider"], "codex");
        assert_eq!(
            manifest["files"]["SKILL.md"],
            cate_foundation::sha256_hex(&packaged.files["skills/cate-cli/SKILL.md"])
        );
        assert_eq!(
            fs::read_dir(directory.parent().unwrap()).unwrap().count(),
            1
        );

        fs::write(&entry, b"user edit").unwrap();
        rejected(
            peer.call::<skill::InstallBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&entry).unwrap(), b"user edit");
        let claude = installed(
            peer.call::<skill::InstallBundled>(&skill::BundledSkillTarget {
                provider: AgentProvider::ClaudeCode,
                ..request.clone()
            })
            .await,
        );
        assert_eq!(claude.entry, ".claude/skills/cate-cli/SKILL.md");
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        rejected(
            peer.call::<skill::InstallBundled>(&skill::BundledSkillTarget {
                provider: AgentProvider::Pi,
                ..request
            })
            .await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!workspace.join(".pi").exists());
        drop(peer);
        drop(other);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn catalog_installations_find_owned_targets_after_reopen_and_preserve_edits() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    async fn installations(
        peer: &mut Peer,
        request: &skill::CatalogInstallationsRequest,
    ) -> Vec<skill::CatalogInstallationTarget> {
        let reply = peer.call::<skill::CatalogInstallations>(request).await;
        let Reply::Ok(value) = reply else {
            panic!("skill inventory failed: {reply:?}");
        };
        let snapshot = skill::CatalogInstallations::decode_output(value).unwrap();
        assert_eq!(snapshot.id, request.id);
        snapshot.targets
    }

    fn external_fixture(workspace: &Path, target: &skill::InstalledCatalogSkill) {
        let root = workspace
            .join(target.provider.definition().project_skills)
            .join(&target.directory);
        let contents = b"<!-- inventory fixture -->\n";
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("SKILL.md"), contents).unwrap();
        fs::write(
            root.join(".cate-skill.json"),
            serde_json::json!({
                "format": 1,
                "id": &target.id,
                "provider": target.provider,
                "catalog": { "commit": "a".repeat(40), "directory": &target.directory },
                "files": { "SKILL.md": cate_foundation::sha256_hex(contents) },
            })
            .to_string(),
        )
        .unwrap();
    }

    run(async {
        let (fixture, config) = config();
        let (config, _) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let request = skill::CatalogInstallationsRequest {
            id: "cate/cate-cli".into(),
        };
        let bundled = skill::BundledSkillTarget {
            id: request.id.clone(),
            provider: AgentProvider::Codex,
        };
        let external = skill::InstalledCatalogSkill {
            id: request.id.clone(),
            directory: "fixture-external".into(),
            provider: AgentProvider::ClaudeCode,
        };
        let expected = vec![
            skill::CatalogInstallationTarget::External(external.clone()),
            skill::CatalogInstallationTarget::Bundled(bundled.clone()),
        ];
        let unmanaged = workspace.join(".pi/skills/cate-cli");
        fs::create_dir_all(&unmanaged).unwrap();
        fs::write(unmanaged.join("SKILL.md"), b"unmanaged").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut visitor = Peer::open(&config, None, false).await;
        let mut peer = Peer::open(&config, Some(72), false).await;
        for caller in [&mut visitor, &mut peer] {
            rejected(
                caller.call::<skill::CatalogInstallations>(&request).await,
                RpcErrorCode::Unauthorized,
            );
        }
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        rejected(
            visitor.call::<skill::CatalogInstallations>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<skill::CatalogInstallations>(&skill::CatalogInstallationsRequest {
                id: "../cate-cli".into(),
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        assert!(installations(&mut peer, &request).await.is_empty());
        assert!(!workspace.join(".codex").exists());

        let reply = peer.call::<skill::InstallBundled>(&bundled).await;
        let Reply::Ok(value) = reply else {
            panic!("bundled fixture installation failed: {reply:?}");
        };
        let installed = skill::InstallBundled::decode_output(value).unwrap();
        let installed_entry = workspace.join(installed.entry);
        fs::write(&installed_entry, b"local edit").unwrap();

        external_fixture(workspace, &external);
        let outside = fixture.root().join("outside");
        let aliased = skill::InstalledCatalogSkill {
            directory: "aliased".into(),
            ..external.clone()
        };
        external_fixture(&outside, &aliased);
        let outside_bundle = outside.join(".claude/skills/aliased");
        symlink(outside_bundle, workspace.join(".claude/skills/aliased")).unwrap();
        assert_eq!(installations(&mut peer, &request).await, expected);
        let unrelated = skill::CatalogInstallationsRequest {
            id: "unrelated/skill".into(),
        };
        assert!(installations(&mut peer, &unrelated).await.is_empty());
        let duplicate = skill::InstalledCatalogSkill {
            directory: "duplicate".into(),
            ..external.clone()
        };
        external_fixture(workspace, &duplicate);
        rejected(
            peer.call::<skill::CatalogInstallations>(&request).await,
            RpcErrorCode::Conflict,
        );
        fs::remove_file(workspace.join(".claude/skills/duplicate/.cate-skill.json")).unwrap();

        drop((trust, visitor, peer));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(73), false).await;
        assert_eq!(installations(&mut peer, &request).await, expected);
        assert_eq!(fs::read(&installed_entry).unwrap(), b"local edit");
        let reply = peer.call::<skill::RemoveBundled>(&bundled).await;
        let Reply::Ok(value) = reply else {
            panic!("bundled fixture removal failed: {reply:?}");
        };
        assert_eq!(
            skill::RemoveBundled::decode_output(value).unwrap(),
            skill::BundledSkillRemoval::RemovedKeepingLocalEntries
        );
        assert_eq!(fs::read(installed_entry).unwrap(), b"local edit");
        assert_eq!(
            installations(&mut peer, &request).await,
            vec![skill::CatalogInstallationTarget::External(external.clone())]
        );
        let reply = peer.call::<skill::RemoveCatalog>(&external).await;
        let Reply::Ok(value) = reply else {
            panic!("external fixture removal failed: {reply:?}");
        };
        assert_eq!(
            skill::RemoveCatalog::decode_output(value).unwrap(),
            skill::BundledSkillRemoval::Removed
        );
        assert!(installations(&mut peer, &request).await.is_empty());
        assert_eq!(fs::read(unmanaged.join("SKILL.md")).unwrap(), b"unmanaged");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn catalog_skill_mutations_require_admission_and_trust() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let workspace = config.runtime.workspace();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut visitor = Peer::open(&config, None, false).await;
        let mut peer = Peer::open(&config, Some(84), false).await;
        let request = skill::CatalogSkillTarget {
            id: "missing/catalog-fixture".into(),
            provider: AgentProvider::Codex,
        };
        let installed = skill::InstalledCatalogSkill {
            id: request.id.clone(),
            provider: request.provider,
            directory: "catalog-fixture".into(),
        };

        for caller in [&mut visitor, &mut peer] {
            rejected(
                caller.call::<skill::InstallCatalog>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            rejected(
                caller.call::<skill::UpdateCatalog>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            rejected(
                caller.call::<skill::RemoveCatalog>(&installed).await,
                RpcErrorCode::Unauthorized,
            );
        }
        assert!(!workspace.join(".codex").exists());
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        rejected(
            visitor.call::<skill::InstallCatalog>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<skill::InstallCatalog>(&request).await,
            RpcErrorCode::Gone,
        );
        rejected(
            peer.call::<skill::UpdateCatalog>(&request).await,
            RpcErrorCode::Gone,
        );
        let invalid = skill::CatalogSkillTarget {
            id: "../catalog-fixture".into(),
            ..request
        };
        rejected(
            peer.call::<skill::InstallCatalog>(&invalid).await,
            RpcErrorCode::InvalidRequest,
        );
        rejected(
            peer.call::<skill::UpdateCatalog>(&invalid).await,
            RpcErrorCode::InvalidRequest,
        );
        rejected(
            peer.call::<skill::RemoveCatalog>(&skill::InstalledCatalogSkill {
                directory: "../catalog-fixture".into(),
                ..installed.clone()
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        rejected(
            peer.call::<skill::RemoveCatalog>(&skill::InstalledCatalogSkill {
                id: invalid.id,
                ..installed.clone()
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        let reply = peer.call::<skill::RemoveCatalog>(&installed).await;
        let Reply::Ok(value) = reply else {
            panic!("absent skill removal failed: {reply:?}");
        };
        assert_eq!(
            skill::RemoveCatalog::decode_output(value).unwrap(),
            skill::BundledSkillRemoval::AlreadyUnmanaged
        );
        assert!(!workspace.join(".codex").exists());

        let directory = workspace.join(".codex/skills/catalog-fixture");
        fs::create_dir_all(&directory).unwrap();
        let entry = directory.join("SKILL.md");
        fs::write(&entry, b"local skill").unwrap();
        let reply = peer.call::<skill::RemoveCatalog>(&installed).await;
        let Reply::Ok(value) = reply else {
            panic!("unmanaged skill removal failed: {reply:?}");
        };
        assert_eq!(
            skill::RemoveCatalog::decode_output(value).unwrap(),
            skill::BundledSkillRemoval::AlreadyUnmanaged
        );
        assert_eq!(fs::read(entry).unwrap(), b"local skill");

        drop((peer, visitor));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn legacy_bundle_adoption_verifies_ownership_and_leaves_files_in_place() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};
    use std::os::unix::fs::MetadataExt;

    run(async {
        let (fixture, config) = config();
        let (config, _) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let bundle = workspace.join(".codex/skills/cate-cli");
        let entry = bundle.join("SKILL.md");
        let marker = bundle.join(".cate-skill.json");
        fs::create_dir_all(bundle.join("references")).unwrap();
        let older = b"---\nname: cate-cli\n---\n\nOld CLI instructions\n";
        fs::write(&entry, older).unwrap();
        fs::write(bundle.join("references/local.md"), b"keep this").unwrap();
        let old_ino = fs::metadata(&entry).unwrap().ino();
        let manifest = workspace.join(".cate/skills.json");
        fs::create_dir(manifest.parent().unwrap()).unwrap();
        let hash = cate_foundation::sha256_hex(older);
        let row = serde_json::json!({
            "skillId": "cate/cate-cli", "targetId": "codex", "name": "Cate CLI",
            "origin": "local", "path": "/previous/checkout/.codex/skills/cate-cli/SKILL.md",
            "managedFiles": {"SKILL.md": hash},
        });
        let duplicate = serde_json::json!({"skills": [row.clone(), row.clone()]});
        fs::write(&manifest, serde_json::to_vec(&duplicate).unwrap()).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(74), false).await;
        let request = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        rejected(
            peer.call::<skill::AdoptLegacyBundled>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        rejected(
            peer.call::<skill::AdoptLegacyBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        let valid = serde_json::to_vec(&serde_json::json!({"skills": [row]})).unwrap();
        let other_manifest = workspace.join("other-skills.json");
        fs::write(&other_manifest, &valid).unwrap();
        fs::remove_file(&manifest).unwrap();
        symlink("../other-skills.json", &manifest).unwrap();
        rejected(
            peer.call::<skill::AdoptLegacyBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert!(!marker.exists());
        fs::remove_file(&manifest).unwrap();
        fs::write(&manifest, &valid).unwrap();
        fs::write(&entry, b"changed").unwrap();
        rejected(
            peer.call::<skill::AdoptLegacyBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert!(!marker.exists());
        fs::write(&entry, older).unwrap();
        for _ in 0..2 {
            let Reply::Ok(value) = peer.call::<skill::AdoptLegacyBundled>(&request).await else {
                panic!("legacy skill adoption failed");
            };
            let reply = skill::AdoptLegacyBundled::decode_output(value).unwrap();
            assert!(reply.update_available);
            assert_eq!(reply.entry, ".codex/skills/cate-cli/SKILL.md");
        }
        let record: serde_json::Value = serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
        assert_eq!(record["files"], serde_json::json!({"SKILL.md": hash}));
        assert_eq!(fs::metadata(&entry).unwrap().ino(), old_ino);
        assert_eq!(fs::read(entry).unwrap(), older);
        assert_eq!(
            fs::read(bundle.join("references/local.md")).unwrap(),
            b"keep this"
        );
        assert_eq!(fs::read(manifest).unwrap(), valid);
        assert_eq!(fs::read_dir(bundle).unwrap().count(), 3);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn bundled_skill_update_replaces_only_unedited_managed_files() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};
    use std::os::unix::fs::MetadataExt;

    run(async {
        let (fixture, config) = config();
        let (config, packaged) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let bundle = workspace.join(".codex/skills/cate-cli");
        let entry = bundle.join("SKILL.md");
        let retired = bundle.join("old/obsolete.md");
        let local = bundle.join("references/local.md");
        let colliding = bundle.join("references/agents.md");
        let symlink_path = bundle.join("local-link");
        let marker = bundle.join(".cate-skill.json");
        fs::create_dir_all(bundle.join("old")).unwrap();
        fs::create_dir_all(bundle.join("references/empty")).unwrap();
        fs::write(&entry, b"old skill").unwrap();
        fs::write(&retired, b"old reference").unwrap();
        fs::write(&local, b"keep this").unwrap();
        symlink("references/local.md", &symlink_path).unwrap();
        let local_ino = fs::metadata(&local).unwrap().ino();
        let old = serde_json::to_vec(&serde_json::json!({
            "format": 1, "id": "cate/cate-cli", "provider": "codex", "files": {
                "SKILL.md": cate_foundation::sha256_hex(b"old skill"),
                "old/obsolete.md": cate_foundation::sha256_hex(b"old reference"),
            },
        }))
        .unwrap();
        fs::write(&marker, &old).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(75), false).await;
        let request = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        rejected(
            peer.call::<skill::UpdateBundled>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        fs::write(&retired, b"user edit").unwrap();
        rejected(
            peer.call::<skill::UpdateBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&retired).unwrap(), b"user edit");
        fs::write(&retired, b"old reference").unwrap();
        fs::write(&colliding, b"local file with a bundled name").unwrap();
        rejected(
            peer.call::<skill::UpdateBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read(&colliding).unwrap(),
            b"local file with a bundled name"
        );
        assert_eq!(fs::read(&entry).unwrap(), b"old skill");
        assert_eq!(fs::read(&marker).unwrap(), old);
        fs::remove_file(&colliding).unwrap();

        for reused in [false, true] {
            let reply = peer.call::<skill::UpdateBundled>(&request).await;
            let Reply::Ok(value) = reply else {
                panic!("skill update failed: {reply:?}");
            };
            let result = skill::UpdateBundled::decode_output(value).unwrap();
            assert_eq!(result.reused, reused);
            assert_eq!(result.entry, ".codex/skills/cate-cli/SKILL.md");
        }
        for path in ["SKILL.md", "references/agents.md"] {
            assert_eq!(
                fs::read(bundle.join(path)).unwrap(),
                packaged.files[&format!("skills/cate-cli/{path}")]
            );
        }
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(record["files"].as_object().unwrap().len(), 2);
        assert_eq!(
            record["files"]["SKILL.md"],
            cate_foundation::sha256_hex(&fs::read(entry).unwrap())
        );
        assert!(!retired.exists());
        assert!(bundle.join("references/empty").is_dir());
        assert_eq!(fs::read(&symlink_path).unwrap(), b"keep this");
        assert_eq!(fs::metadata(&local).unwrap().ino(), local_ino);
        assert_eq!(fs::read_dir(bundle.parent().unwrap()).unwrap().count(), 1);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn bundled_skill_removal_keeps_edits_and_removes_clean_retired_bundles() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};
    use std::os::unix::fs::MetadataExt;

    fn removed(reply: Reply) -> skill::BundledSkillRemoval {
        let Reply::Ok(value) = reply else {
            panic!("skill removal failed: {reply:?}");
        };
        skill::RemoveBundled::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let (config, _) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(76), false).await;
        let request = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        rejected(
            peer.call::<skill::RemoveBundled>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        assert!(matches!(
            peer.call::<skill::InstallBundled>(&request).await,
            Reply::Ok(_)
        ));
        let provider = workspace.join(".codex/skills");
        let bundle = provider.join("cate-cli");
        let entry = bundle.join("SKILL.md");
        let marker = bundle.join(".cate-skill.json");
        let managed = bundle.join("references/agents.md");
        let local = bundle.join("references/local.md");
        fs::write(&entry, b"user edit").unwrap();
        fs::write(&local, b"local reference").unwrap();
        symlink("references/local.md", bundle.join("link")).unwrap();
        let local_ino = fs::metadata(&local).unwrap().ino();
        let original_record = fs::read(&marker).unwrap();
        let edited_hash = cate_foundation::sha256_hex(b"user edit");
        let ambiguous = format!(
            r#"{{"format":1,"id":"cate/cate-cli","provider":"codex","files":{{"SKILL.md":"{edited_hash}","SKILL.md":"{edited_hash}"}}}}"#
        );
        fs::write(&marker, ambiguous.as_bytes()).unwrap();
        rejected(
            peer.call::<skill::RemoveBundled>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&marker).unwrap(), ambiguous.as_bytes());
        assert!(managed.exists());
        fs::write(&marker, original_record).unwrap();

        assert_eq!(
            removed(peer.call::<skill::RemoveBundled>(&request).await),
            skill::BundledSkillRemoval::RemovedKeepingLocalEntries
        );
        assert_eq!(fs::read(&entry).unwrap(), b"user edit");
        assert_eq!(fs::read(bundle.join("link")).unwrap(), b"local reference");
        assert_eq!(fs::metadata(&local).unwrap().ino(), local_ino);
        assert!(!managed.exists());
        assert!(!marker.exists());
        assert_eq!(
            removed(peer.call::<skill::RemoveBundled>(&request).await),
            skill::BundledSkillRemoval::AlreadyUnmanaged
        );
        assert_eq!(fs::read(entry).unwrap(), b"user edit");

        let retired = provider.join("retired-skill");
        fs::create_dir(&retired).unwrap();
        fs::write(retired.join("SKILL.md"), b"retired").unwrap();
        fs::write(
            retired.join(".cate-skill.json"),
            serde_json::to_vec(&serde_json::json!({
                "format": 1, "id": "cate/retired-skill", "provider": "codex", "files": {
                    "SKILL.md": cate_foundation::sha256_hex(b"retired"),
                    "previously-deleted.md": cate_foundation::sha256_hex(b"already deleted"),
                },
            }))
            .unwrap(),
        )
        .unwrap();
        let request = skill::BundledSkillTarget {
            id: "cate/retired-skill".into(),
            ..request
        };
        assert_eq!(
            removed(peer.call::<skill::RemoveBundled>(&request).await),
            skill::BundledSkillRemoval::Removed
        );
        assert!(!retired.exists());
        assert_eq!(
            removed(peer.call::<skill::RemoveBundled>(&request).await),
            skill::BundledSkillRemoval::AlreadyUnmanaged
        );
        assert_eq!(fs::read_dir(provider).unwrap().count(), 1);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn bundled_skill_seeding_respects_opt_in_edits_and_removal_across_restarts() {
    use cate_model::AgentProvider;
    use cate_protocol::{runtime_rpc, skill_rpc as skill, trust_rpc};

    run(async {
        let (fixture, config) = config();
        let (config, packaged) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let codex = workspace.join(".codex/skills/cate-cli");
        let claude = workspace.join(".claude/skills/cate-cli");
        let opencode = workspace.join(".opencode/skills/cate-cli");
        let pi = workspace.join(".pi/skills/cate-cli");
        let cursor = workspace.join(".cursor/skills/cate-cli");
        for path in [".codex", ".pi", ".opencode", ".cate"] {
            fs::create_dir(workspace.join(path)).unwrap();
        }
        fs::create_dir_all(&cursor).unwrap();
        fs::write(cursor.join("SKILL.md"), b"local cursor skill").unwrap();
        fs::create_dir_all(&claude).unwrap();
        fs::write(claude.join("SKILL.md"), b"old claude bundle").unwrap();
        let legacy = serde_json::json!({
            "seeded": ["cate/cate-cli:pi@old-seed", "cate/cate-cli:claude-code@old-seed"],
            "skills": [{"skillId":"cate/cate-cli", "targetId":"claude-code", "name":"cate-cli",
                "origin":"local", "managedFiles":{"SKILL.md":cate_foundation::sha256_hex(b"old claude bundle")}}],
        });
        fs::write(
            workspace.join(".cate/skills.json"),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(77), false).await;
        // The catalog allows skill installation; an untrusted workspace
        // still gets no bundle.
        assert!(!codex.exists());
        let skill_install = |enabled: bool| runtime_rpc::WorkspaceSettingChange {
            key: "cliSkillInstallEnabled".into(),
            value: enabled.into(),
        };
        assert!(matches!(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&skill_install(false))
                .await,
            Reply::Ok(_)
        ));
        assert!(matches!(
            peer.call::<trust_rpc::Change>(&trust_rpc::TrustChange {
                expected: trust.current().cursor,
                trusted: true
            })
            .await,
            Reply::Ok(_)
        ));
        assert!(!codex.exists());
        assert!(matches!(
            peer.call::<runtime_rpc::SetWorkspaceSetting>(&skill_install(true))
                .await,
            Reply::Ok(_)
        ));
        let skill_entry = &packaged.files["skills/cate-cli/SKILL.md"];
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while ![&codex, &claude, &opencode]
            .iter()
            .all(|bundle| fs::read(bundle.join("SKILL.md")).ok().as_ref() == Some(skill_entry))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "skills were not seeded"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for bundle in [&codex, &claude, &opencode] {
            assert_eq!(&fs::read(bundle.join("SKILL.md")).unwrap(), skill_entry);
        }
        assert!(!pi.exists());
        assert!(!workspace.join(".kiro").exists());
        assert_eq!(
            fs::read(cursor.join("SKILL.md")).unwrap(),
            b"local cursor skill"
        );

        let target = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        let Reply::Ok(removed) = peer.call::<skill::RemoveBundled>(&target).await else {
            panic!("seeded skill removal failed");
        };
        assert_eq!(
            skill::RemoveBundled::decode_output(removed).unwrap(),
            skill::BundledSkillRemoval::Removed
        );
        fs::remove_dir_all(&claude).unwrap();
        fs::write(opencode.join("SKILL.md"), b"local edit").unwrap();
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        assert!(!codex.exists());
        assert!(!pi.exists());
        assert_eq!(&fs::read(claude.join("SKILL.md")).unwrap(), skill_entry);
        assert_eq!(fs::read(opencode.join("SKILL.md")).unwrap(), b"local edit");
        let mut peer = Peer::open(&config, Some(77), false).await;
        assert!(matches!(
            peer.call::<skill::InstallBundled>(&target).await,
            Reply::Ok(_)
        ));
        assert_eq!(&fs::read(codex.join("SKILL.md")).unwrap(), skill_entry);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

fn git(root: &Path, args: &[&str]) {
    git_bytes(root, args);
}

fn git_bytes(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn init_git(root: &Path) {
    git(root, &["init", "-b", "main"]);
    git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "start",
        ],
    );
}

#[test]
fn workspace_search_checks_admission_and_content_trust() {
    use cate_protocol::{
        file_rpc::search::{Search, SearchMode},
        trust_rpc::TrustChange,
    };

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("notes")).unwrap();
        fs::create_dir(root.join("archive")).unwrap();
        fs::write(root.join("notes/greeting.txt"), "First\nSay HELLO now.\n").unwrap();
        fs::write(root.join("notes/greeting.bak"), "HELLO from backup").unwrap();
        fs::write(root.join("archive/greeting.txt"), "HELLO from archive").unwrap();
        fs::write(root.join(".greeting"), "HELLO from hidden data").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut visitor = Peer::open(&config, None, false).await;
        let mut member = Peer::open(&config, Some(86), false).await;
        let path = Search {
            query: "greeting".into(),
            mode: SearchMode::Path,
            case_sensitive: false,
            max_matches: 10,
            scope: Some(FilePath::Utf8("notes".into())),
            excludes: vec!["*.bak".into()],
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        };
        let content = Search {
            query: "hello".into(),
            mode: SearchMode::Content,
            ..path.clone()
        };
        let invalid_scope = Search {
            scope: Some(FilePath::Utf8("../outside".into())),
            ..path.clone()
        };
        rejected(
            visitor.call::<rpc::Search>(&path).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<rpc::Search>(&content).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<rpc::Search>(&invalid_scope).await,
            RpcErrorCode::InvalidRequest,
        );
        let Reply::Ok(value) = member.call::<rpc::Search>(&path).await else {
            panic!("admitted path search failed");
        };
        let paths = rpc::Search::decode_output(value).unwrap();
        assert_eq!(paths.matches.len(), 1);
        assert_eq!(
            paths.matches[0].path,
            FilePath::UnixBytes(b"notes/greeting.txt".to_vec())
        );
        assert!(paths.matches[0].content.is_none());

        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let response = member.call::<rpc::Search>(&content).await;
        let Reply::Ok(value) = response else {
            panic!("trusted content search failed: {response:?}");
        };
        let reply = rpc::Search::decode_output(value).unwrap();
        assert_eq!(reply.matches.len(), 1);
        let matched = reply.matches[0].content.as_ref().unwrap();
        assert_eq!(matched.line, 2);
        assert_eq!(
            &matched.snippet[usize::from(matched.match_start)..usize::from(matched.match_end)],
            "HELLO"
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        rejected(
            member.call::<rpc::Search>(&content).await,
            RpcErrorCode::Unauthorized,
        );
        drop((visitor, member));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn streaming_workspace_search_pages_results_and_withholds_them_after_revocation() {
    use cate_protocol::{
        file_rpc::search::{Cancel, Poll, Search, SearchMode, Start},
        trust_rpc::TrustChange,
    };

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        for sequence in 0..12 {
            fs::write(root.join(format!("note-{sequence:02}.txt")), "needle\n").unwrap();
        }
        let external = fixture.root().join("external");
        fs::create_dir(&external).unwrap();
        fs::write(
            external.join("private.txt"),
            "needle outside the workspace\n",
        )
        .unwrap();
        symlink(&external, root.join("outside")).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut visitor = Peer::open(&config, None, false).await;
        let mut member = Peer::open(&config, Some(89), false).await;
        let start = Start {
            search: 1,
            request: Search {
                query: "needle".into(),
                mode: SearchMode::Content,
                case_sensitive: true,
                max_matches: 16,
                scope: None,
                excludes: Vec::new(),
                respect_ignore: true,
                is_regex: false,
                whole_word: false,
                includes: Vec::new(),
            },
        };
        rejected(
            visitor.call::<rpc::SearchStart>(&start).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<rpc::SearchStart>(&start).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let outside = Start {
            search: 2,
            request: Search {
                scope: Some(FilePath::Utf8("outside".into())),
                ..start.request.clone()
            },
        };
        let reply = member.call::<rpc::SearchStart>(&outside).await;
        let Reply::Ok(value) = reply else {
            panic!("scoped stream failed to start: {reply:?}");
        };
        assert_eq!(
            rpc::SearchStart::decode_output(value).unwrap(),
            outside.search
        );
        let poll = Poll {
            search: outside.search,
            after: 0,
        };
        loop {
            match member.call::<rpc::SearchPoll>(&poll).await {
                Reply::Error(error) => {
                    assert_eq!(error.code, RpcErrorCode::Gone);
                    assert_eq!(error.message, "file unavailable");
                    break;
                }
                Reply::Ok(value) => {
                    let batch = rpc::SearchPoll::decode_output(value).unwrap();
                    assert_eq!(batch.search, outside.search);
                    assert_eq!(batch.next, 0);
                    assert!(batch.matches.is_empty());
                    assert!(!batch.done, "external search scope was accepted");
                }
            }
        }
        let start = Start { search: 3, ..start };
        let response = member.call::<rpc::SearchStart>(&start).await;
        let Reply::Ok(value) = response else {
            panic!("trusted stream failed to start: {response:?}");
        };
        assert_eq!(
            rpc::SearchStart::decode_output(value).unwrap(),
            start.search
        );
        let mut after = 0;
        let mut observed = Vec::new();
        let mut nonempty_pages = 0;
        loop {
            let poll = Poll {
                search: start.search,
                after,
            };
            let reply = member.call::<rpc::SearchPoll>(&poll).await;
            let Reply::Ok(value) = reply else {
                panic!("stream poll failed: {reply:?}");
            };
            let batch = rpc::SearchPoll::decode_output(value).unwrap();
            assert_eq!(batch.search, start.search);
            assert_eq!(usize::from(batch.next - after), batch.matches.len());
            assert!(batch.matches.len() <= 8);
            if !batch.matches.is_empty() {
                nonempty_pages += 1;
            }
            after = batch.next;
            observed.extend(batch.matches);
            if batch.done {
                assert!(!batch.truncated);
                break;
            }
        }
        assert!(nonempty_pages > 1);
        assert_eq!(observed.len(), 12);
        let replay = Poll {
            search: start.search,
            after: 0,
        };
        let Reply::Ok(value) = member.call::<rpc::SearchPoll>(&replay).await else {
            panic!("retained search prefix is unavailable");
        };
        let replayed = rpc::SearchPoll::decode_output(value).unwrap().matches;
        assert!(!replayed.is_empty());
        assert_eq!(&observed[..replayed.len()], replayed.as_slice());
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        rejected(
            member.call::<rpc::SearchPoll>(&replay).await,
            RpcErrorCode::Unauthorized,
        );
        let cancelled = member
            .call::<rpc::SearchCancel>(&Cancel {
                search: start.search,
            })
            .await;
        assert!(matches!(cancelled, Reply::Ok(_)));
        drop((visitor, member));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_workspace_search_replaces_queries_and_routes_batches_over_a_live_connection() {
    use cate_client::{DocumentConnectionState, WorkspaceSearchFailure, WorkspaceSearchIssue};
    use cate_desktop::{DocumentTransportProgress, LocalDocumentSession};
    use cate_model::ClientId;
    use cate_protocol::file_rpc::search::{Search, SearchMode};

    fn search(query: &str) -> Search {
        Search {
            query: query.into(),
            mode: SearchMode::Path,
            case_sensitive: true,
            max_matches: 16,
            scope: None,
            excludes: Vec::new(),
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        }
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("obsolete.txt"), "").unwrap();
        for index in 0..12 {
            fs::write(root.join(format!("current-{index:02}.txt")), "").unwrap();
        }
        let (stop, task) = start(&config).await;
        let mut client = LocalDocumentSession::new(ClientId::new("workspace-search").unwrap());
        assert_eq!(
            client.start_workspace_search(cate_desktop::FilesView::new(1), search("obsolete")),
            Err(WorkspaceSearchIssue::NotConnected)
        );
        client
            .connect(&config.runtime.socket(), declaration(90))
            .await
            .unwrap();
        while client.core().state() != DocumentConnectionState::Live {
            client.step().await.unwrap();
        }
        client
            .start_workspace_search(cate_desktop::FilesView::new(1), search("obsolete"))
            .unwrap();
        while client.step().await.unwrap() != DocumentTransportProgress::WorkspaceSearchReceived {}
        let active = client
            .start_workspace_search(cate_desktop::FilesView::new(1), search("current-"))
            .unwrap();
        client
            .open_directory(cate_desktop::FilesView::new(1), FilePath::Utf8(".".into()))
            .unwrap();
        let mut directory_received = false;
        let mut search_completed = false;
        let mut found = Vec::new();
        while !directory_received || !search_completed {
            client.step().await.unwrap();
            directory_received |= client
                .take_directory_page(cate_desktop::FilesView::new(1))
                .is_some();
            if let Some(update) =
                client.take_workspace_search_update(cate_desktop::FilesView::new(1))
            {
                assert_eq!(update.search, active);
                let batch = update.result.unwrap();
                found.extend(batch.matches);
                search_completed = batch.done;
            }
        }
        assert_eq!(found.len(), 12);
        assert!(found.iter().all(|item| matches!(
            &item.path,
            FilePath::UnixBytes(path) if path.starts_with(b"current-")
        )));
        let retiring = client
            .start_workspace_search(cate_desktop::FilesView::new(1), search("obsolete"))
            .unwrap();
        client.disconnect();
        let update = client
            .take_workspace_search_update(cate_desktop::FilesView::new(1))
            .expect("lost search update");
        assert_eq!(update.search, retiring);
        assert!(matches!(
            update.result,
            Err(WorkspaceSearchFailure::Disconnected)
        ));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_repository_review_loads_staged_summaries_and_one_selected_diff() {
    use cate_client::{DocumentConnectionState, RepositoryReview, ReviewDiffRows};
    use cate_desktop::LocalDocumentSession;
    use cate_model::ClientId;
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        fs::write(root.join("first.txt"), "first\n").unwrap();
        fs::write(root.join("second.txt"), "second\n").unwrap();
        git(root, &["add", "--", "first.txt", "second.txt"]);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut client = LocalDocumentSession::new(ClientId::new("repository-review").unwrap());
        client
            .connect(&config.runtime.socket(), declaration(92))
            .await
            .unwrap();
        while client.core().state() != DocumentConnectionState::Live {
            client.step().await.unwrap();
        }
        let mut review = RepositoryReview::default();
        review.set_comparison(repo::Comparison::Staged);
        assert!(client.step_repository_review(&mut review).await.unwrap());
        assert!(review.inventory_ready());
        assert_eq!(review.files().len(), 2);
        assert!(!client.step_repository_review(&mut review).await.unwrap());
        let first = FilePath::Utf8("first.txt".into());
        let second = FilePath::Utf8("second.txt".into());
        assert!(review.expand(&second));
        assert!(client.step_repository_review(&mut review).await.unwrap());
        let diff = review.diff(&second).unwrap();
        assert_eq!(
            diff.new,
            repo::DiffSide::Text {
                text: "second\n".into(),
            }
        );
        let rows = ReviewDiffRows::new(diff).unwrap().page(0).rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].old, None);
        let added = rows[0].new.unwrap();
        assert_eq!((added.number, added.text), (1, "second\n"));
        assert!(review.diff(&first).is_none());
        assert!(!client.step_repository_review(&mut review).await.unwrap());
        client.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn workspace_notifications_retain_quarantine_for_later_admitted_clients() {
    use cate_client::{DocumentConnectionState, ReconnectState, TrustState};
    use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
    use cate_model::{
        Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    };
    use cate_protocol::{
        DocumentCommandError, DocumentMutation, DocumentRpcResult, OperationKey,
        PersistenceProblem, document_rpc as document,
        notification_rpc::{self as notices, PollRequest, WorkspaceWarning},
    };
    use std::{io::Write, os::unix::fs::OpenOptionsExt};

    async fn desktop_warning(desktop: &mut LocalReconnectSession) -> notices::NotificationSnapshot {
        loop {
            if let Some(snapshot) = desktop.take_workspace_warnings() {
                return snapshot;
            }
            desktop.step().await.unwrap();
        }
    }

    async fn hold_notification_poll(peer: &mut Peer, request: &PollRequest) -> u64 {
        let first = peer.send::<notices::Poll>(request).await;
        let second = peer.send::<notices::Poll>(request).await;
        let (conflict, reply) = peer.receive().await;
        rejected(reply, RpcErrorCode::Conflict);
        assert!(conflict == first || conflict == second);
        if conflict == first { second } else { first }
    }

    run(async {
        let (_fixture, config) = config();
        let endpoint = config.acquire_local_endpoint().unwrap();
        let path = endpoint.paths().directory().join("document.json");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(b"{broken document")
            .unwrap();
        drop(endpoint);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let (stop, stopping) = oneshot::channel();
        let task = tokio::spawn(runtime.serve(async {
            let _ = stopping.await;
        }));
        let snapshot = |reply| {
            let Reply::Ok(value) = reply else {
                panic!("admitted workspace warning unavailable: {reply:?}");
            };
            notices::Poll::decode_output(value).unwrap()
        };
        let request = PollRequest { after: None };
        let mut visitor = Peer::open(&config, None, false).await;
        rejected(
            visitor.call::<notices::Poll>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        drop(visitor);

        let mut first = Peer::open(&config, Some(93), false).await;
        let warning = snapshot(first.call::<notices::Poll>(&request).await);
        assert_eq!(warning.cursor.revision, 1);
        assert_eq!(warning.warnings, [WorkspaceWarning::DocumentQuarantined]);
        drop(first);

        let mut desktop = LocalReconnectSession::new(
            LocalDocumentSession::new(ClientId::new("notification-desktop").unwrap()),
            config.runtime.socket(),
            cate_protocol::ClientDeclaration {
                public_key: vec![95],
                name: "notification desktop fixture".into(),
                features: vec![],
            },
        );
        desktop.enable_trust().unwrap();
        while !matches!(desktop.state(), ReconnectState::Live { .. }) {
            if desktop.session().core().state() == DocumentConnectionState::Live
                && desktop
                    .session()
                    .trust()
                    .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                desktop.decide_trust(false).unwrap();
            }
            desktop.step().await.unwrap();
        }
        assert!(desktop.workspace_warning_connection().is_some());
        assert!(desktop.agent_notification_connection().is_none());
        desktop.watch_workspace_warnings(true);
        assert_eq!(desktop_warning(&mut desktop).await, warning);

        let mut later = Peer::open(&config, Some(94), false).await;
        assert_eq!(
            snapshot(later.call::<notices::Poll>(&request).await),
            warning
        );
        assert!(!path.exists());
        let mut first = Peer::open(&config, Some(93), false).await;
        let after = PollRequest {
            after: Some(warning.cursor.clone()),
        };
        let active = hold_notification_poll(&mut first, &after).await;
        first
            .write
            .enqueue(&Frame::Control(Message::Cancel { id: active }))
            .unwrap();
        first.write.flush().await.unwrap();
        let (cancelled, reply) = first.receive().await;
        assert_eq!(cancelled, active);
        rejected(reply, RpcErrorCode::Cancelled);
        timeout(Duration::from_secs(2), async {
            loop {
                match first.call::<notices::Poll>(&request).await {
                    Reply::Error(error) if error.code == RpcErrorCode::Conflict => {
                        tokio::task::yield_now().await;
                    }
                    reply => {
                        assert_eq!(snapshot(reply), warning);
                        break;
                    }
                }
            }
        })
        .await
        .expect("cancelled notification poll must release the control slot");

        let live = hold_notification_poll(&mut first, &after).await;
        // An external file would be moved aside and replaced; a directory
        // in its place cannot be, so persistence blocks.
        fs::create_dir(&path).unwrap();
        let mutation = DocumentMutation {
            epoch: warning.cursor.epoch.clone(),
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("notification-writer").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![Operation::CreatePanel {
                    id: PanelId::new("notification-surface").unwrap(),
                    panel: Panel {
                        kind: PanelKind::Surface,
                        title: "Notification fixture".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("stack").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
        };
        let Reply::Ok(value) = later.call::<document::Apply>(&mutation).await else {
            panic!("workspace document apply unavailable");
        };
        let applied = document::Apply::decode_output(value).unwrap();
        assert!(
            matches!(applied, DocumentRpcResult::Value(_)),
            "{applied:?}"
        );
        let Reply::Ok(value) = later.call::<document::Flush>(&()).await else {
            panic!("workspace document flush unavailable");
        };
        assert!(matches!(
            document::Flush::decode_output(value).unwrap(),
            DocumentRpcResult::Rejected(
                DocumentCommandError::PersistenceFailure | DocumentCommandError::PersistenceBlocked
            )
        ));
        let (received, reply) = timeout(Duration::from_secs(2), first.receive())
            .await
            .unwrap();
        assert_eq!(received, live);
        let updated = snapshot(reply);
        assert_eq!(updated.cursor.revision, 2);
        assert_eq!(
            updated.warnings,
            [
                WorkspaceWarning::DocumentQuarantined,
                WorkspaceWarning::DocumentPersistenceBlocked {
                    problem: PersistenceProblem::Io
                },
            ]
        );
        assert_eq!(
            snapshot(later.call::<notices::Poll>(&request).await),
            updated
        );
        assert_eq!(desktop_warning(&mut desktop).await, updated);
        assert!(path.is_dir());

        fs::remove_dir(&path).unwrap();
        let Reply::Ok(value) = later.call::<document::Flush>(&()).await else {
            panic!("workspace document flush unavailable after clearing the obstruction");
        };
        assert_eq!(
            document::Flush::decode_output(value).unwrap(),
            DocumentRpcResult::Value(1)
        );
        let recovered = desktop_warning(&mut desktop).await;
        assert_eq!(recovered.cursor.epoch, warning.cursor.epoch);
        assert_eq!(recovered.cursor.revision, updated.cursor.revision + 1);
        assert_eq!(recovered.warnings, [WorkspaceWarning::DocumentQuarantined]);
        assert_eq!(
            snapshot(later.call::<notices::Poll>(&request).await),
            recovered
        );
        assert!(path.is_file());

        drop(desktop);
        drop(first);
        drop(later);
        stop.send(()).unwrap();
        task.await.unwrap().unwrap();
    });
}

#[test]
fn admitted_index_edits_preserve_unrelated_entries_and_require_exact_observation() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    async fn prepare(peer: &mut Peer, request: &repo::IndexEditRequest) -> repo::IndexEditPlan {
        let reply = peer.call::<repo::PrepareIndexEdit>(request).await;
        let Reply::Ok(value) = reply else {
            panic!("prepare index edit failed: {reply:?}")
        };
        repo::PrepareIndexEdit::decode_output(value).unwrap()
    }

    run(async {
        for format in ["--object-format=sha1", "--object-format=sha256"] {
            let (_fixture, config) = config();
            let root = config.runtime.workspace();
            git(root, &["init", "-b", "main", format]);
            fs::write(root.join("tracked"), b"base\n").unwrap();
            fs::write(root.join("other"), b"other base\n").unwrap();
            fs::write(root.join(".gitattributes"), b"tracked text eol=lf\n").unwrap();
            git(root, &["add", "--", ".gitattributes", "tracked", "other"]);
            git(
                root,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "tracked",
                ],
            );
            git(root, &["update-index", "--index-version=4"]);
            fs::write(root.join("other"), b"unrelated staged\n").unwrap();
            git(root, &["add", "--", "other"]);
            fs::write(root.join("tracked"), b"first\r\n").unwrap();
            let unrelated = git_bytes(root, &["ls-files", "--stage", "--", "other"]);
            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(84), false).await;
            let mut request = repo::IndexEditRequest {
                checkout: None,
                path: FilePath::Utf8("tracked".into()),
                previous_path: None,
                edit: repo::IndexEdit::Stage,
            };
            rejected(
                peer.call::<repo::PrepareIndexEdit>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let plan = prepare(&mut peer, &request).await;
            fs::write(root.join("tracked"), b"later\r\n").unwrap();
            rejected(
                peer.call::<repo::ApplyIndexEdit>(&plan).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(git_bytes(root, &["show", ":tracked"]), b"base\n");
            let plan = prepare(&mut peer, &request).await;
            let lock = root.join(".git/index.lock");
            fs::write(&lock, b"other writer").unwrap();
            rejected(
                peer.call::<repo::ApplyIndexEdit>(&plan).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(&lock).unwrap(), b"other writer");
            fs::remove_file(lock).unwrap();
            let reply = peer.call::<repo::ApplyIndexEdit>(&plan).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            assert_eq!(git_bytes(root, &["show", ":tracked"]), b"later\n");
            assert_eq!(fs::read(root.join("tracked")).unwrap(), b"later\r\n");
            assert_eq!(
                git_bytes(root, &["ls-files", "--stage", "--", "other"]),
                unrelated
            );
            assert_eq!(
                &fs::read(root.join(".git/index")).unwrap()[4..8],
                &4u32.to_be_bytes()
            );

            request.edit = repo::IndexEdit::Unstage;
            let plan = prepare(&mut peer, &request).await;
            let reply = peer.call::<repo::ApplyIndexEdit>(&plan).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            assert_eq!(git_bytes(root, &["show", ":tracked"]), b"base\n");
            assert_eq!(fs::read(root.join("tracked")).unwrap(), b"later\r\n");
            assert_eq!(
                git_bytes(root, &["ls-files", "--stage", "--", "other"]),
                unrelated
            );

            request.edit = repo::IndexEdit::Stage;
            fs::remove_file(root.join("tracked")).unwrap();
            let plan = prepare(&mut peer, &request).await;
            let reply = peer.call::<repo::ApplyIndexEdit>(&plan).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            assert!(git_bytes(root, &["ls-files", "--", "tracked"]).is_empty());
            request.edit = repo::IndexEdit::Unstage;
            let plan = prepare(&mut peer, &request).await;
            let reply = peer.call::<repo::ApplyIndexEdit>(&plan).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            assert_eq!(git_bytes(root, &["show", ":tracked"]), b"base\n");
            assert!(!root.join("tracked").exists());

            let head_plan = prepare(&mut peer, &request).await;
            let before_head = fs::read(root.join(".git/index")).unwrap();
            let next = git_bytes(
                root,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit-tree",
                    "HEAD^{tree}",
                    "-p",
                    "HEAD",
                    "-m",
                    "same tree",
                ],
            );
            let next = std::str::from_utf8(&next).unwrap().trim();
            git(root, &["update-ref", "HEAD", next]);
            rejected(
                peer.call::<repo::ApplyIndexEdit>(&head_plan).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), before_head);

            request.path = FilePath::Utf8("new-file".into());
            request.edit = repo::IndexEdit::Stage;
            fs::write(root.join("new-file"), b"new native bytes\0").unwrap();
            let plan = prepare(&mut peer, &request).await;
            let reply = peer.call::<repo::ApplyIndexEdit>(&plan).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            assert_eq!(
                git_bytes(root, &["show", ":new-file"]),
                b"new native bytes\0"
            );
            request.edit = repo::IndexEdit::Unstage;
            let plan = prepare(&mut peer, &request).await;
            let reply = peer.call::<repo::ApplyIndexEdit>(&plan).await;
            assert!(matches!(reply, Reply::Ok(_)), "{reply:?}");
            assert!(git_bytes(root, &["ls-files", "--", "new-file"]).is_empty());
            assert_eq!(
                fs::read(root.join("new-file")).unwrap(),
                b"new native bytes\0"
            );
            stop.send(()).unwrap();
            task.await.unwrap();
        }
    });
}

#[test]
fn admitted_index_rename_edits_move_both_paths_atomically() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        for format in ["--object-format=sha1", "--object-format=sha256"] {
            let (_fixture, config) = config();
            let root = config.runtime.workspace();
            let old = "tracked.txt";
            let new = "folder/naïve file.txt";
            let other = "other.txt";
            let body = b"the same content at a new path\n";
            git(root, &["init", "-b", "main", format]);
            fs::write(root.join(old), body).unwrap();
            fs::write(root.join(other), b"original content\n").unwrap();
            git(root, &["add", "--", old, other]);
            git(
                root,
                &[
                    "-c",
                    "user.name=Cate Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "original paths",
                ],
            );
            git(root, &["update-index", "--index-version=4"]);
            fs::create_dir(root.join("folder")).unwrap();
            fs::rename(root.join(old), root.join(new)).unwrap();
            fs::write(root.join(other), b"independently staged content\n").unwrap();
            git(root, &["add", "--", other]);
            fs::write(root.join("impostor.txt"), b"unpaired content\n").unwrap();
            let unrelated = git_bytes(root, &["ls-files", "--stage", "--", other]);
            let index_path = root.join(".git/index");
            let before_stage = fs::read(&index_path).unwrap();

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(85), false).await;
            let mut edit = repo::IndexEditRequest {
                checkout: None,
                path: FilePath::Utf8(new.into()),
                previous_path: Some(FilePath::Utf8(old.into())),
                edit: repo::IndexEdit::Stage,
            };
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let expected = repo::ChangedFile {
                path: edit.path.clone(),
                previous_path: edit.previous_path.clone(),
                kind: repo::ChangeKind::Renamed,
            };
            let working = output::<repo::ChangedFiles>(
                peer.call::<repo::ChangedFiles>(&repo::Comparison::Working)
                    .await,
            );
            assert!(working.contains(&expected), "{working:?}");

            let impostor = repo::IndexEditRequest {
                path: FilePath::Utf8("impostor.txt".into()),
                ..edit.clone()
            };
            rejected(
                peer.call::<repo::PrepareIndexEdit>(&impostor).await,
                RpcErrorCode::Conflict,
            );
            let stale =
                output::<repo::PrepareIndexEdit>(peer.call::<repo::PrepareIndexEdit>(&edit).await);
            fs::write(root.join(new), b"different content after preparation\n").unwrap();
            rejected(
                peer.call::<repo::ApplyIndexEdit>(&stale).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(&index_path).unwrap(), before_stage);
            fs::write(root.join(new), body).unwrap();

            let stale =
                output::<repo::PrepareIndexEdit>(peer.call::<repo::PrepareIndexEdit>(&edit).await);
            fs::write(root.join(old), b"recreated source\n").unwrap();
            rejected(
                peer.call::<repo::ApplyIndexEdit>(&stale).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(&index_path).unwrap(), before_stage);
            assert_eq!(fs::read(root.join(old)).unwrap(), b"recreated source\n");
            fs::remove_file(root.join(old)).unwrap();

            let stage =
                output::<repo::PrepareIndexEdit>(peer.call::<repo::PrepareIndexEdit>(&edit).await);
            let side = repo::DiffSide::Text {
                text: std::str::from_utf8(body).unwrap().into(),
            };
            assert_eq!(stage.diff.old, side);
            assert_eq!(stage.diff.new, side);
            output::<repo::ApplyIndexEdit>(peer.call::<repo::ApplyIndexEdit>(&stage).await);
            assert_eq!(
                git_bytes(root, &["ls-files", "-z", "--", old, new]),
                [new.as_bytes(), b"\0"].concat()
            );
            assert_eq!(git_bytes(root, &["show", &format!(":{new}")]), body);
            assert_eq!(
                git_bytes(root, &["ls-files", "--stage", "--", other]),
                unrelated
            );
            assert_eq!(fs::read(root.join(new)).unwrap(), body);
            assert!(!root.join(old).exists());

            let staged = output::<repo::ChangedFiles>(
                peer.call::<repo::ChangedFiles>(&repo::Comparison::Staged)
                    .await,
            );
            assert!(staged.contains(&expected), "{staged:?}");
            edit.edit = repo::IndexEdit::Unstage;
            let unstage =
                output::<repo::PrepareIndexEdit>(peer.call::<repo::PrepareIndexEdit>(&edit).await);
            output::<repo::ApplyIndexEdit>(peer.call::<repo::ApplyIndexEdit>(&unstage).await);
            assert_eq!(
                git_bytes(root, &["ls-files", "-z", "--", old, new]),
                [old.as_bytes(), b"\0"].concat()
            );
            assert_eq!(git_bytes(root, &["show", &format!(":{old}")]), body);
            assert_eq!(
                git_bytes(root, &["ls-files", "--stage", "--", other]),
                unrelated
            );
            assert_eq!(&fs::read(&index_path).unwrap()[4..8], &4u32.to_be_bytes());
            assert_eq!(fs::read(root.join(new)).unwrap(), body);
            assert!(!root.join(old).exists());

            stop.send(()).unwrap();
            task.await.unwrap();
        }
    });
}

#[test]
fn admitted_repository_discard_restores_only_the_observed_working_file() {
    use cate_model::TextEdit;
    use cate_protocol::{file_rpc::text, repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let path = "tracked.txt";
        let file = root.join(path);
        let sibling = root.join("new file.txt");
        let outside = fixture.root().join("outside");
        git(root, &["init", "-b", "main"]);
        fs::write(&file, b"base\n").unwrap();
        git(root, &["add", "--", path]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        );
        fs::write(&file, b"staged\n").unwrap();
        git(root, &["add", "--", path]);
        let staged_oid =
            String::from_utf8(git_bytes(root, &["rev-parse", ":tracked.txt"])).unwrap();
        let head_oid =
            String::from_utf8(git_bytes(root, &["rev-parse", "HEAD:tracked.txt"])).unwrap();
        fs::write(&file, b"working\n").unwrap();
        fs::write(&sibling, b"untracked\n").unwrap();
        fs::write(&outside, b"outside\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(101), false).await;
        let request = repo::DiscardRequest {
            checkout: None,
            path: FilePath::Utf8(path.into()),
        };
        rejected(
            peer.call::<repo::PrepareDiscard>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        let untracked = repo::DiscardRequest {
            path: FilePath::Utf8("new file.txt".into()),
            ..request.clone()
        };
        rejected(
            peer.call::<repo::PrepareDiscard>(&untracked).await,
            RpcErrorCode::InvalidRequest,
        );
        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        assert_eq!(plan.request, request);
        assert_eq!(
            plan.diff.old,
            repo::DiffSide::Text {
                text: "staged\n".into()
            }
        );
        assert_eq!(
            plan.diff.new,
            repo::DiffSide::Text {
                text: "working\n".into()
            }
        );
        assert_eq!(fs::read(&file).unwrap(), b"working\n");

        // Change only the index after preparing, leaving the working identity intact.
        git(
            root,
            &[
                "update-index",
                "--cacheinfo",
                &format!("100644,{},{}", head_oid.trim(), path),
            ],
        );
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&file).unwrap(), b"working\n");
        assert_eq!(git_bytes(root, &["show", ":tracked.txt"]), b"base\n");
        git(
            root,
            &[
                "update-index",
                "--cacheinfo",
                &format!("100644,{},{}", staged_oid.trim(), path),
            ],
        );

        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        fs::write(&file, b"newer working\n").unwrap();
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&file).unwrap(), b"newer working\n");

        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        fs::remove_file(&file).unwrap();
        symlink(&outside, &file).unwrap();
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert!(fs::symlink_metadata(&file).unwrap().is_symlink());
        assert_eq!(fs::read(&outside).unwrap(), b"outside\n");
        fs::remove_file(&file).unwrap();
        fs::write(&file, b"working\n").unwrap();

        git(root, &["config", "core.autocrlf", "true"]);
        rejected(
            peer.call::<repo::PrepareDiscard>(&request).await,
            RpcErrorCode::InvalidRequest,
        );
        assert_eq!(fs::read(&file).unwrap(), b"working\n");
        git(root, &["config", "--unset", "core.autocrlf"]);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let index = fs::read(root.join(".git/index")).unwrap();
        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        ok::<repo::ApplyDiscard>(&mut peer, &plan).await;
        assert_eq!(fs::read(&file).unwrap(), b"staged\n");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read(&sibling).unwrap(), b"untracked\n");

        let moved = root.join("moved.txt");
        fs::rename(&file, &moved).unwrap();
        let rename = repo::DiscardRequest {
            path: FilePath::Utf8("moved.txt".into()),
            ..request.clone()
        };
        rejected(
            peer.call::<repo::PrepareDiscard>(&rename).await,
            RpcErrorCode::InvalidRequest,
        );
        assert_eq!(fs::read(&moved).unwrap(), b"staged\n");
        assert!(!file.exists());
        fs::rename(&moved, &file).unwrap();

        fs::write(&file, b"working again\n").unwrap();
        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        let head = ok::<rpc::OpenText>(
            &mut peer,
            &text::Open {
                path: request.path.clone(),
            },
        )
        .await;
        let edit = ok::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 0,
                    delete_bytes: 0,
                    insert: "draft ".into(),
                },
            },
        )
        .await;
        assert!(edit.dirty);
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&file).unwrap(), b"working again\n");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        let retained = ok::<rpc::TextHead>(
            &mut peer,
            &text::Buffer {
                buffer: head.buffer,
            },
        )
        .await;
        assert_eq!(retained.version, edit.version);
        assert!(retained.dirty);

        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_repository_discard_recreates_only_a_still_absent_tracked_file() {
    use cate_model::TextEdit;
    use cate_protocol::{file_rpc::text, repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let path = "nested/tracked.sh";
        let file = root.join(path);
        let parent = file.parent().unwrap();
        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(parent).unwrap();
        init_git(root);
        fs::write(&file, b"staged executable\n").unwrap();
        git(root, &["add", "--chmod=+x", "--", path]);
        let index = fs::read(root.join(".git/index")).unwrap();
        fs::remove_file(&file).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(102), false).await;
        let request = repo::DiscardRequest {
            checkout: None,
            path: FilePath::Utf8(path.into()),
        };
        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        assert_eq!(plan.request, request);
        assert_eq!(
            plan.diff.old,
            repo::DiffSide::Text {
                text: "staged executable\n".into()
            }
        );
        assert_eq!(plan.diff.new, repo::DiffSide::Missing);
        assert!(!file.exists());

        fs::write(&file, b"concurrent destination\n").unwrap();
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&file).unwrap(), b"concurrent destination\n");
        fs::remove_file(&file).unwrap();

        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        let parked = root.join("parked");
        fs::rename(parent, &parked).unwrap();
        symlink(&outside, parent).unwrap();
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert!(fs::symlink_metadata(parent).unwrap().is_symlink());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        fs::remove_file(parent).unwrap();
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert!(!parent.exists());
        fs::create_dir(parent).unwrap();
        rejected(
            peer.call::<repo::ApplyDiscard>(&plan).await,
            RpcErrorCode::Conflict,
        );
        assert!(!file.exists());

        let plan = ok::<repo::PrepareDiscard>(&mut peer, &request).await;
        ok::<repo::ApplyDiscard>(&mut peer, &plan).await;
        assert_eq!(fs::read(&file).unwrap(), b"staged executable\n");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);

        let open = text::Open {
            path: request.path.clone(),
        };
        let head = ok::<rpc::OpenText>(&mut peer, &open).await;
        let edited = ok::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 0,
                    delete_bytes: 0,
                    insert: "draft ".into(),
                },
            },
        )
        .await;
        fs::remove_file(&file).unwrap();
        rejected(
            peer.call::<repo::PrepareDiscard>(&request).await,
            RpcErrorCode::Conflict,
        );
        drop(trust);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(102), false).await;
        rejected(
            peer.call::<repo::PrepareDiscard>(&request).await,
            RpcErrorCode::Conflict,
        );
        let retained = ok::<rpc::OpenText>(&mut peer, &open).await;
        assert_eq!(retained.version, edited.version);
        assert!(retained.dirty);
        assert_eq!(retained.disk_observation, text::DiskObservation::Missing);
        assert!(!file.exists());
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);

        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_combined_diff_keeps_both_patches_when_the_net_change_cancels() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let path = FilePath::Utf8("partly staged.txt".into());
        let file = root.join("partly staged.txt");
        let head = "base\n";
        let staged = "base\nstaged marker\n";
        let working = "base\nstaged marker\nworking marker\n";
        git(root, &["init", "-b", "main"]);
        fs::write(&file, head).unwrap();
        git(root, &["add", "--", "partly staged.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        );
        fs::write(&file, staged).unwrap();
        git(root, &["add", "--", "partly staged.txt"]);
        fs::write(&file, working).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(86), false).await;
        let row = |area| repo::FileStatus {
            path: path.clone(),
            previous_path: None,
            area,
            kind: repo::ChangeKind::Modified,
        };
        let request = repo::CombinedDiffRequest {
            checkout: None,
            staged: Some(row(repo::ChangeArea::Staged)),
            working: Some(row(repo::ChangeArea::Working)),
        };
        rejected(
            peer.call::<repo::CombinedDiff>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let status = output::<repo::Status>(peer.call::<repo::Status>(&()).await);
        assert_eq!(status.changes.len(), 2);
        assert!(status.changes.contains(request.staged.as_ref().unwrap()));
        assert!(status.changes.contains(request.working.as_ref().unwrap()));

        let text = |text: &str| repo::DiffSide::Text { text: text.into() };
        let expanded =
            output::<repo::CombinedDiff>(peer.call::<repo::CombinedDiff>(&request).await);
        let staged_patch = expanded.staged.unwrap();
        let working_patch = expanded.working.unwrap();
        assert_eq!(staged_patch.old, text(head));
        assert_eq!(staged_patch.new, text(staged));
        assert_eq!(working_patch.old, staged_patch.new);
        assert_eq!(working_patch.new, text(working));
        assert_eq!(
            expanded.net,
            Some(repo::DiffLineCounts {
                additions: 2,
                deletions: 0
            })
        );

        fs::write(&file, head).unwrap();
        let status = output::<repo::Status>(peer.call::<repo::Status>(&()).await);
        assert_eq!(status.changes.len(), 2);
        assert!(status.changes.contains(request.staged.as_ref().unwrap()));
        assert!(status.changes.contains(request.working.as_ref().unwrap()));
        let canceled =
            output::<repo::CombinedDiff>(peer.call::<repo::CombinedDiff>(&request).await);
        let canceled_working = canceled.working.unwrap();
        assert_eq!(canceled.staged, Some(staged_patch.clone()));
        assert_eq!(canceled_working.old, text(staged));
        assert_eq!(canceled_working.new, text(head));
        assert_eq!(
            canceled.net,
            Some(repo::DiffLineCounts {
                additions: 0,
                deletions: 0
            })
        );

        let edit = |edit| repo::IndexEditRequest {
            checkout: None,
            path: path.clone(),
            previous_path: None,
            edit,
        };
        let stage = output::<repo::PrepareIndexEdit>(
            peer.call::<repo::PrepareIndexEdit>(&edit(repo::IndexEdit::Stage))
                .await,
        );
        let unstage = output::<repo::PrepareIndexEdit>(
            peer.call::<repo::PrepareIndexEdit>(&edit(repo::IndexEdit::Unstage))
                .await,
        );
        assert_eq!(stage.diff, canceled_working);
        assert_eq!(unstage.diff, staged_patch);
        output::<repo::ApplyIndexEdit>(peer.call::<repo::ApplyIndexEdit>(&stage).await);
        rejected(
            peer.call::<repo::ApplyIndexEdit>(&unstage).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            git_bytes(root, &["show", ":partly staged.txt"]),
            head.as_bytes()
        );
        assert_eq!(fs::read(&file).unwrap(), head.as_bytes());
        assert!(
            output::<repo::Status>(peer.call::<repo::Status>(&()).await)
                .changes
                .is_empty()
        );

        git(root, &["mv", "--", "partly staged.txt", "index name.txt"]);
        fs::rename(root.join("index name.txt"), root.join("working name.txt")).unwrap();
        let status = output::<repo::Status>(peer.call::<repo::Status>(&()).await);
        let staged_rename = repo::FileStatus {
            path: FilePath::Utf8("index name.txt".into()),
            previous_path: Some(path),
            area: repo::ChangeArea::Staged,
            kind: repo::ChangeKind::Renamed,
        };
        let working_rename = repo::FileStatus {
            path: FilePath::Utf8("working name.txt".into()),
            previous_path: Some(staged_rename.path.clone()),
            area: repo::ChangeArea::Working,
            kind: repo::ChangeKind::Renamed,
        };
        assert_eq!(status.changes.len(), 2);
        assert!(status.changes.contains(&staged_rename));
        assert!(status.changes.contains(&working_rename));
        assert_eq!(
            output::<repo::CombinedStatus>(
                peer.call::<repo::CombinedStatus>(&repo::CombinedStatusRequest {
                    checkout: None,
                    ignore_whitespace: false
                })
                .await
            )
            .rows,
            [repo::CombinedStatusRow {
                index_path: staged_rename.path.clone(),
                staged: Some(staged_rename.clone()),
                working: Some(working_rename.clone()),
                net: Some(repo::DiffLineCounts {
                    additions: 0,
                    deletions: 0
                }),
            }]
        );
        let renamed = output::<repo::CombinedDiff>(
            peer.call::<repo::CombinedDiff>(&repo::CombinedDiffRequest {
                checkout: None,
                staged: Some(staged_rename),
                working: Some(working_rename),
            })
            .await,
        );
        let unchanged = repo::FileDiff {
            old: text(head),
            new: text(head),
            hunks: Some(Vec::new()),
        };
        assert_eq!(renamed.staged, Some(unchanged.clone()));
        assert_eq!(renamed.working, Some(unchanged));
        assert_eq!(
            renamed.net,
            Some(repo::DiffLineCounts {
                additions: 0,
                deletions: 0,
            })
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_combined_inventory_retains_partly_staged_rows_and_reports_net_counts() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    async fn inventory(peer: &mut Peer) -> repo::CombinedRepositoryStatus {
        let Reply::Ok(value) = peer
            .call::<repo::CombinedStatus>(&repo::CombinedStatusRequest {
                checkout: None,
                ignore_whitespace: false,
            })
            .await
        else {
            panic!("expected combined repository inventory");
        };
        repo::CombinedStatus::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let tracked = root.join("tracked.txt");
        let untracked = root.join("new file.txt");
        git(root, &["init", "-b", "main"]);
        fs::write(&tracked, "base\n").unwrap();
        git(root, &["add", "--", "tracked.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        );
        fs::write(&tracked, "base\nstaged\n").unwrap();
        git(root, &["add", "--", "tracked.txt"]);
        fs::write(&tracked, "base\nstaged\nworking\n").unwrap();
        fs::write(&untracked, "new\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(88), false).await;
        rejected(
            peer.call::<repo::CombinedStatus>(&repo::CombinedStatusRequest {
                checkout: None,
                ignore_whitespace: false,
            })
            .await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        let tracked_path = FilePath::Utf8("tracked.txt".into());
        let untracked_path = FilePath::Utf8("new file.txt".into());
        let net = |additions| {
            Some(repo::DiffLineCounts {
                additions,
                deletions: 0,
            })
        };
        let mixed = inventory(&mut peer).await;
        assert!(mixed.repository_present);
        assert!(mixed.head.is_some());
        assert_eq!(mixed.rows.len(), 2);
        let tracked_row = mixed
            .rows
            .iter()
            .find(|row| row.index_path == tracked_path)
            .unwrap();
        let untracked_row = mixed
            .rows
            .iter()
            .find(|row| row.index_path == untracked_path)
            .unwrap();
        assert_eq!(
            tracked_row.staged.as_ref().unwrap().kind,
            repo::ChangeKind::Modified
        );
        assert_eq!(
            tracked_row.working.as_ref().unwrap().kind,
            repo::ChangeKind::Modified
        );
        assert_eq!(tracked_row.net, net(2));
        assert!(untracked_row.staged.is_none());
        assert_eq!(
            untracked_row.working.as_ref().unwrap().kind,
            repo::ChangeKind::Untracked
        );
        assert_eq!(untracked_row.net, net(1));

        fs::remove_file(&untracked).unwrap();
        fs::write(&tracked, "staged\n").unwrap();
        git(root, &["add", "--", "tracked.txt"]);
        fs::write(&tracked, "base\n").unwrap();
        let canceled = inventory(&mut peer).await;
        let [canceled] = canceled.rows.as_slice() else {
            panic!("the canceled comparison should retain the single partly staged row");
        };
        assert_eq!(canceled.index_path, tracked_path);
        assert_eq!(canceled.staged, tracked_row.staged);
        assert_eq!(canceled.working, tracked_row.working);
        assert_eq!(canceled.net, net(0));

        fs::write(&untracked, b"binary\0content").unwrap();
        let with_binary = inventory(&mut peer).await;
        assert_eq!(with_binary.rows.len(), 2);
        assert!(with_binary.rows.contains(canceled));
        let binary = with_binary
            .rows
            .iter()
            .find(|row| row.index_path == untracked_path)
            .unwrap();
        assert_eq!(
            binary.working.as_ref().unwrap().kind,
            repo::ChangeKind::Untracked
        );
        assert!(binary.net.is_none());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_combined_inventory_ignores_whitespace_without_changing_patch_inputs() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        git(root, &["config", "core.filemode", "true"]);
        for (name, text) in [
            ("canceled", b"base\n".as_slice()),
            ("whitespace", b"indent\n"),
            ("substantive", b"same text\nold\n"),
            ("binary", b"old\0"),
            ("mode", b"mode\n"),
            ("old-name", b"unique rename content\n"),
        ] {
            fs::write(root.join(name), text).unwrap();
        }
        fs::write(
            root.join("large"),
            vec![b'a'; repo::MAX_DIFF_SIDE_BYTES + 1],
        )
        .unwrap();
        git(root, &["add", "--", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        );
        fs::write(root.join("canceled"), "staged change\n").unwrap();
        fs::write(root.join("whitespace"), "  indent\n").unwrap();
        fs::write(root.join("substantive"), "same  text\nmiddle\n").unwrap();
        git(
            root,
            &["add", "--", "canceled", "whitespace", "substantive"],
        );
        fs::write(root.join("canceled"), "base\n").unwrap();
        fs::write(root.join("whitespace"), "\tindent\r\n").unwrap();
        fs::write(root.join("substantive"), "sametext\nnew\n").unwrap();
        fs::write(root.join("binary"), b"new\0").unwrap();
        fs::write(root.join("mode"), "mo de\n").unwrap();
        fs::set_permissions(root.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            root.join("large"),
            vec![b'b'; repo::MAX_DIFF_SIDE_BYTES + 1],
        )
        .unwrap();
        git(root, &["mv", "--", "old-name", "new-name"]);
        fs::write(root.join("untracked"), " \t\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(88), false).await;
        let inventory = |ignore_whitespace| repo::CombinedStatusRequest {
            checkout: None,
            ignore_whitespace,
        };
        rejected(
            peer.call::<repo::CombinedStatus>(&inventory(true)).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        let raw = output::<repo::CombinedStatus>(
            peer.call::<repo::CombinedStatus>(&inventory(false)).await,
        );
        let filtered = output::<repo::CombinedStatus>(
            peer.call::<repo::CombinedStatus>(&inventory(true)).await,
        );
        assert!(filtered.valid());
        assert_eq!(filtered.head, raw.head);
        assert_eq!(raw.rows.len(), 8);
        let expected: Vec<_> = [
            "binary",
            "large",
            "mode",
            "new-name",
            "substantive",
            "untracked",
        ]
        .map(|path| FilePath::Utf8(path.into()))
        .into();
        assert_eq!(
            filtered
                .rows
                .iter()
                .map(|row| row.index_path.clone())
                .collect::<Vec<_>>(),
            expected
        );
        for row in &filtered.rows {
            let raw_row = raw
                .rows
                .iter()
                .find(|raw| raw.index_path == row.index_path)
                .unwrap();
            assert_eq!(
                (&row.staged, &row.working),
                (&raw_row.staged, &raw_row.working)
            );
        }
        let substantive = &filtered.rows[4];
        let counts = |lines| {
            Some(repo::DiffLineCounts {
                additions: lines,
                deletions: lines,
            })
        };
        assert_eq!(substantive.net, counts(1));
        let patch = output::<repo::CombinedDiff>(
            peer.call::<repo::CombinedDiff>(&repo::CombinedDiffRequest {
                checkout: None,
                staged: substantive.staged.clone(),
                working: substantive.working.clone(),
            })
            .await,
        );
        let text = |text: &str| repo::DiffSide::Text { text: text.into() };
        let staged = patch.staged.unwrap();
        let working = patch.working.unwrap();
        assert_eq!(staged.old, text("same text\nold\n"));
        assert_eq!(staged.new, text("same  text\nmiddle\n"));
        assert_eq!(working.old, staged.new);
        assert_eq!(working.new, text("sametext\nnew\n"));
        assert_eq!(patch.net, counts(2));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

fn configure_commit_identity(root: &Path) {
    git(root, &["config", "--local", "user.name", "Cate Fixture"]);
    git(
        root,
        &["config", "--local", "user.email", "fixture@example.invalid"],
    );
}

fn assert_commit_reflog(path: &Path, previous: &[u8], old: &str, new: &str, subject: &str) {
    let bytes = fs::read(path).unwrap();
    let appended = bytes
        .strip_prefix(previous)
        .expect("preserved reflog history");
    let entry = std::str::from_utf8(appended).unwrap();
    let (metadata, message) = entry.split_once('\t').expect("Git reflog entry");
    assert!(metadata.starts_with(&format!(
        "{old} {new} Cate Fixture <fixture@example.invalid> "
    )));
    assert_eq!(message, format!("{subject}\n"));
}

fn write_device_git_config(config: &EngineConfig, bytes: &[u8]) -> std::path::PathBuf {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};

    cate_foundation::prepare_private_directory(&config.data.device).unwrap();
    let path = config.data.device.join("git-config");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
    path
}

#[test]
fn admitted_commit_signs_the_reviewed_index_with_the_host_ssh_key() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            write_device_git_config(
            &config,
            b"[commit]\ngpgSign = true\n[gpg]\nformat = ssh\n[user]\nsigningkey = git-signing-key\n",
        );
            let key = config.data.device.join("git-signing-key");
            let tracked = root.join("note.txt");
            let index = root.join(".git/index");
            let branch = root.join(".git/refs/heads/main");
            fs::write(&tracked, b"signed staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&tracked, b"different working bytes\n").unwrap();
            let staged_index = fs::read(&index).unwrap();

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut peer = Peer::open(&config, Some(98), false).await;
            let selected = repo::CommitPreparationRequest { checkout: None };
            let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
            assert_eq!(preparation.head, None);
            assert_eq!(preparation.staged_files, 1);
            let request = repo::CreateCommitRequest {
                preparation,
                message: "Sign the exact staged commit".into(),
            };
            rejected(
                peer.call::<repo::CreateCommit>(&request).await,
                RpcErrorCode::Conflict,
            );
            assert!(!branch.exists());
            assert_eq!(fs::read(&index).unwrap(), staged_index);

            let generated = std::process::Command::new("/usr/bin/ssh-keygen")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .current_dir(fixture.root())
                .args([
                    "-q",
                    "-t",
                    "ed25519",
                    "-N",
                    "",
                    "-C",
                    "discardable-fixture",
                    "-f",
                ])
                .arg(&key)
                .output()
                .unwrap();
            assert!(generated.status.success(), "generate disposable SSH key");
            let public = fs::read_to_string(key.with_extension("pub")).unwrap();
            let allowed_signers = fixture.root().join("allowed-signers");
            fs::write(
                &allowed_signers,
                format!(
                    "fixture@example.invalid namespaces=\"git\" {}\n",
                    public.trim_end()
                ),
            )
            .unwrap();
            let allowed_config =
                format!("gpg.ssh.allowedSignersFile={}", allowed_signers.display());

            fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
            rejected(
                peer.call::<repo::CreateCommit>(&request).await,
                RpcErrorCode::Conflict,
            );
            assert!(!branch.exists());
            assert_eq!(fs::read(&index).unwrap(), staged_index);
            fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();

            git(root, &["config", "--local", "user.signingkey", "other-key"]);
            let unsupported_key = repo::CreateCommitRequest {
                preparation: ok::<repo::PrepareCommit>(&mut peer, &selected).await,
                ..request.clone()
            };
            rejected(
                peer.call::<repo::CreateCommit>(&unsupported_key).await,
                RpcErrorCode::Conflict,
            );
            assert!(!branch.exists());
            assert_eq!(fs::read(&index).unwrap(), staged_index);
            git(root, &["config", "--local", "--unset", "user.signingkey"]);

            let request = repo::CreateCommitRequest {
                preparation: ok::<repo::PrepareCommit>(&mut peer, &selected).await,
                ..request
            };
            let signed = ok::<repo::CreateCommit>(&mut peer, &request).await;
            git(
                root,
                &[
                    "-c",
                    "gpg.format=ssh",
                    "-c",
                    &allowed_config,
                    "verify-commit",
                    &signed.commit,
                ],
            );
            assert_eq!(
                git_bytes(
                    root,
                    &[
                        "show",
                        "-s",
                        "--format=%an <%ae>%n%cn <%ce>",
                        &signed.commit
                    ]
                ),
                b"Cate Fixture <fixture@example.invalid>\nCate Fixture <fixture@example.invalid>\n"
            );
            assert_eq!(
                git_bytes(root, &["show", "HEAD:note.txt"]),
                b"signed staged bytes\n"
            );
            assert_eq!(fs::read(&index).unwrap(), staged_index);
            assert_eq!(fs::read(&tracked).unwrap(), b"different working bytes\n");
            rejected(
                peer.call::<repo::CreateCommit>(&request).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", "HEAD"]),
                format!("{}\n", signed.commit).as_bytes()
            );

            git(root, &["config", "--local", "commit.gpgSign", "false"]);
            fs::remove_file(key).unwrap();
            git(root, &["add", "--", "note.txt"]);
            let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
            let unsigned = ok::<repo::CreateCommit>(
                &mut peer,
                &repo::CreateCommitRequest {
                    preparation,
                    message: "Explicit local unsigned override".into(),
                },
            )
            .await;
            let unsigned_commit = git_bytes(root, &["cat-file", "commit", &unsigned.commit]);
            let (headers, _) = std::str::from_utf8(&unsigned_commit)
                .unwrap()
                .split_once("\n\n")
                .unwrap();
            assert!(!headers.lines().any(|line| line.starts_with("gpgsig")));
            assert_eq!(
                git_bytes(root, &["show", "HEAD:note.txt"]),
                b"different working bytes\n"
            );
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
#[ignore = "requires an injected GnuPG executable and a disposable OpenPGP keyring"]
fn admitted_commit_signs_the_reviewed_index_with_the_host_openpgp_key() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::{os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

    struct GpgHome {
        directory: PathBuf,
        program: PathBuf,
    }

    impl GpgHome {
        fn command(&self) -> Command {
            let mut command = Command::new(&self.program);
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .args(["--no-options", "--batch", "--no-tty", "--homedir"])
                .arg(&self.directory);
            command
        }

        fn generate(&self, identity: &str) -> String {
            let generated = self
                .command()
                .args([
                    "--pinentry-mode",
                    "loopback",
                    "--passphrase",
                    "",
                    "--quick-generate-key",
                    identity,
                    "ed25519",
                    "cert",
                    "0",
                ])
                .output()
                .unwrap();
            assert!(
                generated.status.success(),
                "generate disposable OpenPGP key"
            );
            let listed = self
                .command()
                .args(["--with-colons", "--list-secret-keys", identity])
                .output()
                .unwrap();
            assert!(listed.status.success(), "list disposable OpenPGP key");
            let listed = std::str::from_utf8(&listed.stdout).unwrap();
            let fingerprint = listed
                .lines()
                .find(|line| line.starts_with("fpr:"))
                .and_then(|line| line.split(':').nth(9))
                .expect("OpenPGP key fingerprint");
            assert_eq!(fingerprint.len(), 40);
            assert!(
                self.command()
                    .args([
                        "--pinentry-mode",
                        "loopback",
                        "--passphrase",
                        "",
                        "--quick-add-key",
                        fingerprint,
                        "ed25519",
                        "sign",
                        "0",
                    ])
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "generate disposable OpenPGP signing subkey"
            );
            fingerprint.into()
        }
    }

    impl Drop for GpgHome {
        fn drop(&mut self) {
            let _ = Command::new(self.program.with_file_name("gpgconf"))
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .arg("--homedir")
                .arg(&self.directory)
                .args(["--kill", "gpg-agent"])
                .output();
        }
    }

    let program = PathBuf::from(std::env::var_os("CATE_TEST_GPG").expect("inject GnuPG"));
    assert!(program.is_absolute());
    let program = program.canonicalize().unwrap();
    for format in ["--object-format=sha1", "--object-format=sha256"] {
        let program = program.clone();
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            let home = GpgHome {
                directory: config.data.device.join("git-openpgp"),
                program,
            };
            cate_foundation::prepare_private_directory(&home.directory).unwrap();
            let fingerprint = home.generate("Cate Fixture <fixture@example.invalid>");
            let other = home.generate("Other Fixture <other@example.invalid>");
            write_device_git_config(
            &config,
            format!(
                "[commit]\ngpgSign = true\n[gpg]\nformat = openpgp\n[gpg \"openpgp\"]\nprogram = {}\n[user]\nsigningkey = {fingerprint}\n",
                home.program.display(),
            )
            .as_bytes(),
        );
            let tracked = root.join("note.txt");
            fs::write(&tracked, b"OpenPGP staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&tracked, b"different working bytes\n").unwrap();
            let index = root.join(".git/index");
            let staged_index = fs::read(&index).unwrap();

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut peer = Peer::open(&config, Some(99), false).await;
            let selected = repo::CommitPreparationRequest { checkout: None };
            let override_program = fixture.root().join("gpg-override");
            fs::write(&override_program, b"#!/bin/sh\nprintf ran > \"$0-ran\"\n").unwrap();
            fs::set_permissions(&override_program, fs::Permissions::from_mode(0o700)).unwrap();
            for (setting, value) in [
                ("gpg.openpgp.program", override_program.to_str().unwrap()),
                ("user.signingkey", other.as_str()),
            ] {
                git(root, &["config", "--local", setting, value]);
                let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
                rejected(
                    peer.call::<repo::CreateCommit>(&repo::CreateCommitRequest {
                        preparation,
                        message: "Refuse repository signing override".into(),
                    })
                    .await,
                    RpcErrorCode::Conflict,
                );
                assert!(!root.join(".git/refs/heads/main").exists());
                assert_eq!(fs::read(&index).unwrap(), staged_index);
                git(root, &["config", "--local", "--unset", setting]);
            }
            assert!(!fixture.root().join("gpg-override-ran").exists());

            let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
            assert_eq!(preparation.staged_files, 1);
            let signed = ok::<repo::CreateCommit>(
                &mut peer,
                &repo::CreateCommitRequest {
                    preparation,
                    message: "Sign the reviewed commit with OpenPGP".into(),
                },
            )
            .await;
            let verified = Command::new("/usr/bin/git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GNUPGHOME", &home.directory)
                .current_dir(root)
                .args(["-c", "gpg.format=openpgp", "-c"])
                .arg(format!("gpg.openpgp.program={}", home.program.display()))
                .args(["verify-commit", "--raw", &signed.commit])
                .output()
                .unwrap();
            assert!(
                verified.status.success(),
                "verify disposable OpenPGP commit"
            );
            let verified = std::str::from_utf8(&verified.stderr).unwrap();
            assert!(verified.lines().any(|line| {
                line.strip_prefix("[GNUPG:] VALIDSIG ")
                    .is_some_and(|fields| {
                        fields.split_whitespace().next() != Some(fingerprint.as_str())
                            && fields.split_whitespace().last() == Some(fingerprint.as_str())
                    })
            }));
            assert_eq!(
                git_bytes(root, &["show", "HEAD:note.txt"]),
                b"OpenPGP staged bytes\n"
            );
            assert_eq!(fs::read(&index).unwrap(), staged_index);
            assert_eq!(fs::read(&tracked).unwrap(), b"different working bytes\n");
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
#[ignore = "requires injected GPGSM and a disposable X.509 keyring"]
fn admitted_commit_signs_the_reviewed_index_with_the_host_x509_certificate() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::{
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        process::{Command, Output, Stdio},
    };

    struct CertificateHome {
        directory: PathBuf,
        program: PathBuf,
    }

    impl CertificateHome {
        fn command(&self) -> Command {
            let mut command = Command::new(&self.program);
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .args(["--no-options", "--batch", "--no-tty", "--homedir"])
                .arg(&self.directory);
            command
        }

        fn agent(&self) -> Command {
            let mut command = Command::new(self.program.with_file_name("gpgconf"));
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .arg("--homedir")
                .arg(&self.directory);
            command
        }

        fn generate(&self) -> String {
            let request = self.directory.join("request");
            fs::write(
                &request,
                b"Key-Type: RSA\nKey-Length: 2048\nKey-Usage: sign\nName-DN: CN=Cate Fixture\n\
                  Serial: random\n%no-protection\n%commit\n",
            )
            .unwrap();
            let certificate = checked(
                self.command()
                    .arg("--generate-key")
                    .stdin(Stdio::from(fs::File::open(request).unwrap())),
            );
            let certificate_path = self.directory.join("certificate.der");
            fs::write(&certificate_path, certificate.stdout).unwrap();
            checked(self.command().arg("--import").arg(certificate_path));
            let listed = checked(self.command().args(["--with-colons", "--list-secret-keys"]));
            let fingerprint = std::str::from_utf8(&listed.stdout)
                .unwrap()
                .lines()
                .find(|line| line.starts_with("fpr:"))
                .and_then(|line| line.split(':').nth(9))
                .expect("X.509 certificate fingerprint");
            assert_eq!(fingerprint.len(), 40);
            fs::write(
                self.directory.join("trustlist.txt"),
                format!("{fingerprint} S relax\n"),
            )
            .unwrap();
            checked(self.agent().args(["--reload", "gpg-agent"]));
            fingerprint.into()
        }
    }

    impl Drop for CertificateHome {
        fn drop(&mut self) {
            let _ = self.agent().args(["--kill", "gpg-agent"]).output();
        }
    }

    fn checked(command: &mut Command) -> Output {
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{command:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    let program = PathBuf::from(std::env::var_os("CATE_TEST_GPGSM").expect("inject GPGSM"));
    assert!(program.is_absolute());
    let program = program.canonicalize().unwrap();
    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            let home = CertificateHome {
                directory: config.data.device.join("git-x509"),
                program: program.clone(),
            };
            cate_foundation::prepare_private_directory(&home.directory).unwrap();
            let fingerprint = home.generate();
            write_device_git_config(
                &config,
                format!(
                    "[commit]\ngpgSign = true\n[gpg]\nformat = x509\n[gpg \"x509\"]\nprogram = {}\n[user]\nsigningkey = {fingerprint}\n",
                    home.program.display(),
                )
                .as_bytes(),
            );
            let tracked = root.join("note.txt");
            fs::write(&tracked, b"X.509 staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&tracked, b"different working bytes\n").unwrap();
            let index = root.join(".git/index");
            let staged_index = fs::read(&index).unwrap();

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut peer = Peer::open(&config, Some(99), false).await;
            let selected = repo::CommitPreparationRequest { checkout: None };
            let override_program = fixture.root().join("gpg-override");
            fs::write(&override_program, b"#!/bin/sh\nprintf ran > \"$0-ran\"\n").unwrap();
            fs::set_permissions(&override_program, fs::Permissions::from_mode(0o700)).unwrap();
            let mut other = fingerprint.clone();
            other.replace_range(
                ..1,
                if fingerprint.starts_with('0') {
                    "1"
                } else {
                    "0"
                },
            );
            for (setting, value) in [
                ("gpg.x509.program", override_program.to_str().unwrap()),
                ("user.signingkey", other.as_str()),
            ] {
                git(root, &["config", "--local", setting, value]);
                let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
                rejected(
                    peer.call::<repo::CreateCommit>(&repo::CreateCommitRequest {
                        preparation,
                        message: "Refuse repository signing override".into(),
                    })
                    .await,
                    RpcErrorCode::Conflict,
                );
                assert!(!root.join(".git/refs/heads/main").exists());
                assert_eq!(fs::read(&index).unwrap(), staged_index);
                git(root, &["config", "--local", "--unset", setting]);
            }
            assert!(!fixture.root().join("gpg-override-ran").exists());

            let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
            assert_eq!(preparation.staged_files, 1);
            let signed = ok::<repo::CreateCommit>(
                &mut peer,
                &repo::CreateCommitRequest {
                    preparation,
                    message: "Sign the reviewed commit with X.509".into(),
                },
            )
            .await;
            // Git passes '-' for the payload. Some GPGSM releases open that as
            // a literal filename, so pass the same stream via /dev/stdin.
            let verifier = fixture.root().join("x509-verifier");
            fs::write(
                &verifier,
                b"#!/bin/sh\ntest \"$#\" = 4 && test \"$4\" = - || exit 1\n\
                  exec \"$CATE_TEST_GPGSM\" --batch --disable-dirmngr --disable-crl-checks \"$1\" \"$2\" \"$3\" /dev/stdin\n",
            )
            .unwrap();
            fs::set_permissions(&verifier, fs::Permissions::from_mode(0o700)).unwrap();
            let verified = checked(
                Command::new("/usr/bin/git")
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GNUPGHOME", &home.directory)
                    .env("CATE_TEST_GPGSM", &home.program)
                    .current_dir(root)
                    .args(["-c", "gpg.format=x509", "-c"])
                    .arg(format!("gpg.x509.program={}", verifier.display()))
                    .args(["verify-commit", "--raw", &signed.commit]),
            );
            let verified = std::str::from_utf8(&verified.stderr).unwrap();
            assert!(verified.lines().any(|line| {
                line.strip_prefix("[GNUPG:] VALIDSIG ")
                    .and_then(|fields| fields.split_whitespace().next())
                    == Some(fingerprint.as_str())
            }));
            assert_eq!(
                git_bytes(root, &["show", "HEAD:note.txt"]),
                b"X.509 staged bytes\n"
            );
            assert_eq!(fs::read(&index).unwrap(), staged_index);
            assert_eq!(fs::read(&tracked).unwrap(), b"different working bytes\n");
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_commit_uses_device_git_identity_with_per_key_repository_overrides() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        let tracked = root.join("note.txt");
        fs::write(&tracked, b"first\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        fs::write(
            root.join("git-config"),
            b"[user]\nname = Workspace Author\nemail = workspace@example.invalid\n",
        )
        .unwrap();
        let included = config.data.device.join("included-config");
        let path = write_device_git_config(
            &config,
            format!(
                "[user]\nname = Device Author\nemail = device@example.invalid\n\
                 [commit]\ngpgSign = true\n[include]\npath = {}\n",
                included.display()
            )
            .as_bytes(),
        );
        fs::write(
            included,
            b"[user]\nname = Included Author\nemail = included@example.invalid\n[commit]\ngpgSign = false\n",
        )
        .unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(91), false).await;
        let selected = repo::CommitPreparationRequest { checkout: None };
        let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
        assert_eq!(preparation.staged_files, 1);
        let reply = peer
            .call::<repo::CreateCommit>(&repo::CreateCommitRequest {
                preparation,
                message: "Signing is required on the device".into(),
            })
            .await;
        assert!(
            matches!(reply, Reply::Error(ref error) if error.code == RpcErrorCode::Conflict
                && error.message.to_ascii_lowercase().contains("signing")),
            "unexpected reply: {reply:?}"
        );
        assert!(!root.join(".git/refs/heads/main").exists());

        git(root, &["config", "--local", "commit.gpgSign", "false"]);
        fs::write(
            &path,
            b"[user]\nname = Changed Author\nemail = changed@example.invalid\n",
        )
        .unwrap();
        for (content, local_name, expected) in [
            (
                b"first\n".as_slice(),
                None,
                b"Device Author <device@example.invalid>\nDevice Author <device@example.invalid>\n"
                    .as_slice(),
            ),
            (
                b"second\n".as_slice(),
                Some("Repository Author"),
                b"Repository Author <device@example.invalid>\nRepository Author <device@example.invalid>\n"
                    .as_slice(),
            ),
        ] {
            if let Some(name) = local_name {
                git(root, &["config", "--local", "user.name", name]);
            }
            fs::write(&tracked, content).unwrap();
            git(root, &["add", "--", "note.txt"]);
            let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
            assert_eq!(preparation.staged_files, 1);
            let receipt = ok::<repo::CreateCommit>(
                &mut peer,
                &repo::CreateCommitRequest {
                    preparation,
                    message: "Commit with approved identity".into(),
                },
            )
            .await;
            assert_eq!(
                git_bytes(
                    root,
                    &["show", "-s", "--format=%an <%ae>%n%cn <%ce>", &receipt.commit]
                ),
                expected
            );
        }
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_commit_keeps_repository_available_with_an_invalid_device_git_config() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        configure_commit_identity(root);
        let tracked = root.join("note.txt");
        fs::write(&tracked, b"staged\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        let index = root.join(".git/index");
        let expected_index = fs::read(&index).unwrap();
        write_device_git_config(&config, b"[malformed device config secret\n");

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(92), false).await;
        let preparation = ok::<repo::PrepareCommit>(
            &mut peer,
            &repo::CommitPreparationRequest { checkout: None },
        )
        .await;
        assert_eq!(preparation.staged_files, 1);
        let reply = peer
            .call::<repo::CreateCommit>(&repo::CreateCommitRequest {
                preparation,
                message: "Refuse malformed device configuration".into(),
            })
            .await;
        let Reply::Error(error) = reply else {
            panic!("unexpected reply: {reply:?}");
        };
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert!(!error.message.contains("secret"));
        assert!(!root.join(".git/refs/heads/main").exists());
        assert_eq!(fs::read(&index).unwrap(), expected_index);
        assert_eq!(fs::read(&tracked).unwrap(), b"staged\n");
        assert!(ok::<repo::Status>(&mut peer, &()).await.head.is_none());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_commit_runs_hooks_against_the_reviewed_index() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        configure_commit_identity(root);
        let tracked = root.join("note.txt");
        fs::write(&tracked, b"reviewed staged bytes\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        fs::write(&tracked, b"uncommitted working bytes\n").unwrap();
        let index = root.join(".git/index");
        let original_index = fs::read(&index).unwrap();
        let order = root.join("hook-order.log");
        let branch = root.join(".git/refs/heads/main");
        let hooks = root.join("fixture-hooks");
        fs::create_dir(&hooks).unwrap();
        git(
            root,
            &["config", "--local", "core.hooksPath", "fixture-hooks"],
        );
        for (name, body) in [
            (
                "pre-commit",
                r#"test -f "$GIT_INDEX_FILE"
test ! "$GIT_INDEX_FILE" -ef .git/index
test "$(git show :note.txt)" = "reviewed staged bytes"
test "$(cat note.txt)" = "uncommitted working bytes"
printf 'pre-commit\n' >> hook-order.log
if test -f reject-pre-commit; then
    printf 'private hook output marker\n' >&2
    exit 41
fi
if test -f change-shadow-index; then
    git update-index --force-remove -- note.txt
fi
"#,
            ),
            (
                "prepare-commit-msg",
                r#"test "$2" = message
test -f "$1"
test ! "$1" -ef .git/COMMIT_EDITMSG
test "$(cat "$1")" = "Reviewed message"
printf 'Reviewed message\n\nPrepared by hook\n' > "$1"
printf 'prepare-commit-msg\n' >> hook-order.log
"#,
            ),
            (
                "commit-msg",
                r#"test "$(cat "$1")" = "$(printf 'Reviewed message\n\nPrepared by hook')"
printf '\nValidated by hook\n' >> "$1"
printf 'commit-msg\n' >> hook-order.log
"#,
            ),
            (
                "post-commit",
                r#"test ! -e .git/index.lock
test "$(git show HEAD:note.txt)" = "reviewed staged bytes"
printf 'post-commit %s\n' "$(git rev-parse HEAD)" >> hook-order.log
exit 42
"#,
            ),
        ] {
            let path = hooks.join(name);
            fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(97), false).await;
        let selected = repo::CommitPreparationRequest { checkout: None };
        rejected(
            peer.call::<repo::PrepareCommit>(&selected).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let request = repo::CreateCommitRequest {
            preparation: ok::<repo::PrepareCommit>(&mut peer, &selected).await,
            message: "Reviewed message".into(),
        };
        assert_eq!(request.preparation.staged_files, 1);
        let mut visitor = Peer::open(&config, None, false).await;
        rejected(
            visitor.call::<repo::CreateCommit>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!order.exists());

        for trigger in ["reject-pre-commit", "change-shadow-index"] {
            let trigger_path = root.join(trigger);
            fs::write(&trigger_path, b"").unwrap();
            let reply = peer.call::<repo::CreateCommit>(&request).await;
            let Reply::Error(error) = reply else {
                panic!("unexpected reply: {reply:?}");
            };
            assert_eq!(error.code, RpcErrorCode::Conflict);
            assert!(!error.message.contains("private hook output marker"));
            let calls = fs::read_to_string(&order).unwrap();
            assert!(calls.starts_with("pre-commit\n"));
            assert!(!calls.contains("post-commit"));
            if trigger == "reject-pre-commit" {
                assert_eq!(calls, "pre-commit\n");
            }
            assert!(!branch.exists());
            assert_eq!(fs::read(&index).unwrap(), original_index);
            assert_eq!(fs::read(&tracked).unwrap(), b"uncommitted working bytes\n");
            fs::remove_file(trigger_path).unwrap();
            fs::remove_file(&order).unwrap();
        }

        let receipt = ok::<repo::CreateCommit>(&mut peer, &request).await;
        assert!(receipt.post_commit_hook_warning);
        assert!(!receipt.head_reflog_warning);
        let calls = fs::read_to_string(&order).unwrap();
        assert_eq!(
            calls,
            format!(
                "pre-commit\nprepare-commit-msg\ncommit-msg\npost-commit {}\n",
                receipt.commit
            )
        );
        assert_eq!(
            git_bytes(root, &["show", "HEAD:note.txt"]),
            b"reviewed staged bytes\n"
        );
        let object = git_bytes(root, &["cat-file", "commit", &receipt.commit]);
        assert_eq!(
            std::str::from_utf8(&object)
                .unwrap()
                .split_once("\n\n")
                .unwrap()
                .1,
            "Reviewed message\n\nPrepared by hook\n\nValidated by hook\n"
        );
        assert_eq!(fs::read(&index).unwrap(), original_index);
        assert_eq!(fs::read(&tracked).unwrap(), b"uncommitted working bytes\n");
        rejected(
            peer.call::<repo::CreateCommit>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read_to_string(&order).unwrap(), calls);

        for name in ["pre-commit", "prepare-commit-msg", "commit-msg"] {
            fs::remove_file(hooks.join(name)).unwrap();
        }
        fs::write(
            hooks.join("post-commit"),
            b"#!/bin/sh\nset -eu\ntest ! -e .git/index.lock\nmv \"$PWD\" \"$PWD.moved\"\n",
        )
        .unwrap();
        fs::write(&tracked, b"published before checkout moved\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        let preparation = ok::<repo::PrepareCommit>(&mut peer, &selected).await;
        let receipt = ok::<repo::CreateCommit>(
            &mut peer,
            &repo::CreateCommitRequest {
                preparation,
                message: "Publish before the hook moves the checkout".into(),
            },
        )
        .await;
        assert!(receipt.post_commit_hook_warning);
        let mut moved = root.as_os_str().to_os_string();
        moved.push(".moved");
        assert_eq!(
            git_bytes(Path::new(&moved), &["show", "HEAD:note.txt"]),
            b"published before checkout moved\n"
        );
        assert_eq!(
            git_bytes(Path::new(&moved), &["rev-parse", "HEAD"]),
            format!("{}\n", receipt.commit).as_bytes()
        );
        fs::rename(&moved, root).unwrap();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_commit_publishes_exact_index_and_refuses_stale_or_untrusted_plans() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        configure_commit_identity(root);
        fs::create_dir(root.join("nested")).unwrap();
        let tracked = root.join("nested/note.txt");
        let index = root.join(".git/index");
        let head_log = root.join(".git/logs/HEAD");
        let branch_log = root.join(".git/logs/refs/heads/main");
        fs::write(&tracked, b"first staged\n").unwrap();
        git(root, &["add", "--", "nested/note.txt"]);
        fs::write(&tracked, b"first working\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(89), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let request = repo::CommitPreparationRequest { checkout: None };
        rejected(
            peer.call::<repo::PrepareCommit>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        rejected(
            visitor.call::<repo::PrepareCommit>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        let first = ok::<repo::PrepareCommit>(&mut peer, &request).await;
        assert_eq!(first.checkout, None);
        assert_eq!(first.head, None);
        assert_eq!(first.staged_files, 1);
        let first_request = repo::CreateCommitRequest {
            preparation: first,
            message: "First staged commit".into(),
        };
        let first_index = fs::read(&index).unwrap();
        rejected(
            visitor.call::<repo::CreateCommit>(&first_request).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!root.join(".git/refs/heads/main").exists());
        assert!(!head_log.exists());
        let first = ok::<repo::CreateCommit>(&mut peer, &first_request).await;
        assert!(!first.head_reflog_warning);
        for log in [&head_log, &branch_log] {
            assert_commit_reflog(
                log,
                b"",
                &"0".repeat(first.commit.len()),
                &first.commit,
                "commit (initial): First staged commit",
            );
        }
        assert_eq!(fs::read(&index).unwrap(), first_index);
        assert_eq!(fs::read(&tracked).unwrap(), b"first working\n");
        assert_eq!(
            git_bytes(root, &["rev-list", "--parents", "-n", "1", "HEAD"]),
            format!("{}\n", first.commit).as_bytes()
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "refs/heads/main"]),
            format!("{}\n", first.commit).as_bytes()
        );
        assert_eq!(
            git_bytes(root, &["show", "HEAD:nested/note.txt"]),
            b"first staged\n"
        );
        let clean = ok::<repo::PrepareCommit>(&mut peer, &request).await;
        assert_eq!(clean.head.as_deref(), Some(first.commit.as_str()));
        assert_eq!(clean.staged_files, 0);
        rejected(
            peer.call::<repo::CreateCommit>(&repo::CreateCommitRequest {
                preparation: clean,
                message: "No staged changes".into(),
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );

        git(root, &["add", "--", "nested/note.txt"]);
        let stale_index = repo::CreateCommitRequest {
            preparation: ok::<repo::PrepareCommit>(&mut peer, &request).await,
            message: "Second staged commit\n\nExact message body.".into(),
        };
        fs::write(&tracked, b"second staged\n").unwrap();
        git(root, &["add", "--", "nested/note.txt"]);
        fs::write(&tracked, b"second working\n").unwrap();
        fs::write(root.join("untracked.txt"), b"untracked\n").unwrap();
        let second_index = fs::read(&index).unwrap();
        rejected(
            peer.call::<repo::CreateCommit>(&stale_index).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&index).unwrap(), second_index);
        assert_eq!(
            git_bytes(root, &["rev-parse", "HEAD"]),
            format!("{}\n", first.commit).as_bytes()
        );

        let stale_head = repo::CreateCommitRequest {
            preparation: ok::<repo::PrepareCommit>(&mut peer, &request).await,
            ..stale_index
        };
        let moved = git_bytes(
            root,
            &[
                "commit-tree",
                "HEAD^{tree}",
                "-p",
                "HEAD",
                "-m",
                "Advance HEAD",
            ],
        );
        let moved = std::str::from_utf8(&moved).unwrap().trim();
        git(root, &["update-ref", "HEAD", moved, &first.commit]);
        rejected(
            peer.call::<repo::CreateCommit>(&stale_head).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "HEAD"]),
            format!("{moved}\n").as_bytes()
        );
        assert_eq!(fs::read(&index).unwrap(), second_index);

        let current = repo::CreateCommitRequest {
            preparation: ok::<repo::PrepareCommit>(&mut peer, &request).await,
            ..stale_head
        };
        assert_eq!(current.preparation.head.as_deref(), Some(moved));
        assert_eq!(current.preparation.staged_files, 1);
        let head_history = fs::read(&head_log).unwrap();
        let branch_history = fs::read(&branch_log).unwrap();
        for name in [".git/index.lock", ".git/HEAD.lock"] {
            let lock = root.join(name);
            fs::write(&lock, b"other Git writer").unwrap();
            rejected(
                peer.call::<repo::CreateCommit>(&current).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(&lock).unwrap(), b"other Git writer");
            assert_eq!(fs::read(&head_log).unwrap(), head_history);
            assert_eq!(fs::read(&branch_log).unwrap(), branch_history);
            fs::remove_file(lock).unwrap();
        }
        let saved_log = head_log.with_file_name("saved-head-log");
        let unrelated_log = root.join("unrelated-log.txt");
        fs::write(&unrelated_log, b"untouched\n").unwrap();
        fs::rename(&head_log, &saved_log).unwrap();
        std::os::unix::fs::symlink(&unrelated_log, &head_log).unwrap();
        rejected(
            peer.call::<repo::CreateCommit>(&current).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&unrelated_log).unwrap(), b"untouched\n");
        assert_eq!(fs::read(&branch_log).unwrap(), branch_history);
        assert_eq!(
            git_bytes(root, &["rev-parse", "HEAD"]),
            format!("{moved}\n").as_bytes()
        );
        fs::remove_file(&head_log).unwrap();
        fs::rename(saved_log, &head_log).unwrap();
        let receipt = ok::<repo::CreateCommit>(&mut peer, &current).await;
        assert!(!receipt.head_reflog_warning);
        for (log, history) in [(&head_log, &head_history), (&branch_log, &branch_history)] {
            assert_commit_reflog(
                log,
                history,
                moved,
                &receipt.commit,
                "commit: Second staged commit",
            );
        }
        assert_eq!(fs::read(&index).unwrap(), second_index);
        assert_eq!(fs::read(&tracked).unwrap(), b"second working\n");
        assert_eq!(
            git_bytes(root, &["rev-list", "--parents", "-n", "1", "HEAD"]),
            format!("{} {moved}\n", receipt.commit).as_bytes()
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "refs/heads/main"]),
            format!("{}\n", receipt.commit).as_bytes()
        );
        assert_eq!(
            git_bytes(root, &["show", "HEAD:nested/note.txt"]),
            b"second staged\n"
        );
        assert_eq!(
            git_bytes(root, &["show", "-s", "--format=%an <%ae>", "HEAD"]),
            b"Cate Fixture <fixture@example.invalid>\n"
        );
        let object = git_bytes(root, &["cat-file", "commit", "HEAD"]);
        let object = std::str::from_utf8(&object).unwrap();
        assert_eq!(
            object.split_once("\n\n").unwrap().1.trim_end_matches('\n'),
            current.message
        );
        assert!(git_bytes(root, &["ls-tree", "HEAD", "--", "untracked.txt"]).is_empty());
        rejected(
            peer.call::<repo::CreateCommit>(&current).await,
            RpcErrorCode::Conflict,
        );

        git(
            root,
            &["config", "--local", "core.logAllRefUpdates", "false"],
        );
        fs::remove_file(&head_log).unwrap();
        git(root, &["add", "--", "nested/note.txt"]);
        let branch_history = fs::read(&branch_log).unwrap();
        let without_head_log = repo::CreateCommitRequest {
            preparation: ok::<repo::PrepareCommit>(&mut peer, &request).await,
            message: "Commit without creating a reflog".into(),
        };
        let last = ok::<repo::CreateCommit>(&mut peer, &without_head_log).await;
        assert!(!last.head_reflog_warning);
        assert!(!head_log.exists());
        assert_commit_reflog(
            &branch_log,
            &branch_history,
            &receipt.commit,
            &last.commit,
            "commit: Commit without creating a reflog",
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_commit_advances_only_the_exact_adopted_checkout() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        configure_commit_identity(root);
        let linked = fixture.root().join("linked-checkout");
        git(
            root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        for checkout in [root, linked.as_path()] {
            fs::write(checkout.join("note.txt"), b"same staged\n").unwrap();
            git(checkout, &["add", "--", "note.txt"]);
        }
        fs::write(root.join("note.txt"), b"primary working\n").unwrap();
        fs::write(linked.join("note.txt"), b"linked working\n").unwrap();
        git(
            root,
            &["config", "--local", "core.logAllRefUpdates", "false"],
        );

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(90), false).await;
        let worktrees = ok::<repo::Worktrees>(&mut peer, &()).await;
        let [candidate] = worktrees.linked.as_slice() else {
            panic!("expected a single linked checkout");
        };
        let selection = repo::WorktreeRepositorySelection {
            registration: candidate.registration.clone(),
            observation: candidate.observation.clone().unwrap(),
        };
        let request = repo::CommitPreparationRequest {
            checkout: Some(selection.clone()),
        };
        rejected(
            peer.call::<repo::PrepareCommit>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        ok::<repo::AdoptWorktree>(
            &mut peer,
            &repo::AdoptWorktreeRequest {
                registration: selection.registration.clone(),
                observation: selection.observation.clone(),
            },
        )
        .await;

        let preparation = ok::<repo::PrepareCommit>(&mut peer, &request).await;
        assert_eq!(preparation.checkout.as_ref(), Some(&selection));
        assert_eq!(preparation.staged_files, 1);
        let old_head = preparation.head.clone().unwrap();
        let request = repo::CreateCommitRequest {
            preparation,
            message: "Commit the linked index".into(),
        };
        let mut wrong_checkout = request.clone();
        wrong_checkout.preparation.checkout = None;
        rejected(
            peer.call::<repo::CreateCommit>(&wrong_checkout).await,
            RpcErrorCode::Conflict,
        );
        let primary_index = fs::read(root.join(".git/index")).unwrap();
        let linked_admin = root.join(".git/worktrees/linked-checkout");
        let linked_index = linked_admin.join("index");
        let saved_index = fs::read(&linked_index).unwrap();
        let primary_head_log = root.join(".git/logs/HEAD");
        let primary_history = fs::read(&primary_head_log).unwrap();
        let linked_head_log = linked_admin.join("logs/HEAD");
        let linked_history = fs::read(&linked_head_log).unwrap();
        let receipt = ok::<repo::CreateCommit>(&mut peer, &request).await;
        assert!(!receipt.head_reflog_warning);
        assert_eq!(fs::read(&primary_head_log).unwrap(), primary_history);
        assert_commit_reflog(
            &linked_head_log,
            &linked_history,
            &old_head,
            &receipt.commit,
            "commit: Commit the linked index",
        );
        assert_eq!(fs::read(&linked_index).unwrap(), saved_index);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(
            fs::read(root.join("note.txt")).unwrap(),
            b"primary working\n"
        );
        assert_eq!(
            fs::read(linked.join("note.txt")).unwrap(),
            b"linked working\n"
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "refs/heads/main"]),
            format!("{old_head}\n").as_bytes()
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "refs/heads/linked"]),
            format!("{}\n", receipt.commit).as_bytes()
        );
        assert_eq!(
            git_bytes(&linked, &["rev-list", "--parents", "-n", "1", "HEAD"]),
            format!("{} {old_head}\n", receipt.commit).as_bytes()
        );
        assert_eq!(
            git_bytes(&linked, &["show", "HEAD:note.txt"]),
            b"same staged\n"
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_combined_diff_handles_a_staged_file_before_the_first_commit() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        git(root, &["init", "-b", "main"]);
        fs::write(root.join("first.txt"), b"first\n").unwrap();
        git(root, &["add", "--", "first.txt"]);

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(87), false).await;
        let Reply::Ok(value) = peer.call::<repo::Status>(&()).await else {
            panic!("expected repository status before the first commit")
        };
        let status = repo::Status::decode_output(value).unwrap();
        let [row] = status.changes.as_slice() else {
            panic!("expected one staged file before the first commit")
        };
        assert_eq!(row.path, FilePath::Utf8("first.txt".into()));
        assert_eq!(row.area, repo::ChangeArea::Staged);
        assert_eq!(row.kind, repo::ChangeKind::Added);
        assert!(status.head.is_none());
        let Reply::Ok(value) = peer
            .call::<repo::CombinedStatus>(&repo::CombinedStatusRequest {
                checkout: None,
                ignore_whitespace: false,
            })
            .await
        else {
            panic!("expected a combined inventory before the first commit");
        };
        let inventory = repo::CombinedStatus::decode_output(value).unwrap();
        assert!(inventory.repository_present);
        assert!(inventory.head.is_none());
        assert_eq!(
            inventory.rows,
            [repo::CombinedStatusRow {
                index_path: row.path.clone(),
                staged: Some(row.clone()),
                working: None,
                net: Some(repo::DiffLineCounts {
                    additions: 1,
                    deletions: 0
                }),
            }]
        );
        let request = repo::CombinedDiffRequest {
            checkout: None,
            staged: Some(row.clone()),
            working: None,
        };
        let Reply::Ok(value) = peer.call::<repo::CombinedDiff>(&request).await else {
            panic!("expected a combined diff before the first commit")
        };
        let expanded = repo::CombinedDiff::decode_output(value).unwrap();
        let staged = expanded.staged.unwrap();
        assert_eq!(staged.old, repo::DiffSide::Missing);
        assert_eq!(
            staged.new,
            repo::DiffSide::Text {
                text: "first\n".into()
            }
        );
        assert!(expanded.working.is_none());
        assert_eq!(
            expanded.net,
            Some(repo::DiffLineCounts {
                additions: 1,
                deletions: 0
            })
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_repository_watch_shares_revisions_and_rechecks_trust() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    async fn watch(peer: &mut Peer, request: &repo::RepositoryWatch) -> Reply {
        // Trust changes wake the caption monitor, which can briefly take the
        // same worker permit as the repository watch.
        let retry_until = Instant::now() + Duration::from_secs(2);
        loop {
            let reply = peer.call::<repo::Watch>(request).await;
            if !matches!(
                &reply,
                Reply::Error(error) if error.code == RpcErrorCode::ResourceExhausted
                    && error.message == "workspace trust worker unavailable"
            ) || Instant::now() >= retry_until
            {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let file = root.join("tracked.txt");
        fs::write(&file, "base\n").unwrap();
        git(root, &["add", "--", "tracked.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "tracked",
            ],
        );
        fs::write(&file, "edit one\n").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut first = Peer::open(&config, Some(95), false).await;
        let mut second = Peer::open(&config, Some(96), false).await;
        let start = repo::RepositoryWatch { after: None };
        rejected(watch(&mut first, &start).await, RpcErrorCode::Unauthorized);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let initial = watch(&mut first, &start).await;
        let Reply::Ok(value) = initial else {
            panic!("repository watch failed: {initial:?}");
        };
        let repo::RepositoryWatchResult::Changed { revision, status } =
            repo::Watch::decode_output(value).unwrap()
        else {
            panic!("first watch did not return a snapshot");
        };
        let after = repo::RepositoryWatch {
            after: Some(revision.clone()),
        };
        let reply = watch(&mut second, &after).await;
        let Reply::Ok(value) = reply else {
            panic!("shared revision unavailable: {reply:?}");
        };
        assert_eq!(
            repo::Watch::decode_output(value).unwrap(),
            repo::RepositoryWatchResult::Unchanged {
                revision: revision.clone()
            }
        );
        fs::write(&file, "edit two\n").unwrap();
        let reply = watch(&mut second, &after).await;
        let Reply::Ok(value) = reply else {
            panic!("changed content revision unavailable: {reply:?}");
        };
        let repo::RepositoryWatchResult::Changed {
            revision: edited,
            status: after_edit,
        } = repo::Watch::decode_output(value).unwrap()
        else {
            panic!("watch skipped a same-label edit");
        };
        assert_eq!(status, after_edit);
        assert_eq!(edited.status, revision.status);
        assert!(edited.content > revision.content);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        rejected(watch(&mut second, &start).await, RpcErrorCode::Unauthorized);
        drop((first, second));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn repository_status_rpc_enforces_workspace_admission_and_trust() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        git(root, &["branch", "comparison-base"]);
        fs::write(root.join("status.txt"), "staged\n").unwrap();
        git(root, &["add", "--", "status.txt"]);
        fs::write(root.join("status.txt"), "working\n").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut visitor = Peer::open(&config, None, false).await;
        let mut member = Peer::open(&config, Some(87), false).await;
        let history_request = repo::HistoryRequest {
            limit: 8,
            cursor: None,
        };
        rejected(
            visitor.call::<repo::Branches>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::Branches>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            visitor.call::<repo::Status>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::Status>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member
                .call::<repo::ChangedFiles>(&repo::Comparison::Working)
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            visitor.call::<repo::History>(&history_request).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::History>(&history_request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let reply = member.call::<repo::Status>(&()).await;
        let Reply::Ok(value) = reply else {
            panic!("trusted repository status failed: {reply:?}");
        };
        let status = repo::Status::decode_output(value).unwrap();
        assert!(status.repository_present);
        assert!(status.head.is_some());
        let history_reply = member.call::<repo::History>(&history_request).await;
        let Reply::Ok(value) = history_reply else {
            panic!("trusted repository history failed: {history_reply:?}");
        };
        let history_page = repo::History::decode_output(value).unwrap();
        assert!(history_page.repository_present);
        assert_eq!(history_page.head, status.head);
        assert_eq!(history_page.commits.len(), 1);
        assert_eq!(history_page.commits[0].title, "start");
        assert_eq!(
            Some(history_page.commits[0].hash.as_str()),
            history_page.head.as_deref()
        );
        assert!(history_page.next.is_none());
        let root_comparison = repo::Comparison::Commit {
            id: history_page.commits[0].hash.clone(),
        };
        let Reply::Ok(value) = member.call::<repo::ChangedFiles>(&root_comparison).await else {
            panic!("root commit inventory is unavailable");
        };
        let rows = repo::ChangedFiles::decode_output(value).unwrap();
        assert!(rows.is_empty(), "the initial commit has an empty tree");
        let Reply::Ok(value) = member.call::<repo::Branches>(&()).await else {
            panic!("trusted branch inventory is unavailable");
        };
        let branches = repo::Branches::decode_output(value).unwrap();
        let base = branches
            .branches
            .iter()
            .find(|branch| branch.name == FilePath::Utf8("refs/heads/comparison-base".into()))
            .expect("branch fixture ref");
        let head = branches.head.expect("branch inventory HEAD");
        let Reply::Ok(value) = member
            .call::<repo::BranchComparison>(&repo::BranchComparisonRequest {
                base: base.commit.clone(),
                target: head.clone(),
            })
            .await
        else {
            panic!("trusted merge base is unavailable");
        };
        let selected = repo::BranchComparison::decode_output(value).unwrap();
        assert_eq!(selected.old, head);
        assert_eq!(selected.new, head);
        let path = FilePath::Utf8("status.txt".into());
        for (comparison, kind) in [
            (repo::Comparison::Staged, repo::ChangeKind::Added),
            (repo::Comparison::Working, repo::ChangeKind::Modified),
        ] {
            let reply = member.call::<repo::ChangedFiles>(&comparison).await;
            let Reply::Ok(value) = reply else {
                panic!("trusted changed-file inventory failed: {reply:?}");
            };
            let rows = repo::ChangedFiles::decode_output(value).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].path, path);
            assert_eq!(rows[0].kind, kind);
        }
        assert!(
            status
                .changes
                .iter()
                .any(|row| row.path == path && row.area == repo::ChangeArea::Staged)
        );
        assert!(
            status
                .changes
                .iter()
                .any(|row| row.path == path && row.area == repo::ChangeArea::Working)
        );
        let reply = member
            .call::<repo::Diff>(&repo::DiffRequest {
                comparison: repo::Comparison::Working,
                path,
                previous_path: None,
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("trusted repository diff failed: {reply:?}");
        };
        let diff = repo::Diff::decode_output(value).unwrap();
        assert_eq!(
            diff.old,
            repo::DiffSide::Text {
                text: "staged\n".into()
            }
        );
        assert_eq!(
            diff.new,
            repo::DiffSide::Text {
                text: "working\n".into()
            }
        );
        drop((visitor, member));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_branch_creation_switches_and_preserves_dirty_checkout_state() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (_fixture, config) = config();
            let root = config.runtime.workspace();
            let note = root.join("note.txt");
            let untracked = root.join("untracked.txt");
            let ignored = root.join("ignored.txt");
            let index = root.join(".git/index");
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"base bytes\n").unwrap();
            fs::write(root.join(".gitignore"), b"ignored.txt\n").unwrap();
            git(root, &["add", "--", "note.txt", ".gitignore"]);
            git(root, &["commit", "-m", "Base"]);
            git(root, &["branch", "same-tip"]);
            git(root, &["switch", "-c", "alternate"]);
            fs::write(&note, b"alternate bytes\n").unwrap();
            git(root, &["commit", "-am", "Alternate"]);
            let alternate = String::from_utf8(git_bytes(root, &["rev-parse", "HEAD"]))
                .unwrap()
                .trim_end()
                .to_owned();
            git(root, &["switch", "main"]);
            git(root, &["switch", "-c", "ignored-overlap"]);
            fs::write(&ignored, b"tracked from target\n").unwrap();
            git(root, &["add", "-f", "--", "ignored.txt"]);
            git(root, &["commit", "-m", "Track ignored file"]);
            let ignored_start = String::from_utf8(git_bytes(root, &["rev-parse", "HEAD"]))
                .unwrap()
                .trim_end()
                .to_owned();
            git(root, &["switch", "main"]);
            let head = String::from_utf8(git_bytes(root, &["rev-parse", "HEAD"]))
                .unwrap()
                .trim_end()
                .to_owned();

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(87), false).await;
            let create = repo::CreateBranchRequest {
                checkout: None,
                name: "reviewed".into(),
                start: Some(head.clone()),
                expected_head: Some(head.clone()),
                expected_branch: Some(FilePath::Utf8("refs/heads/main".into())),
            };
            rejected(
                peer.call::<repo::CreateBranch>(&create).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut visitor = Peer::open(&config, None, false).await;
            rejected(
                visitor.call::<repo::CreateBranch>(&create).await,
                RpcErrorCode::Unauthorized,
            );
            let inventory = ok::<repo::Branches>(&mut peer, &()).await;
            assert_eq!(inventory.current, create.expected_branch);
            assert_eq!(inventory.head.as_deref(), Some(head.as_str()));

            git(root, &["switch", "same-tip"]);
            rejected(
                peer.call::<repo::CreateBranch>(&create).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/same-tip\n"
            );
            assert!(!root.join(".git/refs/heads/reviewed").exists());
            git(root, &["switch", "main"]);
            fs::write(&note, b"staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working bytes\n").unwrap();
            fs::write(&untracked, b"untracked bytes\n").unwrap();
            fs::write(&ignored, b"ignored local bytes\n").unwrap();
            let staged_index = fs::read(&index).unwrap();

            for (request, code) in [
                (
                    repo::CreateBranchRequest {
                        expected_head: Some(alternate.clone()),
                        ..create.clone()
                    },
                    RpcErrorCode::Conflict,
                ),
                (
                    repo::CreateBranchRequest {
                        name: "-invalid".into(),
                        ..create.clone()
                    },
                    RpcErrorCode::InvalidRequest,
                ),
                (
                    repo::CreateBranchRequest {
                        name: "alternate".into(),
                        ..create.clone()
                    },
                    RpcErrorCode::Conflict,
                ),
                (
                    repo::CreateBranchRequest {
                        start: Some(alternate.clone()),
                        ..create.clone()
                    },
                    RpcErrorCode::Conflict,
                ),
                (
                    repo::CreateBranchRequest {
                        start: Some(ignored_start.clone()),
                        ..create.clone()
                    },
                    RpcErrorCode::Conflict,
                ),
            ] {
                rejected(peer.call::<repo::CreateBranch>(&request).await, code);
                assert_eq!(
                    git_bytes(root, &["symbolic-ref", "HEAD"]),
                    b"refs/heads/main\n"
                );
                assert_eq!(fs::read(&index).unwrap(), staged_index);
                assert_eq!(fs::read(&note).unwrap(), b"working bytes\n");
                assert_eq!(fs::read(&ignored).unwrap(), b"ignored local bytes\n");
                assert!(!root.join(".git/refs/heads/reviewed").exists());
            }

            ok::<repo::CreateBranch>(&mut peer, &create).await;
            let inventory = ok::<repo::Branches>(&mut peer, &()).await;
            let branch = FilePath::Utf8("refs/heads/reviewed".into());
            assert_eq!(inventory.current.as_ref(), Some(&branch));
            assert_eq!(inventory.head.as_deref(), Some(head.as_str()));
            assert!(
                inventory
                    .branches
                    .iter()
                    .any(|entry| { entry.name == branch && entry.commit == head && !entry.remote })
            );
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/reviewed\n"
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", "HEAD"]),
                format!("{head}\n").as_bytes()
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", "refs/heads/alternate"]),
                format!("{alternate}\n").as_bytes()
            );
            assert_eq!(fs::read(&index).unwrap(), staged_index);
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged bytes\n");
            assert_eq!(fs::read(&note).unwrap(), b"working bytes\n");
            assert_eq!(fs::read(&untracked).unwrap(), b"untracked bytes\n");
            assert_eq!(fs::read(&ignored).unwrap(), b"ignored local bytes\n");

            fs::remove_file(&ignored).unwrap();
            ok::<repo::CreateBranch>(
                &mut peer,
                &repo::CreateBranchRequest {
                    name: "reviewed-other-tip".into(),
                    start: Some(ignored_start.clone()),
                    expected_branch: Some(branch),
                    ..create
                },
            )
            .await;
            assert_eq!(
                git_bytes(root, &["rev-parse", "HEAD"]),
                format!("{ignored_start}\n").as_bytes()
            );
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged bytes\n");
            assert_eq!(fs::read(&note).unwrap(), b"working bytes\n");
            assert_eq!(fs::read(&untracked).unwrap(), b"untracked bytes\n");
            assert_eq!(fs::read(&ignored).unwrap(), b"tracked from target\n");
            drop((peer, visitor));
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_branch_creation_switches_an_unborn_checkout_without_creating_a_tip() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let note = root.join("note.txt");
        let index = root.join(".git/index");
        git(root, &["init", "-b", "main"]);
        configure_commit_identity(root);
        fs::write(&note, b"first staged bytes\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        fs::write(&note, b"first working bytes\n").unwrap();
        let staged_index = fs::read(&index).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(87), false).await;
        let before = ok::<repo::Branches>(&mut peer, &()).await;
        assert_eq!(
            before.current,
            Some(FilePath::Utf8("refs/heads/main".into()))
        );
        assert_eq!(before.head, None);
        assert!(before.branches.is_empty());
        ok::<repo::CreateBranch>(
            &mut peer,
            &repo::CreateBranchRequest {
                checkout: None,
                name: "first-branch".into(),
                start: None,
                expected_head: before.head,
                expected_branch: before.current,
            },
        )
        .await;

        let after = ok::<repo::Branches>(&mut peer, &()).await;
        assert_eq!(
            after.current,
            Some(FilePath::Utf8("refs/heads/first-branch".into()))
        );
        assert_eq!(after.head, None);
        assert!(after.branches.is_empty());
        assert_eq!(
            git_bytes(root, &["symbolic-ref", "HEAD"]),
            b"refs/heads/first-branch\n"
        );
        assert!(git_bytes(root, &["for-each-ref", "refs/heads"]).is_empty());
        assert_eq!(fs::read(index).unwrap(), staged_index);
        assert_eq!(
            git_bytes(root, &["show", ":note.txt"]),
            b"first staged bytes\n"
        );
        assert_eq!(fs::read(note).unwrap(), b"first working bytes\n");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_branch_creation_switches_only_the_adopted_checkout() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let linked = fixture.root().join("linked-branch");
        init_git(root);
        configure_commit_identity(root);
        git(
            root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        for (checkout, working) in [
            (root, b"primary working\n".as_slice()),
            (linked.as_path(), b"linked working\n"),
        ] {
            fs::write(checkout.join("note.txt"), b"staged bytes\n").unwrap();
            git(checkout, &["add", "--", "note.txt"]);
            fs::write(checkout.join("note.txt"), working).unwrap();
        }
        let primary_head = fs::read(root.join(".git/HEAD")).unwrap();
        let primary_index = fs::read(root.join(".git/index")).unwrap();
        let linked_index_path = root.join(".git/worktrees/linked-branch/index");
        let linked_index = fs::read(&linked_index_path).unwrap();
        let head = String::from_utf8(git_bytes(&linked, &["rev-parse", "HEAD"]))
            .unwrap()
            .trim_end()
            .to_owned();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(90), false).await;
        let worktrees = ok::<repo::Worktrees>(&mut peer, &()).await;
        let [candidate] = worktrees.linked.as_slice() else {
            panic!("expected the linked branch checkout");
        };
        let selection = repo::WorktreeRepositorySelection {
            registration: candidate.registration.clone(),
            observation: candidate.observation.clone().unwrap(),
        };
        let request = repo::CreateBranchRequest {
            checkout: Some(selection.clone()),
            name: "linked-review".into(),
            start: Some(head.clone()),
            expected_head: Some(head.clone()),
            expected_branch: Some(FilePath::Utf8("refs/heads/linked".into())),
        };
        rejected(
            peer.call::<repo::CreateBranch>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!root.join(".git/refs/heads/linked-review").exists());
        ok::<repo::AdoptWorktree>(
            &mut peer,
            &repo::AdoptWorktreeRequest {
                registration: selection.registration.clone(),
                observation: selection.observation.clone(),
            },
        )
        .await;
        let before = ok::<repo::WorktreeBranches>(&mut peer, &selection).await;
        assert_eq!(before.current, request.expected_branch);
        assert_eq!(before.head.as_deref(), Some(head.as_str()));
        ok::<repo::CreateBranch>(&mut peer, &request).await;

        let after = ok::<repo::WorktreeBranches>(&mut peer, &selection).await;
        assert_eq!(
            after.current,
            Some(FilePath::Utf8("refs/heads/linked-review".into()))
        );
        assert_eq!(after.head.as_deref(), Some(head.as_str()));
        assert_eq!(
            git_bytes(&linked, &["symbolic-ref", "HEAD"]),
            b"refs/heads/linked-review\n"
        );
        assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), primary_head);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(fs::read(linked_index_path).unwrap(), linked_index);
        assert_eq!(
            fs::read(root.join("note.txt")).unwrap(),
            b"primary working\n"
        );
        assert_eq!(
            fs::read(linked.join("note.txt")).unwrap(),
            b"linked working\n"
        );
        assert_eq!(
            git_bytes(&linked, &["show", ":note.txt"]),
            b"staged bytes\n"
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_branch_switch_preserves_edits_and_refuses_stale_or_occupied_targets() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            let note = root.join("note.txt");
            let index = root.join(".git/index");
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"base bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            git(root, &["commit", "-m", "Base"]);

            git(root, &["switch", "-c", "overlap"]);
            fs::write(&note, b"branch bytes\n").unwrap();
            git(root, &["commit", "-am", "Overlap"]);
            git(root, &["switch", "main"]);
            git(root, &["switch", "-c", "compatible"]);
            fs::write(root.join("branch.txt"), b"compatible branch bytes\n").unwrap();
            git(root, &["add", "--", "branch.txt"]);
            git(root, &["commit", "-m", "Disjoint change"]);
            git(root, &["switch", "main"]);
            let linked = fixture.root().join("occupied-checkout");
            git(
                root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "occupied",
                    linked.to_str().unwrap(),
                ],
            );

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut peer = Peer::open(&config, Some(87), false).await;
            let inventory = ok::<repo::Branches>(&mut peer, &()).await;
            let request = |name: &str| repo::SwitchBranchRequest {
                checkout: None,
                target: inventory
                    .branches
                    .iter()
                    .find(|branch| branch.name == FilePath::Utf8(format!("refs/heads/{name}")))
                    .unwrap()
                    .clone(),
                expected_head: inventory.head.clone(),
                expected_branch: inventory.current.clone(),
            };
            let compatible = request("compatible");
            fs::write(&note, b"staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working bytes\n").unwrap();
            let before_index = fs::read(&index).unwrap();

            git(root, &["branch", "-f", "compatible", "main"]);
            rejected(
                peer.call::<repo::SwitchBranch>(&compatible).await,
                RpcErrorCode::Conflict,
            );
            assert!(!root.join("branch.txt").exists());
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(fs::read(&index).unwrap(), before_index);
            git(
                root,
                &["branch", "-f", "compatible", &compatible.target.commit],
            );

            for refused in [request("overlap"), request("occupied")] {
                rejected(
                    peer.call::<repo::SwitchBranch>(&refused).await,
                    RpcErrorCode::Conflict,
                );
                assert_eq!(
                    git_bytes(root, &["symbolic-ref", "HEAD"]),
                    b"refs/heads/main\n"
                );
                assert_eq!(fs::read(&index).unwrap(), before_index);
                assert_eq!(fs::read(&note).unwrap(), b"working bytes\n");
            }
            assert_eq!(
                git_bytes(&linked, &["symbolic-ref", "HEAD"]),
                b"refs/heads/occupied\n"
            );

            ok::<repo::SwitchBranch>(&mut peer, &compatible).await;
            let after = ok::<repo::Branches>(&mut peer, &()).await;
            assert_eq!(after.current.as_ref(), Some(&compatible.target.name));
            assert_eq!(after.head.as_ref(), Some(&compatible.target.commit));
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/compatible\n"
            );
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged bytes\n");
            assert_eq!(fs::read(note).unwrap(), b"working bytes\n");
            assert_eq!(
                fs::read(root.join("branch.txt")).unwrap(),
                b"compatible branch bytes\n"
            );
            assert_eq!(fs::read(linked.join("note.txt")).unwrap(), b"base bytes\n");

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_branch_switch_tracks_the_displayed_remote_tip_without_fetching() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        configure_commit_identity(root);
        git(root, &["switch", "-c", "upstream-tip"]);
        fs::write(root.join("from-remote.txt"), b"remote branch bytes\n").unwrap();
        git(root, &["add", "--", "from-remote.txt"]);
        git(root, &["commit", "-m", "Remote branch"]);
        git(root, &["switch", "main"]);
        let no_remote_repository = fixture.root().join("missing-remote");
        git(
            root,
            &[
                "remote",
                "add",
                "origin",
                no_remote_repository.to_str().unwrap(),
            ],
        );
        git(
            root,
            &["update-ref", "refs/remotes/origin/topic", "upstream-tip"],
        );
        git(root, &["branch", "topic", "main"]);

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(87), false).await;
        let inventory = ok::<repo::Branches>(&mut peer, &()).await;
        let remote_reference = FilePath::Utf8("refs/remotes/origin/topic".into());
        let request = repo::SwitchBranchRequest {
            checkout: None,
            target: inventory
                .branches
                .iter()
                .find(|branch| branch.remote && branch.name == remote_reference)
                .unwrap()
                .clone(),
            expected_head: inventory.head,
            expected_branch: inventory.current,
        };
        rejected(
            peer.call::<repo::SwitchBranch>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            git_bytes(root, &["symbolic-ref", "HEAD"]),
            b"refs/heads/main\n"
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "refs/heads/topic"]),
            git_bytes(root, &["rev-parse", "refs/heads/main"])
        );
        git(root, &["branch", "-d", "topic"]);
        let index = fs::read(root.join(".git/index")).unwrap();
        let lock = root.join(".git/config.lock");
        fs::write(&lock, b"held by another writer").unwrap();
        rejected(
            peer.call::<repo::SwitchBranch>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&lock).unwrap(), b"held by another writer");
        assert!(!root.join(".git/refs/heads/topic").exists());
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert!(!root.join("from-remote.txt").exists());
        fs::remove_file(lock).unwrap();
        ok::<repo::SwitchBranch>(&mut peer, &request).await;

        let after = ok::<repo::Branches>(&mut peer, &()).await;
        assert_eq!(
            after.current,
            Some(FilePath::Utf8("refs/heads/topic".into()))
        );
        assert_eq!(after.head.as_ref(), Some(&request.target.commit));
        assert_eq!(
            git_bytes(root, &["rev-parse", "HEAD"]),
            git_bytes(root, &["rev-parse", "refs/remotes/origin/topic"])
        );
        assert_eq!(
            git_bytes(root, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
            b"refs/remotes/origin/topic\n"
        );
        assert_eq!(
            fs::read(root.join("from-remote.txt")).unwrap(),
            b"remote branch bytes\n"
        );
        assert!(!no_remote_repository.exists());

        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_fetch_updates_only_the_selected_remote_tracking_refs() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            let origin = root.join("origin.git");
            let source = fixture.root().join("source");
            let outside = fixture.root().join("outside.git");
            fs::create_dir(&source).unwrap();
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(root.join("local.txt"), b"local committed\n").unwrap();
            git(root, &["add", "--", "local.txt"]);
            git(root, &["commit", "-m", "Local baseline"]);
            git(root, &["update-ref", "refs/remotes/backup/stay", "HEAD"]);

            git(root, &["init", "--bare", format, "origin.git"]);
            git(fixture.root(), &["init", "--bare", format, "outside.git"]);
            git(&source, &["init", format, "-b", "main"]);
            configure_commit_identity(&source);
            fs::write(source.join("remote.txt"), b"first upstream bytes\n").unwrap();
            git(&source, &["add", "--", "remote.txt"]);
            git(&source, &["commit", "-m", "First upstream tip"]);
            git(&source, &["branch", "gone"]);
            git(&source, &["push", origin.to_str().unwrap(), "main", "gone"]);
            git(
                &source,
                &["push", outside.to_str().unwrap(), "main:refs/heads/outside"],
            );
            git(root, &["remote", "add", "origin", "origin.git"]);

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(88), false).await;
            let default_fetch = repo::FetchRemoteRequest { remote: None };
            rejected(
                peer.call::<repo::FetchRemote>(&default_fetch).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            ok::<repo::FetchRemote>(&mut peer, &default_fetch).await;
            let first_tip = git_bytes(&source, &["rev-parse", "HEAD"]);
            for reference in ["refs/remotes/origin/main", "refs/remotes/origin/gone"] {
                assert_eq!(git_bytes(root, &["rev-parse", reference]), first_tip);
            }
            git(
                root,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/main",
                ],
            );

            fs::write(root.join("local.txt"), b"local staged\n").unwrap();
            git(root, &["add", "--", "local.txt"]);
            fs::write(root.join("local.txt"), b"local working\n").unwrap();
            let local_head = git_bytes(root, &["rev-parse", "HEAD"]);
            let local_index = fs::read(root.join(".git/index")).unwrap();
            let fetch_head = root.join(".git/FETCH_HEAD");
            let original_fetch_head = format!(
                "{}\t\tbranch 'fixture'\n",
                std::str::from_utf8(&local_head).unwrap().trim_end()
            );
            fs::write(&fetch_head, &original_fetch_head).unwrap();

            fs::write(source.join("remote.txt"), b"new upstream bytes\n").unwrap();
            git(&source, &["commit", "-am", "Second upstream tip"]);
            git(&source, &["tag", "-a", "-m", "Remote tag", "remote-tag"]);
            git(
                &source,
                &[
                    "push",
                    origin.to_str().unwrap(),
                    "main",
                    ":refs/heads/gone",
                    "refs/tags/remote-tag",
                ],
            );
            let named_fetch = repo::FetchRemoteRequest {
                remote: Some("origin".into()),
            };
            ok::<repo::FetchRemote>(&mut peer, &named_fetch).await;
            assert_eq!(
                git_bytes(root, &["rev-parse", "refs/remotes/origin/main"]),
                git_bytes(&source, &["rev-parse", "HEAD"])
            );
            assert_eq!(
                git_bytes(root, &["show", "refs/remotes/origin/main:remote.txt"]),
                b"new upstream bytes\n"
            );
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "refs/remotes/origin/HEAD"]),
                b"refs/remotes/origin/main\n"
            );
            assert!(
                git_bytes(
                    root,
                    &["for-each-ref", "refs/remotes/origin/gone", "refs/tags"]
                )
                .is_empty()
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", "refs/remotes/backup/stay"]),
                local_head
            );

            let origin_tip = git_bytes(root, &["rev-parse", "refs/remotes/origin/main"]);
            git(
                root,
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/main",
                    "refs/remotes/backup/stay",
                ],
            );
            rejected(
                peer.call::<repo::FetchRemote>(&named_fetch).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "refs/remotes/origin/main"]),
                b"refs/remotes/backup/stay\n"
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", "refs/remotes/backup/stay"]),
                local_head
            );
            git(
                root,
                &[
                    "update-ref",
                    "--no-deref",
                    "refs/remotes/origin/main",
                    std::str::from_utf8(&origin_tip).unwrap().trim_end(),
                ],
            );

            let refs_before_refusals = git_bytes(
                root,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname) %(symref)",
                ],
            );
            git(
                root,
                &[
                    "config",
                    "remote.origin.fetch",
                    "+refs/heads/main:refs/remotes/backup/stay",
                ],
            );
            rejected(
                peer.call::<repo::FetchRemote>(&named_fetch).await,
                RpcErrorCode::Conflict,
            );
            git(
                root,
                &[
                    "config",
                    "remote.origin.fetch",
                    "+refs/heads/*:refs/remotes/origin/*",
                ],
            );
            let rewrite = format!("url.{}.insteadOf", outside.display());
            git(root, &["config", &rewrite, origin.to_str().unwrap()]);
            rejected(
                peer.call::<repo::FetchRemote>(&named_fetch).await,
                RpcErrorCode::Conflict,
            );
            git(root, &["config", "--unset", &rewrite]);
            symlink(&outside, root.join("escape.git")).unwrap();
            git(root, &["remote", "set-url", "origin", "escape.git"]);
            rejected(
                peer.call::<repo::FetchRemote>(&named_fetch).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(
                git_bytes(
                    root,
                    &[
                        "for-each-ref",
                        "--format=%(refname) %(objectname) %(symref)"
                    ]
                ),
                refs_before_refusals
            );
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(git_bytes(root, &["rev-parse", "HEAD"]), local_head);
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), local_index);
            assert_eq!(git_bytes(root, &["show", ":local.txt"]), b"local staged\n");
            assert_eq!(
                fs::read(root.join("local.txt")).unwrap(),
                b"local working\n"
            );
            assert_eq!(
                fs::read(&fetch_head).unwrap(),
                original_fetch_head.as_bytes()
            );

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_pull_fast_forward_preserves_dirty_and_diverged_checkouts() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            let origin = root.join("origin.git");
            let source = fixture.root().join("source");
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            let note = root.join("local.txt");
            let index = root.join(".git/index");
            fs::write(&note, b"base local\n").unwrap();
            fs::write(root.join("upstream.txt"), b"base upstream\n").unwrap();
            git(root, &["add", "--", "local.txt", "upstream.txt"]);
            git(root, &["commit", "-m", "Common base"]);
            git(root, &["init", "--bare", format, "origin.git"]);
            git(
                root,
                &["push", origin.to_str().unwrap(), "HEAD:refs/heads/upstream"],
            );
            git(
                fixture.root(),
                &[
                    "clone",
                    "--branch",
                    "upstream",
                    origin.to_str().unwrap(),
                    source.to_str().unwrap(),
                ],
            );
            configure_commit_identity(&source);
            git(root, &["remote", "add", "origin", "origin.git"]);
            git(root, &["config", "branch.main.remote", "origin"]);
            git(
                root,
                &["config", "branch.main.merge", "refs/heads/upstream"],
            );
            let tracking = "refs/remotes/origin/upstream";
            git(root, &["update-ref", tracking, "HEAD"]);

            let request = || repo::PullFastForwardRequest {
                checkout: None,
                expected_head: String::from_utf8(git_bytes(root, &["rev-parse", "HEAD"]))
                    .unwrap()
                    .trim_end()
                    .to_owned(),
                expected_branch: FilePath::Utf8("refs/heads/main".into()),
            };
            let initial = request();
            fs::write(source.join("upstream.txt"), b"advanced upstream\n").unwrap();
            git(&source, &["commit", "-am", "Advance upstream"]);
            git(&source, &["push", "origin", "upstream"]);

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(88), false).await;
            rejected(
                peer.call::<repo::PullFastForward>(&initial).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();

            fs::write(&note, b"local staged\n").unwrap();
            git(root, &["add", "--", "local.txt"]);
            fs::write(&note, b"local working\n").unwrap();
            let guarded_index = fs::read(&index).unwrap();
            let guarded_tracking = git_bytes(root, &["rev-parse", tracking]);
            git(root, &["config", "merge.verifySignatures", "true"]);
            rejected(
                peer.call::<repo::PullFastForward>(&initial).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(git_bytes(root, &["rev-parse", tracking]), guarded_tracking);
            assert_eq!(fs::read(&index).unwrap(), guarded_index);
            assert_eq!(fs::read(&note).unwrap(), b"local working\n");
            git(root, &["config", "--unset", "merge.verifySignatures"]);
            ok::<repo::PullFastForward>(&mut peer, &initial).await;
            let advanced = git_bytes(&source, &["rev-parse", "HEAD"]);
            assert_eq!(git_bytes(root, &["rev-parse", "HEAD"]), advanced);
            assert_eq!(git_bytes(root, &["rev-parse", tracking]), advanced);
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(git_bytes(root, &["show", ":local.txt"]), b"local staged\n");
            assert_eq!(fs::read(&note).unwrap(), b"local working\n");
            assert_eq!(
                fs::read(root.join("upstream.txt")).unwrap(),
                b"advanced upstream\n"
            );

            fs::write(source.join("local.txt"), b"overlapping upstream\n").unwrap();
            git(&source, &["commit", "-am", "Overlapping upstream edit"]);
            git(&source, &["push", "origin", "upstream"]);
            let dirty_index = fs::read(&index).unwrap();
            rejected(
                peer.call::<repo::PullFastForward>(&initial).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(git_bytes(root, &["rev-parse", tracking]), advanced);
            let current = request();
            rejected(
                peer.call::<repo::PullFastForward>(&current).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(git_bytes(root, &["rev-parse", "HEAD"]), advanced);
            assert_eq!(
                git_bytes(root, &["rev-parse", tracking]),
                git_bytes(&source, &["rev-parse", "HEAD"])
            );
            assert_eq!(fs::read(&index).unwrap(), dirty_index);
            assert_eq!(fs::read(&note).unwrap(), b"local working\n");

            git(
                root,
                &["restore", "--staged", "--worktree", "--", "local.txt"],
            );
            fs::write(root.join("diverged.txt"), b"local divergence\n").unwrap();
            git(root, &["add", "--", "diverged.txt"]);
            git(root, &["commit", "-m", "Diverge locally"]);
            let diverged = request();
            let diverged_index = fs::read(&index).unwrap();
            fs::write(source.join("upstream.txt"), b"upstream advanced again\n").unwrap();
            git(&source, &["commit", "-am", "Advance diverged upstream"]);
            git(&source, &["push", "origin", "upstream"]);
            rejected(
                peer.call::<repo::PullFastForward>(&diverged).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(request(), diverged);
            assert_eq!(fs::read(&index).unwrap(), diverged_index);
            assert_eq!(fs::read(&note).unwrap(), b"base local\n");
            assert_eq!(
                fs::read(root.join("diverged.txt")).unwrap(),
                b"local divergence\n"
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", tracking]),
                git_bytes(&source, &["rev-parse", "HEAD"])
            );

            let linked = fixture.root().join("linked-pull");
            let linked_base = std::str::from_utf8(&advanced).unwrap().trim_end();
            git(
                root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "linked",
                    linked.to_str().unwrap(),
                    linked_base,
                ],
            );
            git(root, &["config", "branch.linked.remote", "origin"]);
            git(
                root,
                &["config", "branch.linked.merge", "refs/heads/upstream"],
            );
            let inventory = ok::<repo::Worktrees>(&mut peer, &()).await;
            let [entry] = inventory.linked.as_slice() else {
                panic!("expected one linked checkout");
            };
            let selection = repo::WorktreeRepositorySelection {
                registration: entry.registration.clone(),
                observation: entry.observation.clone().unwrap(),
            };
            let linked_request = repo::PullFastForwardRequest {
                checkout: Some(selection.clone()),
                expected_head: linked_base.into(),
                expected_branch: FilePath::Utf8("refs/heads/linked".into()),
            };
            rejected(
                peer.call::<repo::PullFastForward>(&linked_request).await,
                RpcErrorCode::Unauthorized,
            );
            ok::<repo::AdoptWorktree>(
                &mut peer,
                &repo::AdoptWorktreeRequest {
                    registration: selection.registration,
                    observation: selection.observation,
                },
            )
            .await;
            fs::write(source.join("upstream.txt"), b"advance linked checkout\n").unwrap();
            git(&source, &["commit", "-am", "Advance linked upstream"]);
            git(&source, &["push", "origin", "upstream"]);
            ok::<repo::PullFastForward>(&mut peer, &linked_request).await;
            let remote_tip = git_bytes(&source, &["rev-parse", "HEAD"]);
            assert_eq!(git_bytes(&linked, &["rev-parse", "HEAD"]), remote_tip);
            assert_eq!(
                git_bytes(&linked, &["symbolic-ref", "HEAD"]),
                b"refs/heads/linked\n"
            );
            assert_eq!(
                fs::read(linked.join("upstream.txt")).unwrap(),
                b"advance linked checkout\n"
            );
            assert_eq!(git_bytes(root, &["rev-parse", tracking]), remote_tip);
            assert_eq!(request(), diverged);
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(fs::read(&index).unwrap(), diverged_index);
            assert_eq!(fs::read(&note).unwrap(), b"base local\n");
            assert_eq!(
                fs::read(root.join("upstream.txt")).unwrap(),
                b"advanced upstream\n"
            );
            assert_eq!(
                fs::read(root.join("diverged.txt")).unwrap(),
                b"local divergence\n"
            );

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_branch_fast_forward_integrates_only_the_observed_local_commit() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            let linked = fixture.root().join("linked-merge");
            let note = root.join("note.txt");
            let index = root.join(".git/index");
            let oid = |checkout: &Path, reference: &str| {
                String::from_utf8(git_bytes(checkout, &["rev-parse", reference]))
                    .unwrap()
                    .trim_end()
                    .to_owned()
            };

            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"base\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            git(root, &["commit", "-m", "Base"]);
            let base = oid(root, "HEAD");
            git(root, &["switch", "-c", "source"]);
            fs::write(root.join("incoming.txt"), b"source bytes\n").unwrap();
            git(root, &["add", "--", "incoming.txt"]);
            git(root, &["commit", "-m", "Disjoint source change"]);
            let source = oid(root, "HEAD");
            git(root, &["switch", "main"]);
            // A ref named like the observed commit points back to the base.
            git(root, &["branch", "--", &source, &base]);
            git(
                root,
                &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
            );
            let hook_marker = root.join("post-merge-ran");
            let hook = root.join(".git/hooks/post-merge");
            fs::write(&hook, b"#!/bin/sh\nprintf called > post-merge-ran\n").unwrap();
            fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();

            let initial = repo::MergeBranchFastForwardRequest {
                checkout: None,
                source: repo::Branch {
                    name: FilePath::Utf8("refs/heads/source".into()),
                    commit: source.clone(),
                    remote: false,
                },
                expected_head: base.clone(),
                expected_branch: FilePath::Utf8("refs/heads/main".into()),
            };
            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(88), false).await;
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&initial).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let branches = ok::<repo::Branches>(&mut peer, &()).await;
            assert!(branches.branches.contains(&initial.source));
            assert_eq!(branches.head.as_ref(), Some(&initial.expected_head));
            assert_eq!(branches.current.as_ref(), Some(&initial.expected_branch));

            fs::write(&note, b"staged\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working\n").unwrap();
            let guarded_index = fs::read(&index).unwrap();
            let stale_destination = repo::MergeBranchFastForwardRequest {
                expected_head: source.clone(),
                ..initial.clone()
            };
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&stale_destination)
                    .await,
                RpcErrorCode::Conflict,
            );
            git(root, &["update-ref", "refs/heads/source", &base]);
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&initial).await,
                RpcErrorCode::Conflict,
            );
            git(
                root,
                &[
                    "update-ref",
                    "refs/heads/source",
                    &format!("{source}^{{commit}}"),
                ],
            );

            let merge_head = root.join(".git/MERGE_HEAD");
            let existing_merge = format!("{source}\n");
            fs::write(&merge_head, &existing_merge).unwrap();
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&initial).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(&merge_head).unwrap(), existing_merge.as_bytes());
            fs::remove_file(&merge_head).unwrap();
            git(root, &["config", "merge.verifySignatures", "true"]);
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&initial).await,
                RpcErrorCode::Conflict,
            );
            git(root, &["config", "--unset", "merge.verifySignatures"]);

            assert_eq!(oid(root, "HEAD"), base);
            assert_eq!(fs::read(&index).unwrap(), guarded_index);
            assert_eq!(fs::read(&note).unwrap(), b"working\n");
            assert!(!root.join("incoming.txt").exists());
            ok::<repo::MergeBranchFastForward>(&mut peer, &initial).await;
            assert_eq!(oid(root, "HEAD"), source);
            assert_eq!(oid(root, "refs/heads/source"), source);
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged\n");
            assert_eq!(fs::read(&note).unwrap(), b"working\n");
            assert_eq!(
                fs::read(root.join("incoming.txt")).unwrap(),
                b"source bytes\n"
            );
            assert!(!hook_marker.exists());
            assert_eq!(oid(&linked, "HEAD"), base);
            assert!(!linked.join("incoming.txt").exists());

            let worktrees = ok::<repo::Worktrees>(&mut peer, &()).await;
            let [entry] = worktrees.linked.as_slice() else {
                panic!("expected one linked checkout");
            };
            let selection = repo::WorktreeRepositorySelection {
                registration: entry.registration.clone(),
                observation: entry.observation.clone().unwrap(),
            };
            let linked_request = repo::MergeBranchFastForwardRequest {
                checkout: Some(selection.clone()),
                expected_branch: FilePath::Utf8("refs/heads/linked".into()),
                ..initial.clone()
            };
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&linked_request)
                    .await,
                RpcErrorCode::Unauthorized,
            );
            ok::<repo::AdoptWorktree>(
                &mut peer,
                &repo::AdoptWorktreeRequest {
                    registration: selection.registration,
                    observation: selection.observation,
                },
            )
            .await;
            let primary_index = fs::read(&index).unwrap();
            fs::write(linked.join("note.txt"), b"linked working\n").unwrap();
            ok::<repo::MergeBranchFastForward>(&mut peer, &linked_request).await;
            assert_eq!(oid(&linked, "HEAD"), source);
            assert_eq!(
                git_bytes(&linked, &["symbolic-ref", "HEAD"]),
                b"refs/heads/linked\n"
            );
            assert_eq!(
                fs::read(linked.join("incoming.txt")).unwrap(),
                b"source bytes\n"
            );
            assert_eq!(
                fs::read(linked.join("note.txt")).unwrap(),
                b"linked working\n"
            );
            assert!(!linked.join("post-merge-ran").exists());
            assert_eq!(oid(root, "HEAD"), source);
            assert_eq!(fs::read(&index).unwrap(), primary_index);
            assert_eq!(fs::read(&note).unwrap(), b"working\n");

            // Move the source using the linked checkout while leaving the
            // dirty primary checkout alone.
            git(&linked, &["restore", "--", "note.txt"]);
            git(&linked, &["switch", "source"]);
            fs::write(linked.join("note.txt"), b"overlapping source change\n").unwrap();
            git(&linked, &["commit", "-am", "Overlapping source change"]);
            let advanced = oid(&linked, "HEAD");
            let overlap = repo::MergeBranchFastForwardRequest {
                expected_head: source.clone(),
                source: repo::Branch {
                    commit: advanced.clone(),
                    ..initial.source.clone()
                },
                ..initial.clone()
            };
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&overlap).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(oid(root, "HEAD"), source);
            assert_eq!(fs::read(&index).unwrap(), primary_index);
            assert_eq!(fs::read(&note).unwrap(), b"working\n");
            assert!(!merge_head.exists());

            git(
                root,
                &["restore", "--staged", "--worktree", "--", "note.txt"],
            );
            git(
                root,
                &["commit", "--allow-empty", "-m", "Divergent local change"],
            );
            let diverged = repo::MergeBranchFastForwardRequest {
                expected_head: oid(root, "HEAD"),
                ..overlap
            };
            let diverged_index = fs::read(&index).unwrap();
            rejected(
                peer.call::<repo::MergeBranchFastForward>(&diverged).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(oid(root, "HEAD"), diverged.expected_head);
            assert_eq!(oid(root, "refs/heads/source"), advanced);
            assert_eq!(fs::read(&index).unwrap(), diverged_index);
            assert_eq!(fs::read(&note).unwrap(), b"base\n");
            assert!(!merge_head.exists());

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_worktree_merge_preserves_primary_on_conflict_and_creates_ordered_parents() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let primary = config.runtime.workspace();
            let worker = fixture.root().join("merge-worker");
            let index = primary.join(".git/index");
            let orig_head = primary.join(".git/ORIG_HEAD");
            let merge_head = primary.join(".git/MERGE_HEAD");
            let primary_file = primary.join("primary.txt");
            let worker_file = worker.join("worker.txt");
            let shared_file = primary.join("shared.txt");
            let oid = |checkout: &Path, reference: &str| {
                String::from_utf8(git_bytes(checkout, &["rev-parse", reference]))
                    .unwrap()
                    .trim_end()
                    .to_owned()
            };
            let commit = |checkout: &Path, file: &str, contents: &[u8]| {
                fs::write(checkout.join(file), contents).unwrap();
                git(checkout, &["add", "--", file]);
                git(checkout, &["commit", "-m", file]);
            };

            git(primary, &["init", format, "-b", "main"]);
            configure_commit_identity(primary);
            commit(primary, "shared.txt", b"base\n");
            let base = oid(primary, "HEAD");
            git(
                primary,
                &["worktree", "add", "-b", "worker", worker.to_str().unwrap()],
            );
            commit(primary, "primary.txt", b"primary committed\n");
            commit(&worker, "worker.txt", b"worker committed\n");
            let primary_tip = oid(primary, "HEAD");
            let worker_tip = oid(&worker, "HEAD");

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(88), false).await;
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();

            let worktrees = ok::<repo::Worktrees>(&mut peer, &()).await;
            let [linked] = worktrees.linked.as_slice() else {
                panic!("expected one linked checkout");
            };
            let request = repo::MergeWorktreeRequest {
                source_checkout: repo::WorktreeRepositorySelection {
                    registration: linked.registration.clone(),
                    observation: linked.observation.clone().unwrap(),
                },
                source: repo::Branch {
                    name: FilePath::Utf8("refs/heads/worker".into()),
                    commit: worker_tip.clone(),
                    remote: false,
                },
                destination: repo::Branch {
                    name: FilePath::Utf8("refs/heads/main".into()),
                    commit: primary_tip.clone(),
                    remote: false,
                },
            };
            rejected(
                peer.call::<repo::MergeWorktree>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            ok::<repo::AdoptWorktree>(
                &mut peer,
                &repo::AdoptWorktreeRequest {
                    registration: request.source_checkout.registration.clone(),
                    observation: request.source_checkout.observation.clone(),
                },
            )
            .await;
            let observed_primary = ok::<repo::Branches>(&mut peer, &()).await;
            let observed_worker =
                ok::<repo::WorktreeBranches>(&mut peer, &request.source_checkout).await;
            assert_eq!(
                observed_primary.current.as_ref(),
                Some(&request.destination.name)
            );
            assert_eq!(
                observed_primary.head.as_ref(),
                Some(&request.destination.commit)
            );
            assert!(observed_primary.branches.contains(&request.destination));
            assert_eq!(observed_worker.current.as_ref(), Some(&request.source.name));
            assert_eq!(observed_worker.head.as_ref(), Some(&request.source.commit));
            assert!(observed_worker.branches.contains(&request.source));

            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: false,
                })
                .await
                .unwrap();
            rejected(
                peer.call::<repo::MergeWorktree>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();

            let mut stale_source = request.clone();
            stale_source.source.commit.clone_from(&base);
            let mut stale_destination = request.clone();
            stale_destination.destination.commit = base;
            let initial_index = fs::read(&index).unwrap();
            for stale in [stale_source, stale_destination] {
                rejected(
                    peer.call::<repo::MergeWorktree>(&stale).await,
                    RpcErrorCode::Conflict,
                );
            }

            let untracked = primary.join("untracked.txt");
            fs::write(&untracked, b"untracked primary bytes\n").unwrap();
            let dirty_refusal = peer.call::<repo::MergeWorktree>(&request).await;
            assert!(
                matches!(&dirty_refusal, Reply::Error(error)
                    if error.code == RpcErrorCode::Conflict
                        && error.message.contains("before merging into the primary checkout")),
                "unexpected dirty-primary reply: {dirty_refusal:?}"
            );
            assert_eq!(oid(primary, "HEAD"), primary_tip);
            assert_eq!(fs::read(&index).unwrap(), initial_index);
            assert_eq!(fs::read(&untracked).unwrap(), b"untracked primary bytes\n");
            assert_eq!(fs::read(&primary_file).unwrap(), b"primary committed\n");
            assert!(!primary.join("worker.txt").exists());
            assert!(!merge_head.exists());
            fs::remove_file(&untracked).unwrap();

            git(primary, &["config", "gpg.format", "ssh"]);
            git(primary, &["config", "commit.gpgSign", "true"]);
            rejected(
                peer.call::<repo::MergeWorktree>(&request).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(oid(primary, "HEAD"), primary_tip);
            assert_eq!(fs::read(&index).unwrap(), initial_index);
            git(primary, &["config", "--unset", "commit.gpgSign"]);
            git(primary, &["config", "--unset", "gpg.format"]);

            fs::write(&worker_file, b"worker staged\n").unwrap();
            git(&worker, &["add", "--", "worker.txt"]);
            fs::write(&worker_file, b"worker working\n").unwrap();
            let worker_index_path = git_bytes(&worker, &["rev-parse", "--git-path", "index"]);
            let worker_index_path =
                worker.join(std::str::from_utf8(&worker_index_path).unwrap().trim_end());
            let worker_index = fs::read(&worker_index_path).unwrap();

            ok::<repo::MergeWorktree>(&mut peer, &request).await;
            assert_eq!(
                git_bytes(primary, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(
                git_bytes(primary, &["show", "-s", "--format=%P", "HEAD"]),
                format!("{primary_tip} {worker_tip}\n").as_bytes()
            );
            assert_eq!(
                git_bytes(
                    primary,
                    &["show", "-s", "--format=%an <%ae>%n%cn <%ce>", "HEAD"]
                ),
                b"Cate Fixture <fixture@example.invalid>\nCate Fixture <fixture@example.invalid>\n"
            );
            assert_eq!(fs::read(&primary_file).unwrap(), b"primary committed\n");
            assert_eq!(
                fs::read(primary.join("worker.txt")).unwrap(),
                b"worker committed\n"
            );
            assert_eq!(oid(&worker, "HEAD"), worker_tip);
            assert_eq!(
                git_bytes(&worker, &["symbolic-ref", "HEAD"]),
                b"refs/heads/worker\n"
            );
            assert_eq!(
                git_bytes(&worker, &["show", ":worker.txt"]),
                b"worker staged\n"
            );
            assert_eq!(fs::read(&worker_file).unwrap(), b"worker working\n");
            assert_eq!(fs::read(&worker_index_path).unwrap(), worker_index);

            git(
                &worker,
                &["restore", "--staged", "--worktree", "--", "worker.txt"],
            );
            commit(primary, "shared.txt", b"primary side\n");
            commit(&worker, "shared.txt", b"worker side\n");
            let mut conflicting = request;
            conflicting.destination.commit = oid(primary, "HEAD");
            conflicting.source.commit = oid(&worker, "HEAD");
            let primary_status =
                git_bytes(primary, &["--no-optional-locks", "status", "--porcelain"]);
            assert!(primary_status.is_empty());
            let conflict_index = fs::read(&index).unwrap();
            let previous_orig_head = fs::read(&orig_head).unwrap();
            let primary_logs = fs::read(primary.join(".git/logs/HEAD")).unwrap();

            let merge_refusal = peer.call::<repo::MergeWorktree>(&conflicting).await;
            assert!(
                matches!(&merge_refusal, Reply::Error(error)
                    if error.code == RpcErrorCode::Conflict
                        && error.message.contains("The branches have conflicting changes.")),
                "unexpected divergent merge reply: {merge_refusal:?}"
            );
            assert_eq!(oid(primary, "HEAD"), conflicting.destination.commit);
            assert_eq!(
                git_bytes(primary, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(fs::read(&index).unwrap(), conflict_index);
            assert_eq!(fs::read(&shared_file).unwrap(), b"primary side\n");
            assert_eq!(fs::read(&primary_file).unwrap(), b"primary committed\n");
            assert_eq!(
                fs::read(primary.join("worker.txt")).unwrap(),
                b"worker committed\n"
            );
            assert_eq!(fs::read(&orig_head).unwrap(), previous_orig_head);
            assert_eq!(
                fs::read(primary.join(".git/logs/HEAD")).unwrap(),
                primary_logs
            );
            assert!(!merge_head.exists());
            assert_eq!(
                git_bytes(primary, &["--no-optional-locks", "status", "--porcelain"]),
                primary_status
            );
            assert_eq!(oid(&worker, "HEAD"), conflicting.source.commit);
            assert_eq!(
                fs::read(worker.join("shared.txt")).unwrap(),
                b"worker side\n"
            );

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_worktree_update_keeps_native_conflicts_in_the_linked_checkout() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let primary = config.runtime.workspace();
            let worker = fixture.root().join("update-worker");
            let primary_index = primary.join(".git/index");
            let primary_log = primary.join(".git/logs/HEAD");
            let primary_merge_head = primary.join(".git/MERGE_HEAD");
            let worker_index = primary.join(".git/worktrees/update-worker/index");
            let worker_merge_head = primary.join(".git/worktrees/update-worker/MERGE_HEAD");
            let worker_file = worker.join("worker.txt");
            let worker_shared = worker.join("shared.txt");
            let oid = |checkout: &Path, reference: &str| {
                String::from_utf8(git_bytes(checkout, &["rev-parse", reference]))
                    .unwrap()
                    .trim_end()
                    .to_owned()
            };
            let commit = |checkout: &Path, file: &str, contents: &[u8]| {
                fs::write(checkout.join(file), contents).unwrap();
                git(checkout, &["add", "--", file]);
                git(checkout, &["commit", "-m", file]);
            };

            git(primary, &["init", format, "-b", "main"]);
            configure_commit_identity(primary);
            commit(primary, "shared.txt", b"base\n");
            let base = oid(primary, "HEAD");
            git(
                primary,
                &["worktree", "add", "-b", "worker", worker.to_str().unwrap()],
            );
            commit(primary, "primary.txt", b"primary committed\n");
            commit(&worker, "worker.txt", b"worker committed\n");

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(90), false).await;
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let inventory = ok::<repo::Worktrees>(&mut peer, &()).await;
            let [entry] = inventory.linked.as_slice() else {
                panic!("expected one linked checkout");
            };
            let mut request = repo::UpdateWorktreeRequest {
                checkout: repo::WorktreeRepositorySelection {
                    registration: entry.registration.clone(),
                    observation: entry.observation.clone().unwrap(),
                },
                primary: repo::Branch {
                    name: FilePath::Utf8("refs/heads/main".into()),
                    commit: oid(primary, "HEAD"),
                    remote: false,
                },
                linked: repo::Branch {
                    name: FilePath::Utf8("refs/heads/worker".into()),
                    commit: oid(&worker, "HEAD"),
                    remote: false,
                },
            };
            rejected(
                peer.call::<repo::UpdateWorktree>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            ok::<repo::AdoptWorktree>(
                &mut peer,
                &repo::AdoptWorktreeRequest {
                    registration: request.checkout.registration.clone(),
                    observation: request.checkout.observation.clone(),
                },
            )
            .await;

            let starting_index = fs::read(&worker_index).unwrap();
            for (primary_commit, linked_commit) in [
                (base.clone(), request.linked.commit.clone()),
                (request.primary.commit.clone(), base),
            ] {
                let mut stale = request.clone();
                stale.primary.commit = primary_commit;
                stale.linked.commit = linked_commit;
                rejected(
                    peer.call::<repo::UpdateWorktree>(&stale).await,
                    RpcErrorCode::Conflict,
                );
            }
            let untracked = worker.join("untracked.txt");
            fs::write(&untracked, b"linked untracked bytes\n").unwrap();
            let refusal = peer.call::<repo::UpdateWorktree>(&request).await;
            assert!(
                matches!(&refusal, Reply::Error(error) if error.code == RpcErrorCode::Conflict),
                "unexpected dirty-linked reply: {refusal:?}"
            );
            assert_eq!(fs::read(&untracked).unwrap(), b"linked untracked bytes\n");
            assert_eq!(oid(&worker, "HEAD"), request.linked.commit);
            assert_eq!(fs::read(&worker_index).unwrap(), starting_index);
            assert!(!worker.join("primary.txt").exists());
            assert!(!worker_merge_head.exists());
            fs::remove_file(&untracked).unwrap();

            let primary_file = primary.join("primary.txt");
            fs::write(&primary_file, b"primary staged\n").unwrap();
            git(primary, &["add", "--", "primary.txt"]);
            fs::write(&primary_file, b"primary working\n").unwrap();
            let original_primary_index = fs::read(&primary_index).unwrap();
            let original_primary_log = fs::read(&primary_log).unwrap();
            assert_eq!(
                ok::<repo::UpdateWorktree>(&mut peer, &request).await,
                repo::UpdateWorktreeOutcome::Updated
            );
            assert_eq!(
                git_bytes(&worker, &["show", "-s", "--format=%P", "HEAD"]),
                format!("{} {}\n", request.linked.commit, request.primary.commit).as_bytes()
            );
            assert_eq!(fs::read(&worker_file).unwrap(), b"worker committed\n");
            assert_eq!(
                fs::read(worker.join("primary.txt")).unwrap(),
                b"primary committed\n"
            );
            assert_eq!(oid(primary, "HEAD"), request.primary.commit);
            assert_eq!(fs::read(&primary_index).unwrap(), original_primary_index);
            assert_eq!(fs::read(&primary_log).unwrap(), original_primary_log);
            assert_eq!(fs::read(&primary_file).unwrap(), b"primary working\n");
            assert!(!primary_merge_head.exists());
            assert!(!worker_merge_head.exists());

            git(
                primary,
                &["restore", "--staged", "--worktree", "--", "primary.txt"],
            );
            commit(primary, "shared.txt", b"primary side\n");
            commit(&worker, "shared.txt", b"worker side\n");
            request.primary.commit = oid(primary, "HEAD");
            request.linked.commit = oid(&worker, "HEAD");
            let conflict_primary_index = fs::read(&primary_index).unwrap();
            let conflict_primary_log = fs::read(&primary_log).unwrap();

            assert_eq!(
                ok::<repo::UpdateWorktree>(&mut peer, &request).await,
                repo::UpdateWorktreeOutcome::Conflicts
            );
            assert_eq!(oid(&worker, "HEAD"), request.linked.commit);
            assert_eq!(
                git_bytes(&worker, &["symbolic-ref", "HEAD"]),
                b"refs/heads/worker\n"
            );
            assert_eq!(
                fs::read(&worker_merge_head).unwrap(),
                format!("{}\n", request.primary.commit).as_bytes()
            );
            assert_eq!(git_bytes(&worker, &["show", ":1:shared.txt"]), b"base\n");
            assert_eq!(
                git_bytes(&worker, &["show", ":2:shared.txt"]),
                b"worker side\n"
            );
            assert_eq!(
                git_bytes(&worker, &["show", ":3:shared.txt"]),
                b"primary side\n"
            );
            let markers = fs::read_to_string(&worker_shared).unwrap();
            assert!(markers.starts_with("<<<<<<< HEAD\nworker side\n"));
            assert!(markers.contains("\n=======\nprimary side\n>>>>>>> "));
            assert_eq!(oid(primary, "HEAD"), request.primary.commit);
            assert_eq!(
                git_bytes(primary, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(fs::read(&primary_index).unwrap(), conflict_primary_index);
            assert_eq!(fs::read(&primary_log).unwrap(), conflict_primary_log);
            assert_eq!(
                fs::read(primary.join("shared.txt")).unwrap(),
                b"primary side\n"
            );
            assert!(!primary_merge_head.exists());

            let conflict_index = fs::read(&worker_index).unwrap();
            rejected(
                peer.call::<repo::UpdateWorktree>(&request).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(fs::read(&worker_index).unwrap(), conflict_index);
            assert_eq!(fs::read_to_string(&worker_shared).unwrap(), markers);

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_worktree_merge_exempts_only_the_verified_managed_checkout() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let primary = config.runtime.workspace();
        init_git(primary);
        configure_commit_identity(primary);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(89), false).await;
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        let inventory = ok::<repo::Branches>(&mut peer, &()).await;
        let [destination] = inventory.branches.as_slice() else {
            panic!("expected one primary branch");
        };
        let linked = ok::<repo::CreateWorktree>(
            &mut peer,
            &repo::CreateWorktreeRequest {
                name: "merge-managed".into(),
                commit: destination.commit.clone(),
            },
        )
        .await;
        let worker = primary.join(".cate/worktrees/merge-managed");
        assert_eq!(
            linked.checkout,
            repo::LinkedCheckout::Ready {
                path: FilePath::Utf8(worker.to_str().unwrap().into()),
            },
        );
        let selection = repo::WorktreeRepositorySelection {
            registration: linked.registration,
            observation: linked.observation.unwrap(),
        };
        git(&worker, &["switch", "-c", "managed-topic"]);
        let incoming = worker.join("managed-result.txt");
        fs::write(&incoming, b"managed topic bytes\n").unwrap();
        git(&worker, &["add", "--", "managed-result.txt"]);
        git(&worker, &["commit", "-m", "Managed topic change"]);
        let inventory = ok::<repo::WorktreeBranches>(&mut peer, &selection).await;
        let source = inventory
            .branches
            .into_iter()
            .find(|branch| branch.name == FilePath::Utf8("refs/heads/managed-topic".into()))
            .unwrap();
        let mut request = repo::MergeWorktreeRequest {
            source_checkout: selection,
            source,
            destination: destination.clone(),
        };
        assert!(!primary.join(".gitignore").exists());
        assert!(
            git_bytes(primary, &["ls-files", "--others", "--exclude-standard"])
                .split(|&byte| byte == b'\n')
                .any(|path| path.starts_with(b".cate/worktrees/merge-managed"))
        );

        let index = primary.join(".git/index");
        let primary_index = fs::read(&index).unwrap();
        for path in [".cate/local.txt", ".cate/worktrees/unowned.txt"] {
            let untracked = primary.join(path);
            fs::write(&untracked, b"untracked primary bytes\n").unwrap();
            let refusal = peer.call::<repo::MergeWorktree>(&request).await;
            assert!(
                matches!(&refusal, Reply::Error(error)
                    if error.code == RpcErrorCode::Conflict
                        && error.message.contains("before merging into the primary checkout")),
                "unexpected dirty-primary reply for {path}: {refusal:?}"
            );
            assert_eq!(fs::read(&untracked).unwrap(), b"untracked primary bytes\n");
            assert!(!primary.join("managed-result.txt").exists());
            assert_eq!(fs::read(&index).unwrap(), primary_index);
            assert_eq!(
                ok::<repo::Branches>(&mut peer, &()).await.head.as_ref(),
                Some(&request.destination.commit),
            );
            fs::remove_file(&untracked).unwrap();
        }

        ok::<repo::MergeWorktree>(&mut peer, &request).await;
        let at_source = format!("{}\n", request.source.commit);
        assert_eq!(
            git_bytes(primary, &["rev-parse", "HEAD"]),
            at_source.as_bytes()
        );
        assert_eq!(
            git_bytes(&worker, &["rev-parse", "HEAD"]),
            at_source.as_bytes()
        );
        assert_eq!(
            fs::read(primary.join("managed-result.txt")).unwrap(),
            b"managed topic bytes\n",
        );
        assert_eq!(fs::read(&incoming).unwrap(), b"managed topic bytes\n");

        let sibling = primary.join("ignored-sibling");
        git(
            primary,
            &["worktree", "add", "--detach", sibling.to_str().unwrap()],
        );
        fs::write(primary.join(".git/info/exclude"), b"/ignored-sibling/\n").unwrap();
        assert_eq!(
            git_bytes(primary, &["check-ignore", "--", "ignored-sibling/"]),
            b"ignored-sibling/\n"
        );
        let sibling_path = FilePath::Utf8(sibling.to_str().unwrap().into());
        let worktrees = ok::<repo::Worktrees>(&mut peer, &()).await;
        assert!(worktrees.linked.iter().any(|entry| {
            entry.observation.is_some()
                && matches!(&entry.checkout, repo::LinkedCheckout::Ready { path } if path == &sibling_path)
        }));

        // The source can track these paths in its own tree. The merge must
        // preserve both live checkouts, including the ignored sibling.
        let managed_overlap = ".cate/worktrees/merge-managed/committed-overlap.txt";
        request
            .destination
            .commit
            .clone_from(&request.source.commit);
        let primary_index = fs::read(&index).unwrap();
        for overlap in [managed_overlap, "ignored-sibling/committed-overlap.txt"] {
            if overlap != managed_overlap {
                git(&worker, &["rm", "--", managed_overlap]);
            }
            fs::create_dir_all(worker.join(overlap).parent().unwrap()).unwrap();
            fs::write(worker.join(overlap), b"source commit overlap\n").unwrap();
            git(&worker, &["add", "-f", "--", overlap]);
            git(&worker, &["commit", "-m", "Tracked checkout overlap"]);
            request.source.commit =
                ok::<repo::WorktreeBranches>(&mut peer, &request.source_checkout)
                    .await
                    .head
                    .unwrap();
            let refusal = peer.call::<repo::MergeWorktree>(&request).await;
            assert!(
                matches!(&refusal, Reply::Error(error)
                    if error.code == RpcErrorCode::Conflict
                        && error.message.contains("contains paths owned by a linked checkout")),
                "unexpected linked-checkout overlap reply for {overlap}: {refusal:?}"
            );
            assert_eq!(
                git_bytes(primary, &["rev-parse", "HEAD"]),
                at_source.as_bytes()
            );
            assert_eq!(fs::read(&index).unwrap(), primary_index);
            assert!(!primary.join(overlap).exists());
            assert_eq!(
                fs::read(worker.join(overlap)).unwrap(),
                b"source commit overlap\n"
            );
        }
        assert_eq!(
            git_bytes(&sibling, &["rev-parse", "HEAD"]),
            at_source.as_bytes()
        );
        assert_eq!(
            fs::read(sibling.join("managed-result.txt")).unwrap(),
            b"managed topic bytes\n"
        );

        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_push_publishes_only_the_observed_commit_to_the_configured_upstream() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::PermissionsExt;

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (_fixture, config) = config();
            let root = config.runtime.workspace();
            let fetch = root.join("fetch.git");
            let push = root.join("push.git");
            let note = root.join("note.txt");
            let index = root.join(".git/index");
            let upstream = "refs/heads/upstream";
            let unrelated = "refs/heads/unrelated";
            let oid = |repository: &Path, rev: &str| {
                String::from_utf8(git_bytes(repository, &["rev-parse", rev]))
                    .unwrap()
                    .trim_end()
                    .to_owned()
            };

            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"committed\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            git(root, &["commit", "-m", "Common base"]);
            let base = oid(root, "HEAD");
            for remote in ["fetch.git", "push.git"] {
                git(root, &["init", "--bare", format, remote]);
                git(
                    root,
                    &[
                        "push",
                        remote,
                        "HEAD:refs/heads/upstream",
                        "HEAD:refs/heads/unrelated",
                    ],
                );
            }
            git(root, &["remote", "add", "origin", "fetch.git"]);
            git(root, &["config", "remote.origin.pushurl", "push.git"]);
            git(root, &["config", "branch.main.remote", "origin"]);
            git(root, &["config", "branch.main.merge", upstream]);
            let receiver_hooks = push.join("custom-hooks");
            fs::create_dir(&receiver_hooks).unwrap();
            git(
                &push,
                &["config", "core.hooksPath", receiver_hooks.to_str().unwrap()],
            );
            for hook in [
                root.join(".git/hooks/pre-push"),
                receiver_hooks.join("pre-receive"),
            ] {
                fs::write(&hook, b"#!/bin/sh\nexit 1\n").unwrap();
                fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
            }

            git(root, &["commit", "--allow-empty", "-m", "Local branch tip"]);
            let expected_head = oid(root, "HEAD");
            // A ref named like the commit must not be treated as the source.
            git(root, &["branch", "--", &expected_head, &base]);
            git(root, &["tag", "-a", "local-only", "-m", "Local tag"]);
            git(root, &["config", "push.followTags", "true"]);
            let request = repo::PushBranchRequest {
                checkout: None,
                expected_head: expected_head.clone(),
                expected_branch: FilePath::Utf8("refs/heads/main".into()),
            };
            fs::write(&note, b"staged\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working\n").unwrap();
            let guarded_index = fs::read(&index).unwrap();
            let refs = |repository: &Path| git_bytes(repository, &["for-each-ref"]);
            let sender_refs = refs(root);
            let fetch_refs = refs(&fetch);
            let initial_push_refs = refs(&push);

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(88), false).await;
            rejected(
                peer.call::<repo::PushBranch>(&request).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();

            let stale_head = repo::PushBranchRequest {
                expected_head: base.clone(),
                ..request.clone()
            };
            let stale_branch = repo::PushBranchRequest {
                expected_branch: FilePath::Utf8("refs/heads/unrelated".into()),
                ..request.clone()
            };
            for stale in [stale_head, stale_branch] {
                rejected(
                    peer.call::<repo::PushBranch>(&stale).await,
                    RpcErrorCode::Conflict,
                );
            }
            assert_eq!(refs(&push), initial_push_refs);

            git(root, &["config", "push.gpgSign", "true"]);
            rejected(
                peer.call::<repo::PushBranch>(&request).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(refs(&push), initial_push_refs);
            assert_eq!(fs::read(&index).unwrap(), guarded_index);
            git(root, &["config", "--unset", "push.gpgSign"]);

            let logs = push.join("logs/refs/heads");
            fs::create_dir_all(&logs).unwrap();
            let alias = logs.join("UPSTREAM");
            let log_entry =
                format!("{base} {base} Fixture <fixture@example.test> 0 +0000\tother ref\n");
            fs::write(&alias, &log_entry).unwrap();
            if logs.join("upstream").exists() {
                git(&push, &["config", "core.logAllRefUpdates", "true"]);
                rejected(
                    peer.call::<repo::PushBranch>(&request).await,
                    RpcErrorCode::Conflict,
                );
                assert_eq!(refs(&push), initial_push_refs);
                assert_eq!(fs::read(&alias).unwrap(), log_entry.as_bytes());
            }
            fs::remove_file(alias).unwrap();

            ok::<repo::PushBranch>(&mut peer, &request).await;
            assert_eq!(oid(&push, upstream), expected_head);
            assert_eq!(oid(&push, unrelated), base);
            assert_eq!(
                git_bytes(&push, &["for-each-ref", "--format=%(refname)"]),
                b"refs/heads/unrelated\nrefs/heads/upstream\n"
            );
            assert_eq!(
                git_bytes(&push, &["show", "upstream:note.txt"]),
                b"committed\n"
            );
            assert_eq!(refs(root), sender_refs);
            assert_eq!(fs::read(&index).unwrap(), guarded_index);
            assert_eq!(fs::read(&note).unwrap(), b"working\n");

            configure_commit_identity(&push);
            let advance = |repository: &Path, reference: &str, message: &str| {
                let tree = format!("{reference}^{{tree}}");
                let commit = git_bytes(
                    repository,
                    &["commit-tree", &tree, "-p", reference, "-m", message],
                );
                let commit = std::str::from_utf8(&commit).unwrap().trim_end();
                git(repository, &["update-ref", reference, commit]);
            };
            advance(&push, upstream, "Advance upstream independently");
            advance(root, "refs/heads/main", "Advance sender independently");
            let advanced_push_refs = refs(&push);
            let diverged = repo::PushBranchRequest {
                expected_head: oid(root, "HEAD"),
                ..request
            };
            rejected(
                peer.call::<repo::PushBranch>(&diverged).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(refs(&push), advanced_push_refs);
            assert_eq!(refs(&fetch), fetch_refs);
            assert_eq!(oid(root, "HEAD"), diverged.expected_head);
            assert_eq!(oid(root, &format!("refs/heads/{expected_head}")), base);
            assert_eq!(
                git_bytes(root, &["symbolic-ref", "HEAD"]),
                b"refs/heads/main\n"
            );
            assert_eq!(fs::read(&index).unwrap(), guarded_index);
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged\n");
            assert_eq!(fs::read(&note).unwrap(), b"working\n");

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
#[ignore = "requires CATE_TEST_FETCH_HTTPS and CATE_TEST_FETCH_REF for a small public Git repository"]
fn admitted_fetch_reads_anonymous_https_into_the_named_tracking_ref() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};

    let endpoint = std::env::var("CATE_TEST_FETCH_HTTPS").unwrap();
    let branch = std::env::var("CATE_TEST_FETCH_REF").unwrap();
    let url = reqwest::Url::parse(&endpoint).expect("absolute HTTPS repository URL");
    assert_eq!(url.scheme(), "https");
    assert!(url.username().is_empty() && url.password().is_none());
    assert!(!matches!(
        url.path().to_ascii_lowercase().as_str(),
        "/cate-fixture/unrelated" | "/cate-fixture/unrelated.git"
    ));
    let source = format!("refs/heads/{branch}");
    let tracking = format!("refs/remotes/public-fixture/{branch}");
    let mapping = format!("+{source}:{tracking}");

    run(async {
        let (fixture, config) = config();
        // The admitted public Fetch must remain anonymous with an unrelated
        // credential already provisioned on the runtime.
        let credential = fixture.root().join("github-credential-fixture.json");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&credential)
            .unwrap()
            .write_all(br#"{"repository":"cate-fixture/unrelated","token":"fixture_only_token"}"#)
            .unwrap();
        let config = config
            .with_github_credential_file(&credential.canonicalize().unwrap())
            .unwrap();
        let root = config.runtime.workspace();
        git(root, &["check-ref-format", &source]);
        git(root, &["check-ref-format", &tracking]);
        git(root, &["init", "-b", "main"]);
        configure_commit_identity(root);
        let note = root.join("note.txt");
        fs::write(&note, b"local committed\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        git(root, &["commit", "-m", "Local baseline"]);
        fs::write(&note, b"local staged\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        fs::write(&note, b"local working\n").unwrap();
        let index = fs::read(root.join(".git/index")).unwrap();
        let head = git_bytes(root, &["rev-parse", "HEAD"]);
        git(root, &["remote", "add", "public-fixture", &endpoint]);
        git(root, &["config", "remote.public-fixture.fetch", &mapping]);

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(89), false).await;
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        ok::<repo::FetchRemote>(
            &mut peer,
            &repo::FetchRemoteRequest {
                remote: Some("public-fixture".into()),
            },
        )
        .await;
        assert_eq!(
            git_bytes(
                root,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/remotes/public-fixture"
                ]
            ),
            format!("{tracking}\n").as_bytes()
        );
        assert_eq!(git_bytes(root, &["cat-file", "-t", &tracking]), b"commit\n");
        assert_eq!(
            git_bytes(root, &["symbolic-ref", "HEAD"]),
            b"refs/heads/main\n"
        );
        assert_eq!(git_bytes(root, &["rev-parse", "HEAD"]), head);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"local staged\n");
        assert_eq!(fs::read(note).unwrap(), b"local working\n");
        assert!(!root.join(".git/FETCH_HEAD").exists());

        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_branch_deletion_preserves_checkout_and_applies_native_merge_rules() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            let note = root.join("note.txt");
            let index = root.join(".git/index");
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"base bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            git(root, &["commit", "-m", "Base"]);
            git(root, &["branch", "merged"]);
            git(root, &["switch", "-c", "unmerged"]);
            git(root, &["commit", "--allow-empty", "-m", "Unmerged"]);
            git(root, &["branch", "published"]);
            git(root, &["switch", "main"]);
            git(root, &["commit", "--allow-empty", "-m", "Main advanced"]);
            git(root, &["branch", "moving"]);

            let no_remote_repository = fixture.root().join("missing-remote");
            git(
                root,
                &[
                    "remote",
                    "add",
                    "origin",
                    no_remote_repository.to_str().unwrap(),
                ],
            );
            git(
                root,
                &["update-ref", "refs/remotes/origin/published", "published"],
            );
            git(
                root,
                &["branch", "--set-upstream-to=origin/published", "published"],
            );
            git(
                root,
                &[
                    "config",
                    "branch.published.description",
                    "Published fixture",
                ],
            );
            git(
                root,
                &["config", "branch.unmerged.description", "Keep this entry"],
            );
            git(root, &["config", "filter.fixture.clean", "/usr/bin/false"]);
            let linked = fixture.root().join("occupied-checkout");
            git(
                root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "occupied",
                    linked.to_str().unwrap(),
                ],
            );

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut peer = Peer::open(&config, Some(87), false).await;
            let inventory = ok::<repo::Branches>(&mut peer, &()).await;
            let request = |name: &str| repo::DeleteBranchRequest {
                checkout: None,
                target: inventory
                    .branches
                    .iter()
                    .find(|branch| branch.name == FilePath::Utf8(format!("refs/heads/{name}")))
                    .unwrap()
                    .clone(),
                expected_head: inventory.head.clone(),
                expected_branch: inventory.current.clone(),
            };

            fs::write(&note, b"staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working bytes\n").unwrap();
            fs::write(root.join("untracked.txt"), b"untracked bytes\n").unwrap();
            let before_index = fs::read(&index).unwrap();
            let before_head = fs::read(root.join(".git/HEAD")).unwrap();
            git(root, &["branch", "-f", "moving", "HEAD~1"]);
            let read_refs = || {
                String::from_utf8(git_bytes(
                    root,
                    &["for-each-ref", "--format=%(refname) %(objectname)"],
                ))
                .unwrap()
            };
            let before_refs = read_refs();

            for refused in [request("moving"), request("unmerged"), request("occupied")] {
                rejected(
                    peer.call::<repo::DeleteBranch>(&refused).await,
                    RpcErrorCode::Conflict,
                );
                assert_eq!(read_refs(), before_refs);
            }
            let lock = root.join(".git/config.lock");
            fs::write(&lock, b"held by another writer").unwrap();
            rejected(
                peer.call::<repo::DeleteBranch>(&request("published")).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(read_refs(), before_refs);
            assert_eq!(fs::read(&lock).unwrap(), b"held by another writer");
            fs::remove_file(lock).unwrap();

            for name in ["merged", "published"] {
                ok::<repo::DeleteBranch>(&mut peer, &request(name)).await;
            }
            let after_refs = read_refs();
            assert_eq!(
                after_refs.lines().collect::<Vec<_>>(),
                before_refs
                    .lines()
                    .filter(|entry| {
                        !entry.starts_with("refs/heads/merged ")
                            && !entry.starts_with("refs/heads/published ")
                    })
                    .collect::<Vec<_>>()
            );
            assert!(!root.join(".git/logs/refs/heads/published").exists());
            let local_config =
                String::from_utf8(git_bytes(root, &["config", "--local", "--list"])).unwrap();
            assert!(
                !local_config
                    .lines()
                    .any(|line| line.starts_with("branch.published."))
            );
            assert!(
                local_config
                    .lines()
                    .any(|line| line == "branch.unmerged.description=Keep this entry")
            );
            assert!(
                local_config
                    .lines()
                    .any(|line| line == "filter.fixture.clean=/usr/bin/false")
            );
            assert_eq!(fs::read(&index).unwrap(), before_index);
            assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), before_head);
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged bytes\n");
            assert_eq!(fs::read(note).unwrap(), b"working bytes\n");
            assert_eq!(
                fs::read(root.join("untracked.txt")).unwrap(),
                b"untracked bytes\n"
            );
            assert_eq!(
                git_bytes(&linked, &["symbolic-ref", "HEAD"]),
                b"refs/heads/occupied\n"
            );
            assert_eq!(fs::read(linked.join("note.txt")).unwrap(), b"base bytes\n");
            assert!(!no_remote_repository.exists());

            git(&linked, &["reset", "--hard", "unmerged"]);
            let worktrees = ok::<repo::Worktrees>(&mut peer, &()).await;
            let [candidate] = worktrees.linked.as_slice() else {
                panic!("expected the occupied linked checkout");
            };
            let selection = repo::WorktreeRepositorySelection {
                registration: candidate.registration.clone(),
                observation: candidate.observation.clone().unwrap(),
            };
            ok::<repo::AdoptWorktree>(
                &mut peer,
                &repo::AdoptWorktreeRequest {
                    registration: selection.registration.clone(),
                    observation: selection.observation.clone(),
                },
            )
            .await;
            let linked_inventory = ok::<repo::WorktreeBranches>(&mut peer, &selection).await;
            let linked_delete = repo::DeleteBranchRequest {
                checkout: Some(selection),
                expected_head: linked_inventory.head,
                expected_branch: linked_inventory.current,
                ..request("unmerged")
            };
            assert_eq!(
                linked_delete.expected_head.as_ref(),
                Some(&linked_delete.target.commit)
            );
            let linked_refs = read_refs();
            rejected(
                peer.call::<repo::DeleteBranch>(&linked_delete).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(read_refs(), linked_refs);
            assert_eq!(fs::read(&index).unwrap(), before_index);

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_branch_cleanup_keeps_refused_and_unconfirmed_branches() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (fixture, config) = config();
            let root = config.runtime.workspace();
            let note = root.join("note.txt");
            let index = root.join(".git/index");
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"base bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            git(root, &["commit", "-m", "Base"]);
            for name in ["merged-first", "merged-last", "unconfirmed", "stale"] {
                git(root, &["branch", name]);
            }
            git(root, &["switch", "-c", "unmerged"]);
            git(root, &["commit", "--allow-empty", "-m", "Unmerged"]);
            git(root, &["switch", "main"]);
            git(root, &["commit", "--allow-empty", "-m", "Main advanced"]);
            let linked = fixture.root().join("occupied-checkout");
            git(
                root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "occupied",
                    linked.to_str().unwrap(),
                ],
            );

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let mut peer = Peer::open(&config, Some(87), false).await;
            let inventory = ok::<repo::Branches>(&mut peer, &()).await;
            let branch = |name: &str| {
                inventory
                    .branches
                    .iter()
                    .find(|branch| branch.name == FilePath::Utf8(format!("refs/heads/{name}")))
                    .unwrap()
                    .clone()
            };
            let targets = [
                "merged-first",
                "unmerged",
                "occupied",
                "stale",
                "merged-last",
            ]
            .into_iter()
            .map(branch)
            .collect();
            let request = repo::CleanupBranchesRequest {
                checkout: None,
                targets,
                expected_head: inventory.head.clone(),
                expected_branch: inventory.current.clone(),
            };

            git(root, &["branch", "-f", "stale", "HEAD"]);
            git(root, &["branch", "after-confirmation"]);
            fs::write(&note, b"staged bytes\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working bytes\n").unwrap();
            let untracked = root.join("untracked.txt");
            fs::write(&untracked, b"untracked bytes\n").unwrap();
            let before_index = fs::read(&index).unwrap();
            let before_head = fs::read(root.join(".git/HEAD")).unwrap();
            let read_refs = || {
                String::from_utf8(git_bytes(
                    root,
                    &["for-each-ref", "--format=%(refname) %(objectname)"],
                ))
                .unwrap()
            };
            let before_refs = read_refs();

            let mut duplicate = request.clone();
            duplicate.targets.push(duplicate.targets[0].clone());
            rejected(
                peer.call::<repo::CleanupBranches>(&duplicate).await,
                RpcErrorCode::InvalidRequest,
            );
            assert_eq!(read_refs(), before_refs);

            let mut aliased = request.clone();
            aliased.targets.push(repo::Branch {
                name: FilePath::UnixBytes(b"refs/heads/merged-first".to_vec()),
                ..aliased.targets[0].clone()
            });
            rejected(
                peer.call::<repo::CleanupBranches>(&aliased).await,
                RpcErrorCode::InvalidRequest,
            );
            assert_eq!(read_refs(), before_refs);

            let mut stale_checkout = request.clone();
            stale_checkout.expected_branch =
                Some(FilePath::Utf8("refs/heads/after-confirmation".into()));
            rejected(
                peer.call::<repo::CleanupBranches>(&stale_checkout).await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(read_refs(), before_refs);

            assert_eq!(
                ok::<repo::CleanupBranches>(&mut peer, &request).await,
                repo::BranchCleanupReceipt {
                    deleted: 2,
                    kept: 3,
                    unconfirmed: 0,
                }
            );
            assert_eq!(
                read_refs().lines().collect::<Vec<_>>(),
                before_refs
                    .lines()
                    .filter(|entry| {
                        !entry.starts_with("refs/heads/merged-first ")
                            && !entry.starts_with("refs/heads/merged-last ")
                    })
                    .collect::<Vec<_>>()
            );
            assert_eq!(fs::read(index).unwrap(), before_index);
            assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), before_head);
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"staged bytes\n");
            assert_eq!(fs::read(note).unwrap(), b"working bytes\n");
            assert_eq!(fs::read(untracked).unwrap(), b"untracked bytes\n");
            assert_eq!(
                git_bytes(&linked, &["symbolic-ref", "HEAD"]),
                b"refs/heads/occupied\n"
            );
            assert_eq!(fs::read(linked.join("note.txt")).unwrap(), b"base bytes\n");

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_stash_saves_tracked_changes_and_retains_conflicting_entry() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    for format in ["--object-format=sha1", "--object-format=sha256"] {
        run(async {
            let (_fixture, config) = config();
            let root = config.runtime.workspace();
            let note = root.join("note.txt");
            let other = root.join("other.txt");
            let untracked = root.join("untracked.txt");
            git(root, &["init", format, "-b", "main"]);
            configure_commit_identity(root);
            fs::write(&note, b"base note\n").unwrap();
            fs::write(&other, b"base other\n").unwrap();
            git(root, &["add", "--", "note.txt", "other.txt"]);
            git(root, &["commit", "-m", "Initial tree"]);
            let base = String::from_utf8(git_bytes(root, &["rev-parse", "HEAD"]))
                .unwrap()
                .trim_end()
                .to_owned();

            let runtime = config
                .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
                .await
                .unwrap();
            let trust = runtime.trust();
            let (stop, task) = serve(runtime);
            let mut peer = Peer::open(&config, Some(91), false).await;
            let location = repo::StashStateRequest { checkout: None };
            rejected(
                peer.call::<repo::ReadStash>(&location).await,
                RpcErrorCode::Unauthorized,
            );
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .unwrap();
            let initial = ok::<repo::ReadStash>(&mut peer, &location).await;
            assert_eq!(initial.checkout, None);
            assert_eq!(initial.head.as_deref(), Some(base.as_str()));
            assert_eq!(
                initial.branch,
                Some(FilePath::Utf8("refs/heads/main".into()))
            );
            assert!(initial.top.is_none());

            fs::write(&note, b"staged note\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            fs::write(&note, b"working note\n").unwrap();
            fs::write(&untracked, b"keep untracked\n").unwrap();
            ok::<repo::ApplyStash>(
                &mut peer,
                &repo::StashRequest {
                    observation: initial,
                    operation: repo::StashOperation::Save {
                        message: Some("observed tracked edits".into()),
                    },
                },
            )
            .await;
            let saved = ok::<repo::ReadStash>(&mut peer, &location).await;
            let saved_tip = saved.top.clone().expect("new stash tip");
            assert_eq!(fs::read(&note).unwrap(), b"base note\n");
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"base note\n");
            assert_eq!(fs::read(&untracked).unwrap(), b"keep untracked\n");
            assert_eq!(
                git_bytes(root, &["show", "refs/stash^2:note.txt"]),
                b"staged note\n"
            );
            assert_eq!(
                git_bytes(root, &["show", "refs/stash:note.txt"]),
                b"working note\n"
            );
            assert_eq!(
                git_bytes(root, &["rev-parse", "refs/stash"]),
                format!("{saved_tip}\n").into_bytes()
            );
            assert!(
                String::from_utf8(git_bytes(root, &["log", "-1", "--format=%s", "refs/stash"]))
                    .unwrap()
                    .contains("observed tracked edits")
            );

            let saved_index = fs::read(root.join(".git/index")).unwrap();
            git(root, &["config", "merge.fixture.driver", "/usr/bin/false"]);
            rejected(
                peer.call::<repo::ApplyStash>(&repo::StashRequest {
                    observation: saved.clone(),
                    operation: repo::StashOperation::Pop,
                })
                .await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(ok::<repo::ReadStash>(&mut peer, &location).await, saved);
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), saved_index);
            assert_eq!(fs::read(&note).unwrap(), b"base note\n");
            git(root, &["config", "--unset", "merge.fixture.driver"]);

            fs::write(&other, b"terminal stash\n").unwrap();
            git(root, &["stash", "push", "--quiet", "-m", "Terminal stash"]);
            let latest = ok::<repo::ReadStash>(&mut peer, &location).await;
            assert_ne!(latest.top.as_ref(), Some(&saved_tip));
            let staged_before = fs::read(root.join(".git/index")).unwrap();
            rejected(
                peer.call::<repo::ApplyStash>(&repo::StashRequest {
                    observation: saved,
                    operation: repo::StashOperation::Pop,
                })
                .await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(ok::<repo::ReadStash>(&mut peer, &location).await, latest);
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), staged_before);
            assert_eq!(fs::read(&other).unwrap(), b"base other\n");
            ok::<repo::ApplyStash>(
                &mut peer,
                &repo::StashRequest {
                    observation: latest,
                    operation: repo::StashOperation::Pop,
                },
            )
            .await;
            assert_eq!(fs::read(&other).unwrap(), b"terminal stash\n");
            assert_eq!(git_bytes(root, &["show", ":other.txt"]), b"base other\n");
            git(root, &["restore", "--", "other.txt"]);

            fs::write(&note, b"committed overlap\n").unwrap();
            git(root, &["add", "--", "note.txt"]);
            git(root, &["commit", "-m", "Overlapping edit"]);
            let conflict = ok::<repo::ReadStash>(&mut peer, &location).await;
            assert_eq!(conflict.top.as_ref(), Some(&saved_tip));
            rejected(
                peer.call::<repo::ApplyStash>(&repo::StashRequest {
                    observation: conflict.clone(),
                    operation: repo::StashOperation::Pop,
                })
                .await,
                RpcErrorCode::Conflict,
            );
            assert_eq!(ok::<repo::ReadStash>(&mut peer, &location).await, conflict);
            assert_eq!(
                git_bytes(root, &["show", ":2:note.txt"]),
                b"committed overlap\n"
            );
            assert_eq!(git_bytes(root, &["show", ":3:note.txt"]), b"working note\n");
            assert_eq!(fs::read(&untracked).unwrap(), b"keep untracked\n");

            git(root, &["reset", "--hard", &base]);
            let restore = ok::<repo::ReadStash>(&mut peer, &location).await;
            assert_eq!(restore.top.as_ref(), Some(&saved_tip));
            ok::<repo::ApplyStash>(
                &mut peer,
                &repo::StashRequest {
                    observation: restore,
                    operation: repo::StashOperation::Pop,
                },
            )
            .await;
            assert_eq!(fs::read(&note).unwrap(), b"working note\n");
            assert_eq!(git_bytes(root, &["show", ":note.txt"]), b"base note\n");
            assert_eq!(fs::read(untracked).unwrap(), b"keep untracked\n");
            assert!(
                ok::<repo::ReadStash>(&mut peer, &location)
                    .await
                    .top
                    .is_none()
            );

            drop(peer);
            stop.send(()).unwrap();
            task.await.unwrap();
        });
    }
}

#[test]
fn admitted_stash_mutates_only_the_selected_linked_checkout() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let linked = fixture.root().join("linked-stash");
        let note = root.join("note.txt");
        let linked_note = linked.join("note.txt");
        git(root, &["init", "-b", "main"]);
        configure_commit_identity(root);
        fs::write(&note, b"base note\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        git(root, &["commit", "-m", "Initial tree"]);
        git(
            root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        for (path, contents) in [
            (&note, b"primary staged\n".as_slice()),
            (&linked_note, b"linked staged\n".as_slice()),
        ] {
            fs::write(path, contents).unwrap();
            git(path.parent().unwrap(), &["add", "--", "note.txt"]);
        }
        fs::write(&note, b"primary working\n").unwrap();
        fs::write(&linked_note, b"linked working\n").unwrap();
        let primary_index = fs::read(root.join(".git/index")).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut peer = Peer::open(&config, Some(92), false).await;
        let inventory = ok::<repo::Worktrees>(&mut peer, &()).await;
        let [entry] = inventory.linked.as_slice() else {
            panic!("expected one linked checkout");
        };
        let selection = repo::WorktreeRepositorySelection {
            registration: entry.registration.clone(),
            observation: entry.observation.clone().unwrap(),
        };
        let location = repo::StashStateRequest {
            checkout: Some(selection.clone()),
        };
        rejected(
            peer.call::<repo::ReadStash>(&location).await,
            RpcErrorCode::Unauthorized,
        );
        ok::<repo::AdoptWorktree>(
            &mut peer,
            &repo::AdoptWorktreeRequest {
                registration: selection.registration,
                observation: selection.observation,
            },
        )
        .await;
        let initial = ok::<repo::ReadStash>(&mut peer, &location).await;
        assert_eq!(initial.checkout, location.checkout);
        assert_eq!(
            initial.branch,
            Some(FilePath::Utf8("refs/heads/linked".into()))
        );
        assert!(initial.top.is_none());

        ok::<repo::ApplyStash>(
            &mut peer,
            &repo::StashRequest {
                observation: initial,
                operation: repo::StashOperation::Save { message: None },
            },
        )
        .await;
        assert_eq!(fs::read(&linked_note).unwrap(), b"base note\n");
        assert_eq!(git_bytes(&linked, &["show", ":note.txt"]), b"base note\n");
        assert_eq!(fs::read(&note).unwrap(), b"primary working\n");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(
            git_bytes(root, &["show", "refs/stash:note.txt"]),
            b"linked working\n"
        );
        let saved = ok::<repo::ReadStash>(&mut peer, &location).await;
        let primary =
            ok::<repo::ReadStash>(&mut peer, &repo::StashStateRequest { checkout: None }).await;
        assert_eq!(primary.top, saved.top);

        ok::<repo::ApplyStash>(
            &mut peer,
            &repo::StashRequest {
                observation: saved,
                operation: repo::StashOperation::Pop,
            },
        )
        .await;
        assert_eq!(fs::read(linked_note).unwrap(), b"linked working\n");
        assert_eq!(fs::read(note).unwrap(), b"primary working\n");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert!(
            ok::<repo::ReadStash>(&mut peer, &location)
                .await
                .top
                .is_none()
        );

        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn trusted_worktree_inventory_verifies_reciprocal_git_registrations() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    async fn inventory(peer: &mut Peer) -> repo::WorktreeInventory {
        let reply = peer.call::<repo::Worktrees>(&()).await;
        let Reply::Ok(value) = reply else {
            panic!("worktree inventory failed: {reply:?}");
        };
        repo::Worktrees::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(78), false).await;
        rejected(
            peer.call::<repo::Worktrees>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        assert!(!inventory(&mut peer).await.repository_present);

        init_git(root);
        let ready = fixture.root().join("ready-checkout");
        let missing = fixture.root().join("missing-checkout");
        let unrelated = fixture.root().join("unrelated-checkout");
        for (path, branch) in [
            (&ready, "ready"),
            (&missing, "missing"),
            (&unrelated, "unrelated"),
        ] {
            git(
                root,
                &["worktree", "add", "-b", branch, path.to_str().unwrap()],
            );
        }
        git(root, &["worktree", "lock", ready.to_str().unwrap()]);
        let registrations = root.join(".git/worktrees");
        fs::write(
            registrations.join("ready-checkout/gitdir"),
            b"../../../../ready-checkout/.git\n",
        )
        .unwrap();
        fs::write(
            ready.join(".git"),
            b"gitdir: ../p/.git/worktrees/ready-checkout\n",
        )
        .unwrap();
        fs::remove_dir_all(&missing).unwrap();
        fs::write(unrelated.join(".git"), b"gitdir: ../p/.git\n").unwrap();

        let checked = inventory(&mut peer).await;
        assert!(checked.repository_present);
        let observation = checked.linked[1].observation.as_ref().unwrap();
        assert_eq!(observation.len(), 64);
        assert_eq!(
            checked.linked,
            [
                repo::LinkedWorktree {
                    registration: FilePath::Utf8("missing-checkout".into()),
                    locked: false,
                    observation: None,
                    checkout: repo::LinkedCheckout::Missing {
                        path: FilePath::Utf8(
                            root.parent()
                                .unwrap()
                                .join("missing-checkout")
                                .to_str()
                                .unwrap()
                                .into()
                        )
                    }
                },
                repo::LinkedWorktree {
                    registration: FilePath::Utf8("ready-checkout".into()),
                    locked: true,
                    observation: Some(observation.clone()),
                    checkout: repo::LinkedCheckout::Ready {
                        path: FilePath::Utf8(
                            ready.canonicalize().unwrap().to_str().unwrap().into()
                        )
                    }
                },
                repo::LinkedWorktree {
                    registration: FilePath::Utf8("unrelated-checkout".into()),
                    locked: false,
                    observation: None,
                    checkout: repo::LinkedCheckout::Unverified
                },
            ]
        );
        for counter in 0..repo::MAX_LINKED_WORKTREES {
            fs::create_dir(registrations.join(format!("extra-{counter}"))).unwrap();
        }
        rejected(
            peer.call::<repo::Worktrees>(&()).await,
            RpcErrorCode::ResourceExhausted,
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn linked_repository_reads_require_the_exact_owned_checkout() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        fs::write(root.join("note.txt"), "base\n").unwrap();
        git(root, &["add", "--", "note.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        );
        let linked = fixture.root().join("linked");
        git(
            root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        fs::write(root.join("note.txt"), "primary change\n").unwrap();
        fs::write(linked.join("note.txt"), "linked change\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut member = Peer::open(&config, Some(78), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut selection = repo::WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "0".repeat(64),
        };
        let mut external_file = repo::ExternalFileRequest {
            checkout: selection.clone(),
            path: FilePath::UnixBytes(b"note.txt".to_vec()),
        };
        rejected(
            member
                .call::<repo::ResolveExternalFile>(&external_file)
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::WorktreeStatus>(&selection).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let candidate = output::<repo::Worktrees>(member.call::<repo::Worktrees>(&()).await)
            .linked
            .remove(0);
        assert_eq!(candidate.registration, selection.registration);
        selection.observation = candidate.observation.unwrap();
        external_file.checkout = selection.clone();
        rejected(
            visitor
                .call::<repo::ResolveExternalFile>(&external_file)
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member
                .call::<repo::ResolveExternalFile>(&external_file)
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            visitor.call::<repo::WorktreeStatus>(&selection).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::WorktreeStatus>(&selection).await,
            RpcErrorCode::Unauthorized,
        );
        let combined_status = repo::CombinedStatusRequest {
            checkout: Some(selection.clone()),
            ignore_whitespace: false,
        };
        rejected(
            visitor.call::<repo::CombinedStatus>(&combined_status).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::CombinedStatus>(&combined_status).await,
            RpcErrorCode::Unauthorized,
        );
        let start_watch = repo::WorktreeWatchRequest {
            checkout: selection.clone(),
            after: None,
        };
        rejected(
            visitor.call::<repo::WorktreeWatch>(&start_watch).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member.call::<repo::WorktreeWatch>(&start_watch).await,
            RpcErrorCode::Unauthorized,
        );
        let adoption = repo::AdoptWorktreeRequest {
            registration: selection.registration.clone(),
            observation: selection.observation.clone(),
        };
        output::<repo::AdoptWorktree>(member.call::<repo::AdoptWorktree>(&adoption).await);
        let external = ok::<repo::ResolveExternalFile>(&mut member, &external_file)
            .await
            .expect("an adopted checkout outside the workspace");
        assert_eq!(
            external.workspace,
            FilePath::Utf8(linked.canonicalize().unwrap().to_str().unwrap().to_owned())
        );
        assert_eq!(external.proof.path, external_file.path);
        let directory = fs::metadata(&linked).unwrap();
        let file = fs::metadata(linked.join("note.txt")).unwrap();
        assert_eq!(external.proof.directory, [directory.dev(), directory.ino()]);
        assert_eq!(external.proof.file, [file.dev(), file.ino()]);
        let destination = EngineConfig::new(&linked, &fixture.root().join("e")).unwrap();
        let (stop_destination, destination_task) = start(&destination).await;
        let mut destination_peer = Peer::open(&destination, Some(104), false).await;
        let handoff = rpc::HandoffFileReadRequest {
            read: 1,
            proof: external.proof.clone(),
            max_bytes: 64,
        };
        let capture = ok::<rpc::ReadHandoff>(&mut destination_peer, &handoff).await;
        assert_eq!(
            download(&destination, 104, capture.clone()).await.unwrap(),
            fs::read(linked.join("note.txt")).unwrap()
        );
        assert!(destination_peer.release(&capture).await);
        let mut wrong_root = handoff;
        wrong_root.read += 1;
        wrong_root.proof.directory[1] ^= 1;
        rejected(
            destination_peer.call::<rpc::ReadHandoff>(&wrong_root).await,
            RpcErrorCode::Conflict,
        );
        drop(destination_peer);
        stop_destination.send(()).unwrap();
        destination_task.await.unwrap();
        for (path, code) in [
            ("../note.txt", RpcErrorCode::InvalidRequest),
            ("missing.txt", RpcErrorCode::Gone),
        ] {
            rejected(
                member
                    .call::<repo::ResolveExternalFile>(&repo::ExternalFileRequest {
                        path: FilePath::Utf8(path.into()),
                        ..external_file.clone()
                    })
                    .await,
                code,
            );
        }

        symlink("note.txt", linked.join("alias.txt")).unwrap();
        rejected(
            member
                .call::<repo::ResolveExternalFile>(&repo::ExternalFileRequest {
                    path: FilePath::Utf8("alias.txt".into()),
                    ..external_file.clone()
                })
                .await,
            RpcErrorCode::Conflict,
        );
        fs::remove_file(linked.join("alias.txt")).unwrap();
        fs::hard_link(linked.join("note.txt"), linked.join("alias.txt")).unwrap();
        rejected(
            member
                .call::<repo::ResolveExternalFile>(&external_file)
                .await,
            RpcErrorCode::Conflict,
        );
        fs::remove_file(linked.join("alias.txt")).unwrap();
        rejected(
            member
                .call::<rpc::OpenWorktreeText>(&rpc::text::OpenWorktree {
                    checkout: selection.clone(),
                    path: FilePath::Utf8("note.txt".into()),
                })
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            member
                .call::<rpc::ReadWorktree>(&rpc::WorktreeFileReadRequest {
                    read: 1,
                    checkout: selection.clone(),
                    path: FilePath::Utf8("note.txt".into()),
                    max_bytes: rpc::MAX_FILE_READ_BYTES,
                })
                .await,
            RpcErrorCode::Unauthorized,
        );

        let linked_only = linked.join("linked only.txt");
        fs::write(&linked_only, "first\nsecond\n").unwrap();
        let inventory = output::<repo::CombinedStatus>(
            member.call::<repo::CombinedStatus>(&combined_status).await,
        );
        assert_eq!(inventory.rows.len(), 2);
        let linked_row = inventory
            .rows
            .iter()
            .find(|row| row.index_path == FilePath::Utf8("linked only.txt".into()))
            .unwrap();
        assert_eq!(
            linked_row.working.as_ref().unwrap().kind,
            repo::ChangeKind::Untracked
        );
        assert_eq!(
            linked_row.net,
            Some(repo::DiffLineCounts {
                additions: 2,
                deletions: 0
            })
        );
        let primary_inventory = output::<repo::CombinedStatus>(
            member
                .call::<repo::CombinedStatus>(&repo::CombinedStatusRequest {
                    checkout: None,
                    ignore_whitespace: false,
                })
                .await,
        );
        assert_eq!(primary_inventory.rows.len(), 1);
        assert_eq!(
            primary_inventory.rows[0].index_path,
            FilePath::Utf8("note.txt".into())
        );
        fs::write(linked.join("note.txt"), "b a s e\n").unwrap();
        let filtered = output::<repo::CombinedStatus>(
            member
                .call::<repo::CombinedStatus>(&repo::CombinedStatusRequest {
                    ignore_whitespace: true,
                    ..combined_status.clone()
                })
                .await,
        );
        assert_eq!(filtered.rows.as_slice(), std::slice::from_ref(linked_row));
        fs::write(linked.join("note.txt"), "linked change\n").unwrap();
        fs::remove_file(&linked_only).unwrap();

        let selected =
            output::<repo::WorktreeStatus>(member.call::<repo::WorktreeStatus>(&selection).await);
        let [row] = selected.changes.as_slice() else {
            panic!("expected the linked change")
        };
        assert_eq!(row.path, FilePath::Utf8("note.txt".into()));
        assert_eq!(row.area, repo::ChangeArea::Working);
        let request = repo::WorktreeDiffRequest {
            checkout: selection.clone(),
            diff: repo::DiffRequest {
                comparison: repo::Comparison::Working,
                path: row.path.clone(),
                previous_path: None,
            },
        };
        let diff = output::<repo::WorktreeDiff>(member.call::<repo::WorktreeDiff>(&request).await);
        let combined = repo::CombinedDiffRequest {
            checkout: Some(selection.clone()),
            staged: None,
            working: Some(row.clone()),
        };
        rejected(
            visitor.call::<repo::CombinedDiff>(&combined).await,
            RpcErrorCode::Unauthorized,
        );
        let expanded =
            output::<repo::CombinedDiff>(member.call::<repo::CombinedDiff>(&combined).await);
        assert_eq!(expanded.working.as_ref(), Some(&diff));
        assert!(expanded.staged.is_none());
        assert_eq!(
            expanded.net,
            Some(repo::DiffLineCounts {
                additions: 1,
                deletions: 1
            })
        );
        assert_eq!(
            diff.old,
            repo::DiffSide::Text {
                text: "base\n".into()
            }
        );
        assert_eq!(
            diff.new,
            repo::DiffSide::Text {
                text: "linked change\n".into()
            }
        );
        let primary = output::<repo::Diff>(member.call::<repo::Diff>(&request.diff).await);
        assert_eq!(
            primary.new,
            repo::DiffSide::Text {
                text: "primary change\n".into()
            }
        );

        let repo::WorktreeWatchResult::Changed { cursor, status } =
            output::<repo::WorktreeWatch>(member.call::<repo::WorktreeWatch>(&start_watch).await)
        else {
            panic!("expected initial linked worktree snapshot");
        };
        assert_eq!(cursor.checkout, selection);
        assert_eq!(status, selected);
        let after = repo::WorktreeWatchRequest {
            after: Some(cursor.clone()),
            ..start_watch
        };
        fs::write(root.join("note.txt"), "another primary change\n").unwrap();
        assert_eq!(
            output::<repo::WorktreeWatch>(member.call::<repo::WorktreeWatch>(&after).await),
            repo::WorktreeWatchResult::Unchanged {
                cursor: cursor.clone()
            },
        );

        let mut wrong_scope = after.clone();
        wrong_scope.after.as_mut().unwrap().checkout.registration = FilePath::Utf8("other".into());
        rejected(
            member.call::<repo::WorktreeWatch>(&wrong_scope).await,
            RpcErrorCode::InvalidRequest,
        );
        let edit = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            fs::write(linked.join("note.txt"), "linked edit!!\n").unwrap();
        };
        let (reply, ()) = tokio::join!(member.call::<repo::WorktreeWatch>(&after), edit);
        let repo::WorktreeWatchResult::Changed {
            cursor: edited,
            status,
        } = output::<repo::WorktreeWatch>(reply)
        else {
            panic!("expected a changed linked worktree snapshot");
        };
        assert_eq!(status, selected);
        assert_eq!(edited.status, cursor.status);
        assert_ne!(edited.content, cursor.content);

        let after_edit = repo::WorktreeWatchRequest {
            after: Some(edited),
            ..after
        };
        let revoke = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: false,
                })
                .await
                .unwrap();
        };
        let (reply, ()) = tokio::join!(member.call::<repo::WorktreeWatch>(&after_edit), revoke);
        rejected(reply, RpcErrorCode::Unauthorized);
        timeout(Duration::from_secs(2), async {
            loop {
                match trust
                    .change(TrustChange {
                        expected: trust.current().cursor,
                        trusted: true,
                    })
                    .await
                {
                    Ok(_) => break,
                    Err(cate_engine::TrustError::Capacity) => {
                        tokio::time::sleep(Duration::from_millis(5)).await
                    }
                    Err(error) => panic!("trust could not be restored: {error}"),
                }
            }
        })
        .await
        .unwrap();

        let mut index_request = repo::IndexEditRequest {
            checkout: Some(selection.clone()),
            path: request.diff.path.clone(),
            previous_path: None,
            edit: repo::IndexEdit::Stage,
        };
        rejected(
            visitor.call::<repo::PrepareIndexEdit>(&index_request).await,
            RpcErrorCode::Unauthorized,
        );
        let plan = output::<repo::PrepareIndexEdit>(
            member.call::<repo::PrepareIndexEdit>(&index_request).await,
        );
        assert_eq!(
            plan.diff.new,
            repo::DiffSide::Text {
                text: "linked edit!!\n".into()
            }
        );
        let mut cross_scope = plan.clone();
        cross_scope.request.checkout = None;
        rejected(
            member.call::<repo::ApplyIndexEdit>(&cross_scope).await,
            RpcErrorCode::Conflict,
        );
        let primary_index = fs::read(root.join(".git/index")).unwrap();
        output::<repo::ApplyIndexEdit>(member.call::<repo::ApplyIndexEdit>(&plan).await);
        assert_eq!(
            git_bytes(&linked, &["show", ":note.txt"]),
            b"linked edit!!\n"
        );
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(
            fs::read(linked.join("note.txt")).unwrap(),
            b"linked edit!!\n"
        );
        index_request.edit = repo::IndexEdit::Unstage;
        let unstage = output::<repo::PrepareIndexEdit>(
            member.call::<repo::PrepareIndexEdit>(&index_request).await,
        );
        output::<repo::ApplyIndexEdit>(member.call::<repo::ApplyIndexEdit>(&unstage).await);
        assert_eq!(git_bytes(&linked, &["show", ":note.txt"]), b"base\n");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(
            fs::read(linked.join("note.txt")).unwrap(),
            b"linked edit!!\n"
        );
        let discard_request = repo::DiscardRequest {
            checkout: Some(selection.clone()),
            path: request.diff.path.clone(),
        };
        rejected(
            visitor.call::<repo::PrepareDiscard>(&discard_request).await,
            RpcErrorCode::Unauthorized,
        );
        let discard = ok::<repo::PrepareDiscard>(&mut member, &discard_request).await;
        let mut cross_scope = discard.clone();
        cross_scope.request.checkout = None;
        rejected(
            member.call::<repo::ApplyDiscard>(&cross_scope).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read(linked.join("note.txt")).unwrap(),
            b"linked edit!!\n"
        );
        let admin = root.join(".git/worktrees/linked/index");
        let linked_index = fs::read(&admin).unwrap();
        ok::<repo::ApplyDiscard>(&mut member, &discard).await;
        assert_eq!(fs::read(linked.join("note.txt")).unwrap(), b"base\n");
        assert_eq!(fs::read(&admin).unwrap(), linked_index);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(
            fs::read(root.join("note.txt")).unwrap(),
            b"another primary change\n"
        );
        let linked_file = linked.join("note.txt");
        fs::write(&linked_file, b"linked staged discard\n").unwrap();
        git(&linked, &["add", "--", "note.txt"]);
        let staged_linked_index = fs::read(&admin).unwrap();
        fs::remove_file(&linked_file).unwrap();
        let deleted = ok::<repo::PrepareDiscard>(&mut member, &discard_request).await;
        assert_eq!(deleted.diff.new, repo::DiffSide::Missing);
        assert_eq!(
            deleted.diff.old,
            repo::DiffSide::Text {
                text: "linked staged discard\n".into()
            }
        );
        ok::<repo::ApplyDiscard>(&mut member, &deleted).await;
        assert_eq!(fs::read(&linked_file).unwrap(), b"linked staged discard\n");
        assert_eq!(fs::metadata(&linked_file).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&admin).unwrap(), staged_linked_index);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), primary_index);
        assert_eq!(
            fs::read(root.join("note.txt")).unwrap(),
            b"another primary change\n"
        );
        fs::write(linked.join("note.txt"), b"linked edit!!\n").unwrap();
        let retired_discard = ok::<repo::PrepareDiscard>(&mut member, &discard_request).await;
        index_request.edit = repo::IndexEdit::Stage;
        let retired = output::<repo::PrepareIndexEdit>(
            member.call::<repo::PrepareIndexEdit>(&index_request).await,
        );

        let forged = repo::WorktreeRepositorySelection {
            observation: "f".repeat(64),
            ..selection.clone()
        };
        rejected(
            member.call::<repo::WorktreeStatus>(&forged).await,
            RpcErrorCode::Conflict,
        );
        let invalid = repo::WorktreeRepositorySelection {
            registration: FilePath::Utf8("../linked".into()),
            ..selection
        };
        rejected(
            member.call::<repo::WorktreeStatus>(&invalid).await,
            RpcErrorCode::InvalidRequest,
        );
        let parked = fixture.root().join("parked");
        fs::rename(&linked, &parked).unwrap();
        fs::create_dir(&linked).unwrap();
        fs::copy(parked.join(".git"), linked.join(".git")).unwrap();
        fs::write(linked.join("note.txt"), "replacement content\n").unwrap();
        rejected(
            member
                .call::<repo::ResolveExternalFile>(&external_file)
                .await,
            RpcErrorCode::Conflict,
        );
        rejected(
            member.call::<repo::ApplyDiscard>(&retired_discard).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read(parked.join("note.txt")).unwrap(),
            b"linked edit!!\n"
        );
        assert_eq!(
            fs::read(linked.join("note.txt")).unwrap(),
            b"replacement content\n"
        );
        rejected(
            member.call::<repo::ApplyIndexEdit>(&retired).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            member.call::<repo::WorktreeDiff>(&request).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            member.call::<repo::CombinedStatus>(&combined_status).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            member.call::<repo::WorktreeWatch>(&after_edit).await,
            RpcErrorCode::Conflict,
        );
        drop(member);
        drop(visitor);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn trusted_worktree_adoption_coalesces_and_reports_stale_records_after_restart() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let external = fixture.root().join("external");
        git(
            root,
            &[
                "worktree",
                "add",
                "--detach",
                external.to_str().unwrap(),
                "HEAD",
            ],
        );
        let mut adopt = repo::AdoptWorktreeRequest {
            registration: FilePath::Utf8("external".into()),
            observation: "0".repeat(64),
        };

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(78), false).await;
        let mut other = Peer::open(&config, Some(79), false).await;
        rejected(
            peer.call::<repo::AdoptWorktree>(&adopt).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let inventory = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        rejected(
            peer.call::<repo::AdoptWorktree>(&adopt).await,
            RpcErrorCode::Conflict,
        );
        adopt.observation = inventory.linked[0].observation.clone().unwrap();
        let (first, duplicate) = tokio::join!(
            peer.call::<repo::AdoptWorktree>(&adopt),
            other.call::<repo::AdoptWorktree>(&adopt),
        );
        let adopted = output::<repo::AdoptWorktree>(first);
        assert_eq!(adopted, output::<repo::AdoptWorktree>(duplicate));
        assert_eq!(adopted.registration, adopt.registration);
        drop((trust, peer, other));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(78), false).await;
        let recorded = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        assert_eq!(recorded.linked, [adopted]);
        assert_eq!(
            recorded.records,
            [repo::WorktreeRecord::Adopted {
                registration: adopt.registration.clone(),
            }]
        );

        fs::remove_file(external.join(".git")).unwrap();
        let recorded = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        assert_eq!(
            recorded.records,
            [repo::WorktreeRecord::Stale {
                registration: adopt.registration.clone(),
            }]
        );
        rejected(
            peer.call::<repo::AdoptWorktree>(&adopt).await,
            RpcErrorCode::Conflict,
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn forgetting_a_verified_stale_worktree_preserves_external_files_and_fences_old_records() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    async fn forgettable(peer: &mut Peer) -> repo::ForgetWorktreeRequest {
        let inventory = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        let [
            repo::WorktreeRecord::StaleAdoption {
                registration,
                observation,
            },
        ] = inventory.records.as_slice()
        else {
            panic!(
                "expected one recoverable stale adoption: {:?}",
                inventory.records
            );
        };
        repo::ForgetWorktreeRequest {
            registration: registration.clone(),
            observation: observation.clone(),
        }
    }

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let external = fixture.root().join("external");
        git(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "external-branch",
                external.to_str().unwrap(),
            ],
        );
        let preserved = b"surviving untracked work";
        fs::write(external.join("note.txt"), preserved).unwrap();
        let branch = root.join(".git/refs/heads/external-branch");
        let branch_bytes = fs::read(&branch).unwrap();
        let admin = root.join(".git/worktrees/external");
        let saved_admin = fixture.root().join("saved-registration");
        let head = fs::read(admin.join("HEAD")).unwrap();
        let gitfile = fs::read(external.join(".git")).unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(90), false).await;
        let registration = FilePath::Utf8("external".into());
        let wrong = repo::ForgetWorktreeRequest {
            registration: registration.clone(),
            observation: "0".repeat(64),
        };
        rejected(
            peer.call::<repo::ForgetWorktree>(&wrong).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let current = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        let adopt = repo::AdoptWorktreeRequest {
            registration: registration.clone(),
            observation: current.linked[0].observation.clone().unwrap(),
        };
        output::<repo::AdoptWorktree>(peer.call::<repo::AdoptWorktree>(&adopt).await);

        fs::rename(&admin, &saved_admin).unwrap();
        let observed = forgettable(&mut peer).await;
        fs::rename(&saved_admin, &admin).unwrap();
        rejected(
            peer.call::<repo::ForgetWorktree>(&observed).await,
            RpcErrorCode::Conflict,
        );

        let moved_checkout = fixture.root().join("saved-checkout");
        fs::rename(&external, &moved_checkout).unwrap();
        let missing_checkout = forgettable(&mut peer).await;
        assert_ne!(missing_checkout, observed);
        fs::rename(&moved_checkout, &external).unwrap();
        rejected(
            peer.call::<repo::ForgetWorktree>(&missing_checkout).await,
            RpcErrorCode::Conflict,
        );

        fs::rename(&admin, &saved_admin).unwrap();
        assert_eq!(forgettable(&mut peer).await, observed);
        output::<repo::ForgetWorktree>(peer.call::<repo::ForgetWorktree>(&observed).await);
        assert_eq!(fs::read(external.join("note.txt")).unwrap(), preserved);
        assert_eq!(fs::read(external.join(".git")).unwrap(), gitfile);
        assert_eq!(fs::read(saved_admin.join("HEAD")).unwrap(), head);
        assert_eq!(fs::read(&branch).unwrap(), branch_bytes);

        fs::rename(&saved_admin, &admin).unwrap();
        output::<repo::AdoptWorktree>(peer.call::<repo::AdoptWorktree>(&adopt).await);
        fs::rename(&admin, &saved_admin).unwrap();
        rejected(
            peer.call::<repo::ForgetWorktree>(&observed).await,
            RpcErrorCode::Conflict,
        );
        let current = forgettable(&mut peer).await;
        assert_ne!(current, observed);
        output::<repo::ForgetWorktree>(peer.call::<repo::ForgetWorktree>(&current).await);
        drop((trust, peer));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(90), false).await;
        let current = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        assert!(current.records.is_empty());
        assert_eq!(fs::read(external.join("note.txt")).unwrap(), preserved);
        assert_eq!(fs::read(branch).unwrap(), branch_bytes);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

// A 1×1 RGB PNG with a fixed header and one of three compressed pixel rows.
fn repository_image_fixture(data: &[u8; 16]) -> Vec<u8> {
    let header =
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\0\0\0\x0cIDAT";
    let footer = b"\0\0\0\0IEND\xaeB\x60\x82";
    [header.as_slice(), data, footer].concat()
}

const REPOSITORY_IMAGE_RED: [u8; 16] = [
    0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef,
];
const REPOSITORY_IMAGE_GREEN: [u8; 16] = [
    0x78, 0x9c, 0x63, 0x60, 0xf8, 0xcf, 0x00, 0x00, 0x02, 0x02, 0x01, 0x00, 0x7b, 0x09, 0x81, 0x78,
];
const REPOSITORY_IMAGE_BLUE: [u8; 16] = [
    0x78, 0x9c, 0x63, 0x60, 0x60, 0xf8, 0x0f, 0x00, 0x01, 0x03, 0x01, 0x00, 0x08, 0x89, 0xc2, 0xec,
];

fn commit_repository_image(root: &Path) -> String {
    git(
        root,
        &[
            "-c",
            "user.name=Cate Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            "image fixture",
        ],
    );
    String::from_utf8(git_bytes(root, &["rev-parse", "HEAD"]))
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn repository_image_reads_capture_exact_comparison_sides_and_retire_bulk() {
    use RepositoryImageSide::{Bytes, Missing, Unavailable};
    use cate_protocol::{
        repository_rpc::{
            self as repo, Comparison, DiffRequest, RepositoryImagePair, RepositoryImageSide,
        },
        trust_rpc::TrustChange,
    };

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let path = root.join("preview.png");
        let red = repository_image_fixture(&REPOSITORY_IMAGE_RED);
        let green = repository_image_fixture(&REPOSITORY_IMAGE_GREEN);
        let blue = repository_image_fixture(&REPOSITORY_IMAGE_BLUE);
        fs::write(&path, &red).unwrap();
        git(root, &["add", "--", "preview.png"]);
        let original = commit_repository_image(root);
        fs::write(&path, &green).unwrap();
        git(root, &["add", "--", "preview.png"]);
        fs::write(&path, &blue).unwrap();
        let outside = fixture.root().join("outside.png");
        fs::write(&outside, &red).unwrap();
        symlink(&outside, root.join("alias.png")).unwrap();
        let mut oversized = blue.clone();
        oversized.resize(repo::MAX_REPOSITORY_IMAGE_BYTES + 1, 0);
        fs::write(root.join("oversized.png"), oversized).unwrap();
        let large = root.join("large.png");
        let large_size = repo::MAX_DIFF_SIDE_BYTES + 1024;
        fs::write(&large, vec![1_u8; large_size]).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(111), false).await;
        let mut input = rpc::RepositoryImageReadRequest {
            read: 1,
            checkout: None,
            diff: DiffRequest {
                comparison: Comparison::Working,
                path: FilePath::Utf8("preview.png".into()),
                previous_path: None,
            },
        };
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let mut visitor = Peer::open(&config, None, false).await;
        rejected(
            visitor.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Unauthorized,
        );

        let repo::RepositoryWatchResult::Changed {
            revision: before,
            status: before_status,
        } = ok::<repo::Watch>(&mut peer, &repo::RepositoryWatch { after: None }).await
        else {
            panic!("initial Repository observation");
        };
        fs::write(&large, vec![2_u8; large_size]).unwrap();
        let repo::RepositoryWatchResult::Changed {
            revision: after,
            status: after_status,
        } = ok::<repo::Watch>(
            &mut peer,
            &repo::RepositoryWatch {
                after: Some(before.clone()),
            },
        )
        .await
        else {
            panic!("same-size raster edit must invalidate the comparison");
        };
        assert_eq!(before_status, after_status);
        assert_eq!(before.status, after.status);
        assert!(after.content > before.content);

        let status = ok::<repo::Status>(&mut peer, &()).await;
        assert!(
            status
                .changes
                .iter()
                .any(|change| change.path == input.diff.path)
        );
        let diff = ok::<repo::Diff>(&mut peer, &input.diff).await;
        assert_eq!(diff.old, repo::DiffSide::Binary);
        assert_eq!(diff.new, repo::DiffSide::Binary);
        assert!(diff.hunks.is_none());
        let handle = ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await;
        assert!(handle.descriptor.length <= u64::from(repo::MAX_REPOSITORY_IMAGE_BULK_BYTES));
        let pair_bytes = download(&config, 111, handle.clone()).await.unwrap();
        let pair = RepositoryImagePair::decode(&pair_bytes).unwrap();
        assert_eq!(pair.old, Bytes(green.clone()));
        assert_eq!(pair.new, Bytes(blue));

        fs::write(&path, &green).unwrap();
        ok::<repo::Status>(&mut peer, &()).await;
        assert_eq!(
            ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await,
            handle
        );
        assert_eq!(
            download(&config, 111, handle.clone()).await.unwrap(),
            pair_bytes
        );
        assert!(peer.release(&handle).await);
        assert!(!peer.release(&handle).await);
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            peer.call::<rpc::Read>(&request(input.read, "preview.png", 128))
                .await,
            RpcErrorCode::Conflict,
        );

        input.read += 1;
        input.diff.comparison = Comparison::Staged;
        let handle = ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await;
        let pair =
            RepositoryImagePair::decode(&download(&config, 111, handle.clone()).await.unwrap())
                .unwrap();
        assert_eq!(pair.old, Bytes(red.clone()));
        assert_eq!(pair.new, Bytes(green.clone()));
        assert!(peer.release(&handle).await);

        git(root, &["mv", "--", "preview.png", "renamed.png"]);
        let renamed = commit_repository_image(root);
        fs::remove_file(root.join("renamed.png")).unwrap();
        let comparisons = [
            (
                Comparison::Commit {
                    id: original.clone(),
                },
                "preview.png",
                None,
                Missing,
                Bytes(red.clone()),
            ),
            (
                Comparison::Commit {
                    id: renamed.clone(),
                },
                "renamed.png",
                Some("preview.png"),
                Bytes(red.clone()),
                Bytes(green.clone()),
            ),
            (
                Comparison::Commits {
                    old: original,
                    new: renamed,
                },
                "renamed.png",
                Some("preview.png"),
                Bytes(red),
                Bytes(green),
            ),
            (Comparison::Working, "alias.png", None, Missing, Unavailable),
            (
                Comparison::Working,
                "oversized.png",
                None,
                Missing,
                Unavailable,
            ),
        ];
        for (comparison, path, previous, old, new) in comparisons {
            input.read += 1;
            input.diff = DiffRequest {
                comparison,
                path: FilePath::Utf8(path.into()),
                previous_path: previous.map(|path| FilePath::Utf8(path.into())),
            };
            let handle = ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await;
            let pair =
                RepositoryImagePair::decode(&download(&config, 111, handle.clone()).await.unwrap())
                    .unwrap();
            assert_eq!((pair.old, pair.new), (old, new));
            assert!(peer.release(&handle).await);
        }

        input.read += 1;
        for invalid in ["../outside.png", "outside.txt"] {
            input.diff.path = FilePath::Utf8(invalid.into());
            rejected(
                peer.call::<rpc::ReadRepositoryImages>(&input).await,
                RpcErrorCode::InvalidRequest,
            );
        }
        drop((visitor, peer, trust));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn linked_repository_image_reads_require_owned_checkout_and_revalidate_replay() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use repo::RepositoryImageSide::{Bytes, Missing, Unavailable};

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let red = repository_image_fixture(&REPOSITORY_IMAGE_RED);
        let green = repository_image_fixture(&REPOSITORY_IMAGE_GREEN);
        let blue = repository_image_fixture(&REPOSITORY_IMAGE_BLUE);
        let primary = root.join("preview.png");
        fs::write(&primary, &red).unwrap();
        git(root, &["add", "--", "preview.png"]);
        commit_repository_image(root);
        let linked = fixture.root().join("linked");
        git(
            root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        let linked_file = linked.join("preview.png");
        fs::write(&linked_file, &green).unwrap();
        git(&linked, &["add", "--", "preview.png"]);
        fs::write(&linked_file, &blue).unwrap();
        fs::write(&primary, &green).unwrap();
        symlink(&primary, linked.join("alias.png")).unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(112), false).await;
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let worktree = ok::<repo::Worktrees>(&mut peer, &())
            .await
            .linked
            .into_iter()
            .find(|entry| entry.registration == FilePath::Utf8("linked".into()))
            .unwrap();
        let checkout = repo::WorktreeRepositorySelection {
            registration: worktree.registration,
            observation: worktree.observation.unwrap(),
        };
        let mut input = rpc::RepositoryImageReadRequest {
            read: 1,
            checkout: Some(checkout.clone()),
            diff: repo::DiffRequest {
                comparison: repo::Comparison::Working,
                path: FilePath::Utf8("alias.png".into()),
                previous_path: None,
            },
        };
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        ok::<repo::AdoptWorktree>(
            &mut peer,
            &repo::AdoptWorktreeRequest {
                registration: checkout.registration.clone(),
                observation: checkout.observation.clone(),
            },
        )
        .await;
        let forged = rpc::RepositoryImageReadRequest {
            checkout: Some(repo::WorktreeRepositorySelection {
                observation: "f".repeat(64),
                ..checkout
            }),
            ..input.clone()
        };
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&forged).await,
            RpcErrorCode::Conflict,
        );

        let handle = ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await;
        let pair = repo::RepositoryImagePair::decode(
            &download(&config, 112, handle.clone()).await.unwrap(),
        )
        .unwrap();
        assert_eq!((pair.old, pair.new), (Missing, Unavailable));
        assert!(peer.release(&handle).await);

        input.read += 1;
        input.diff.path = FilePath::Utf8("preview.png".into());
        let handle = ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await;
        let pair = repo::RepositoryImagePair::decode(
            &download(&config, 112, handle.clone()).await.unwrap(),
        )
        .unwrap();
        assert_eq!((pair.old, pair.new), (Bytes(green), Bytes(blue)));
        assert_eq!(
            ok::<rpc::ReadRepositoryImages>(&mut peer, &input).await,
            handle
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let parked = fixture.root().join("parked-linked");
        fs::rename(&linked, &parked).unwrap();
        fs::create_dir(&linked).unwrap();
        fs::copy(parked.join(".git"), linked.join(".git")).unwrap();
        fs::write(&linked_file, red).unwrap();
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Conflict,
        );
        input.read += 1;
        rejected(
            peer.call::<rpc::ReadRepositoryImages>(&input).await,
            RpcErrorCode::Conflict,
        );
        assert!(peer.release(&handle).await);

        drop((peer, trust));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn managed_worktree_file_reads_bind_owned_checkout_and_bulk_lifetime() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let primary = root.join("preview.png");
        fs::write(&primary, b"primary bytes").unwrap();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut member = Peer::open(&config, Some(104), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut input = rpc::WorktreeFileReadRequest {
            read: 1,
            checkout: repo::WorktreeRepositorySelection {
                registration: FilePath::Utf8("linked-media".into()),
                observation: "0".repeat(64),
            },
            path: FilePath::Utf8("preview.png".into()),
            max_bytes: rpc::MAX_FILE_READ_BYTES,
        };
        rejected(
            member.call::<rpc::ReadWorktree>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let commit = ok::<repo::Status>(&mut member, &()).await.head.unwrap();
        let linked = ok::<repo::CreateWorktree>(
            &mut member,
            &repo::CreateWorktreeRequest {
                name: "linked-media".into(),
                commit,
            },
        )
        .await;
        assert_eq!(linked.registration, input.checkout.registration);
        let child = root.join(".cate/worktrees/linked-media");
        let linked_file = child.join("preview.png");
        let original = b"\x89PNG\r\n\x1a\n\x00\xff";
        fs::write(&linked_file, original).unwrap();
        symlink(&primary, child.join("link.png")).unwrap();
        fs::hard_link(&primary, child.join("alias.png")).unwrap();
        let selected = ok::<repo::Worktrees>(&mut member, &())
            .await
            .linked
            .into_iter()
            .find(|entry| entry.registration == input.checkout.registration)
            .unwrap();
        input.checkout.observation = selected.observation.unwrap();
        assert!(
            ok::<repo::ResolveExternalFile>(
                &mut member,
                &repo::ExternalFileRequest {
                    checkout: input.checkout.clone(),
                    path: input.path.clone(),
                },
            )
            .await
            .is_none()
        );
        rejected(
            visitor.call::<rpc::ReadWorktree>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        for (path, code) in [
            ("../preview.png", RpcErrorCode::InvalidRequest),
            ("link.png", RpcErrorCode::Conflict),
            ("alias.png", RpcErrorCode::Conflict),
        ] {
            rejected(
                member
                    .call::<rpc::ReadWorktree>(&rpc::WorktreeFileReadRequest {
                        path: FilePath::Utf8(path.into()),
                        ..input.clone()
                    })
                    .await,
                code,
            );
        }
        rejected(
            member
                .call::<rpc::ReadWorktree>(&rpc::WorktreeFileReadRequest {
                    max_bytes: original.len() as u32 - 1,
                    ..input.clone()
                })
                .await,
            RpcErrorCode::ResourceExhausted,
        );

        let handle = ok::<rpc::ReadWorktree>(&mut member, &input).await;
        assert_eq!(handle.descriptor.length, original.len() as u64);
        assert_eq!(
            handle.descriptor.sha256,
            <[u8; 32]>::from(Sha256::digest(original))
        );
        let changed = b"new linked bytes\x00\xff";
        fs::write(&linked_file, changed).unwrap();
        assert_eq!(ok::<rpc::ReadWorktree>(&mut member, &input).await, handle);
        assert_eq!(
            &download(&config, 104, handle.clone()).await.unwrap(),
            original
        );
        assert!(member.release(&handle).await);
        assert!(!member.release(&handle).await);
        rejected(
            member.call::<rpc::ReadWorktree>(&input).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            member
                .call::<rpc::Read>(&request(input.read, "preview.png", 64))
                .await,
            RpcErrorCode::Conflict,
        );

        input.read += 1;
        let fresh = ok::<rpc::ReadWorktree>(&mut member, &input).await;
        assert_eq!(
            &download(&config, 104, fresh.clone()).await.unwrap(),
            changed
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        rejected(
            member.call::<rpc::ReadWorktree>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let parked = child.with_file_name("parked-linked-media");
        fs::rename(&child, &parked).unwrap();
        fs::create_dir(&child).unwrap();
        fs::copy(parked.join(".git"), child.join(".git")).unwrap();
        fs::write(&linked_file, b"replacement bytes").unwrap();
        rejected(
            member.call::<rpc::ReadWorktree>(&input).await,
            RpcErrorCode::Conflict,
        );
        input.read += 1;
        rejected(
            member.call::<rpc::ReadWorktree>(&input).await,
            RpcErrorCode::Conflict,
        );
        assert!(member.release(&fresh).await);
        assert_eq!(fs::read(&primary).unwrap(), b"primary bytes");

        drop((visitor, member, trust));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn managed_worktree_text_open_attaches_to_the_exact_workspace_file() {
    use cate_model::TextEdit;
    use cate_protocol::{file_rpc::text, repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        let primary = root.join("note.txt");
        fs::write(&primary, b"primary\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut member = Peer::open(&config, Some(103), false).await;
        let mut observer = Peer::open(&config, None, false).await;
        let mut request = text::OpenWorktree {
            checkout: repo::WorktreeRepositorySelection {
                registration: FilePath::Utf8("editor-fixture".into()),
                observation: "0".repeat(64),
            },
            path: FilePath::Utf8("note.txt".into()),
        };
        rejected(
            member.call::<rpc::OpenWorktreeText>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let commit = ok::<repo::Status>(&mut member, &()).await.head.unwrap();
        let created = ok::<repo::CreateWorktree>(
            &mut member,
            &repo::CreateWorktreeRequest {
                name: "editor-fixture".into(),
                commit,
            },
        )
        .await;
        assert_eq!(created.registration, request.checkout.registration);
        let child = root.join(".cate/worktrees/editor-fixture");
        let child_file = child.join("note.txt");
        fs::write(&child_file, b"linked\n").unwrap();
        symlink(&primary, child.join("symlink.txt")).unwrap();
        fs::hard_link(&primary, child.join("hardlink.txt")).unwrap();
        let owned = ok::<repo::Worktrees>(&mut member, &())
            .await
            .linked
            .into_iter()
            .find(|entry| entry.registration == request.checkout.registration)
            .unwrap();
        request.checkout.observation = owned.observation.unwrap();
        rejected(
            observer.call::<rpc::OpenWorktreeText>(&request).await,
            RpcErrorCode::Unauthorized,
        );

        let primary_open = ok::<rpc::OpenText>(
            &mut member,
            &text::Open {
                path: request.path.clone(),
            },
        )
        .await;
        for (path, code) in [
            ("../note.txt", RpcErrorCode::InvalidRequest),
            ("symlink.txt", RpcErrorCode::Conflict),
            ("hardlink.txt", RpcErrorCode::Conflict),
        ] {
            rejected(
                member
                    .call::<rpc::OpenWorktreeText>(&text::OpenWorktree {
                        path: FilePath::Utf8(path.into()),
                        checkout: request.checkout.clone(),
                    })
                    .await,
                code,
            );
        }

        let opened = ok::<rpc::OpenWorktreeText>(&mut member, &request).await;
        assert_eq!(
            opened.path,
            FilePath::Utf8(".cate/worktrees/editor-fixture/note.txt".into())
        );
        assert_ne!(opened.head.buffer, primary_open.buffer);
        let buffer = text::Buffer {
            buffer: opened.head.buffer,
        };
        let capture = ok::<rpc::CaptureText>(&mut member, &buffer).await;
        assert_eq!(capture.head, opened.head);
        let content = download(&config, 103, capture.content.clone())
            .await
            .unwrap();
        assert_eq!(content, b"linked\n");
        assert!(member.release(&capture.content).await);
        let direct = ok::<rpc::OpenText>(&mut member, &text::Open { path: opened.path }).await;
        assert_eq!(direct, opened.head);

        let edited = ok::<rpc::EditText>(
            &mut member,
            &text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: direct.version,
                    start: 0,
                    delete_bytes: 0,
                    insert: "edited ".into(),
                },
            },
        )
        .await;
        let prepare = ok::<rpc::PrepareTextSave>(
            &mut member,
            &text::PrepareSave {
                buffer: buffer.buffer,
                operation: 1,
                expected: edited.version,
                baseline: edited.baseline,
                create_parents: false,
                overwrite: None,
                destination: None,
                recreate: false,
            },
        )
        .await;
        assert_eq!(prepare.status, text::SaveStatus::Pending);
        let saved = ok::<rpc::SaveText>(
            &mut member,
            &text::Save {
                buffer: buffer.buffer,
                operation: 1,
            },
        )
        .await;
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert_eq!(fs::read(&child_file).unwrap(), b"edited linked\n");
        assert_eq!(fs::read(&primary).unwrap(), b"primary\n");

        let current = ok::<repo::Worktrees>(&mut member, &())
            .await
            .linked
            .into_iter()
            .find(|entry| entry.registration == request.checkout.registration)
            .unwrap();
        request.checkout.observation = current.observation.unwrap();
        let parked = child.with_file_name("parked-editor-fixture");
        fs::rename(&child, &parked).unwrap();
        fs::create_dir(&child).unwrap();
        fs::copy(parked.join(".git"), child.join(".git")).unwrap();
        fs::write(&child_file, b"replacement\n").unwrap();
        rejected(
            member.call::<rpc::OpenWorktreeText>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&child_file).unwrap(), b"replacement\n");
        assert_eq!(
            fs::read(parked.join("note.txt")).unwrap(),
            b"edited linked\n"
        );

        drop((observer, member, trust));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn pull_request_checkout_requires_admission_trust_and_matching_workspace_origin() {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        init_git(root);
        git(
            root,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/cate-fixture/worktree.git",
            ],
        );
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(89), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let selected = repo::CheckoutPullRequestRequest {
            name: "selected-pr".into(),
            repository: "cate-fixture/other".into(),
            number: 42,
            expected_head: "a".repeat(40),
        };
        let inspect = repo::InspectPullRequestRequest {
            repository: selected.repository.clone(),
            number: selected.number,
        };
        rejected(
            peer.call::<repo::InspectPullRequest>(&inspect).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<repo::CheckoutPullRequest>(&selected).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        rejected(
            visitor.call::<repo::CheckoutPullRequest>(&selected).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            visitor.call::<repo::InspectPullRequest>(&inspect).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<repo::InspectPullRequest>(&inspect).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            peer.call::<repo::CheckoutPullRequest>(&selected).await,
            RpcErrorCode::Conflict,
        );
        assert!(!root.join(".cate/worktrees").exists());
        drop((peer, visitor, trust));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn trusted_worktree_creation_serializes_retries_and_keeps_the_receipt_across_restart() {
    verify_trusted_worktree_creation(None);
}

#[test]
#[ignore = "requires an isolated writable second filesystem"]
fn trusted_worktree_creation_crosses_filesystems_through_the_runtime() {
    let secondary = std::env::var_os("CATE_TEST_WORKTREE_OTHER_FS")
        .expect("inject an isolated writable second filesystem");
    verify_trusted_worktree_creation(Some(Path::new(&secondary)));
}

fn verify_trusted_worktree_creation(secondary: Option<&Path>) {
    use cate_protocol::{repository_rpc as repo, trust_rpc::TrustChange};
    use std::os::unix::fs::MetadataExt;

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let separate_workspace = secondary.map(|root| TestRun::new_in(root).unwrap());
        let workspace = separate_workspace.as_ref().unwrap_or(&fixture);
        if separate_workspace.is_some() {
            assert_ne!(
                fs::metadata(workspace.root()).unwrap().dev(),
                fs::metadata(fixture.root()).unwrap().dev(),
            );
        }
        let workspace = workspace.root().join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
        let root = config.runtime.workspace();
        init_git(root);
        fs::write(root.join("managed-note.txt"), "selected commit\n").unwrap();
        git(root, &["add", "--", "managed-note.txt"]);
        git(
            root,
            &[
                "-c",
                "user.name=Cate Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "managed checkout",
            ],
        );
        fs::write(root.join("managed-note.txt"), "dirty checkout\n").unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(80), false).await;
        let mut other = Peer::open(&config, Some(81), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let request = repo::CreateWorktreeRequest {
            name: "managed-fixture".into(),
            commit: "HEAD".into(),
        };
        rejected(
            peer.call::<repo::CreateWorktree>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        rejected(
            visitor.call::<repo::CreateWorktree>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<repo::CreateWorktree>(&request).await,
            RpcErrorCode::InvalidRequest,
        );
        let commit = output::<repo::Status>(peer.call::<repo::Status>(&()).await)
            .head
            .unwrap();
        let request = repo::CreateWorktreeRequest { commit, ..request };
        rejected(
            peer.call::<repo::CreateWorktree>(&repo::CreateWorktreeRequest {
                name: "../outside".into(),
                ..request.clone()
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        let (first, duplicate) = tokio::join!(
            peer.call::<repo::CreateWorktree>(&request),
            other.call::<repo::CreateWorktree>(&request),
        );
        let created = output::<repo::CreateWorktree>(first);
        assert_eq!(created, output::<repo::CreateWorktree>(duplicate));
        use cate_protocol::{DocumentRpcResult, document_rpc as document};
        let DocumentRpcResult::Value(published) =
            output::<document::Snapshot>(peer.call::<document::Snapshot>(&()).await)
        else {
            panic!("expected a document snapshot after worktree publication");
        };
        assert_eq!(published.sequence, 1, "identical requests publish once");
        assert_eq!(published.durable_through, published.sequence);
        let mut records = published.document.worktrees.iter();
        let (id, ready) = records.next().expect("managed checkout was registered");
        assert!(records.next().is_none());
        assert_eq!(ready.status, cate_model::WorktreeStatus::Ready);
        assert_eq!(ready.pr_number, None);
        for author in ["cate-repository-owner", "worktree-fixture-client"] {
            let forged = cate_protocol::DocumentMutation {
                epoch: published.epoch.clone(),
                base_sequence: published.sequence,
                key: cate_protocol::OperationKey {
                    client: cate_model::ClientId::new(author).unwrap(),
                    counter: 1,
                },
                batch: cate_model::Batch {
                    operations: vec![cate_model::Operation::SetWorktree {
                        id: id.clone(),
                        worktree: cate_model::Worktree {
                            pr_number: Some(42),
                            ..ready.clone()
                        },
                    }],
                    discard: Default::default(),
                },
            };
            assert!(matches!(
                output::<document::Apply>(peer.call::<document::Apply>(&forged).await),
                DocumentRpcResult::Rejected(cate_protocol::DocumentCommandError::InvalidBatch(_))
            ));
        }
        let checkout = root.join(".cate/worktrees/managed-fixture");
        assert_eq!(Path::new(&ready.path), checkout);
        assert_eq!(created.registration, FilePath::Utf8(request.name.clone()));
        assert_eq!(
            created.checkout,
            repo::LinkedCheckout::Ready {
                path: FilePath::Utf8(checkout.to_str().unwrap().into()),
            },
        );
        assert_eq!(
            fs::read_to_string(checkout.join("managed-note.txt")).unwrap(),
            "selected commit\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("managed-note.txt")).unwrap(),
            "dirty checkout\n"
        );
        git(&checkout, &["status", "--porcelain"]);

        let occupied = root.join(".cate/worktrees/occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("sentinel"), "keep me").unwrap();
        rejected(
            peer.call::<repo::CreateWorktree>(&repo::CreateWorktreeRequest {
                name: "occupied".into(),
                ..request.clone()
            })
            .await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read_to_string(occupied.join("sentinel")).unwrap(),
            "keep me"
        );
        drop((trust, visitor, peer, other));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(80), false).await;
        let DocumentRpcResult::Value(restored) =
            output::<document::Snapshot>(peer.call::<document::Snapshot>(&()).await)
        else {
            panic!("expected the persisted worktree document snapshot");
        };
        assert_eq!(restored.document.worktrees.get(id), Some(ready));
        assert_eq!(restored.sequence, published.sequence);
        let inventory = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        assert_eq!(inventory.linked.as_slice(), std::slice::from_ref(&created));
        assert_eq!(
            inventory.records,
            [repo::WorktreeRecord::Managed {
                registration: created.registration.clone(),
            }]
        );
        rejected(
            peer.call::<repo::AdoptWorktree>(&repo::AdoptWorktreeRequest {
                registration: created.registration.clone(),
                observation: created.observation.clone().unwrap(),
            })
            .await,
            RpcErrorCode::Conflict,
        );
        let retry =
            output::<repo::CreateWorktree>(peer.call::<repo::CreateWorktree>(&request).await);
        assert_eq!(retry, created);
        let request = repo::RemoveWorktreeRequest {
            registration: created.registration,
            observation: created.observation.unwrap(),
        };
        let mut visitor = Peer::open(&config, None, false).await;
        rejected(
            visitor.call::<repo::RemoveWorktree>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<repo::RemoveWorktree>(&repo::RemoveWorktreeRequest {
                observation: "0".repeat(64),
                ..request.clone()
            })
            .await,
            RpcErrorCode::Conflict,
        );
        let note = checkout.join("managed-note.txt");
        fs::write(&note, "local edit\n").unwrap();
        rejected(
            peer.call::<repo::RemoveWorktree>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read_to_string(&note).unwrap(), "local edit\n");
        fs::write(&note, "selected commit\n").unwrap();

        let mut other = Peer::open(&config, Some(81), false).await;
        let (first, duplicate) = tokio::join!(
            peer.call::<repo::RemoveWorktree>(&request),
            other.call::<repo::RemoveWorktree>(&request),
        );
        let archive = output::<repo::RemoveWorktree>(first);
        assert_eq!(archive, output::<repo::RemoveWorktree>(duplicate));
        assert_eq!(archive.registration, request.registration);
        assert_eq!(archive.state, repo::WorktreeArchiveState::Recoverable);
        let DocumentRpcResult::Value(archived_document) =
            output::<document::Snapshot>(peer.call::<document::Snapshot>(&()).await)
        else {
            panic!("expected a document snapshot after archive");
        };
        assert!(!archived_document.document.worktrees.contains_key(id));
        assert_eq!(archived_document.sequence, published.sequence + 1);
        assert_eq!(
            archived_document.durable_through,
            archived_document.sequence
        );
        assert!(!checkout.exists());
        assert!(!root.join(".git/worktrees/managed-fixture").exists());
        drop((peer, other, visitor));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(80), false).await;
        let inventory = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        assert!(inventory.linked.is_empty());
        assert_eq!(
            inventory.archives.as_slice(),
            std::slice::from_ref(&archive)
        );
        let retry =
            output::<repo::RemoveWorktree>(peer.call::<repo::RemoveWorktree>(&request).await);
        assert_eq!(retry, archive);

        let verify = repo::VerifyWorktreeArchiveRequest {
            registration: archive.registration.clone(),
            observation: archive.observation.clone().unwrap(),
        };
        let mut visitor = Peer::open(&config, None, false).await;
        rejected(
            visitor.call::<repo::VerifyWorktreeArchive>(&verify).await,
            RpcErrorCode::Unauthorized,
        );
        let stale = repo::VerifyWorktreeArchiveRequest {
            observation: "0".repeat(64),
            ..verify.clone()
        };
        rejected(
            peer.call::<repo::VerifyWorktreeArchive>(&stale).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            output::<repo::VerifyWorktreeArchive>(
                peer.call::<repo::VerifyWorktreeArchive>(&verify).await
            ),
            archive,
        );
        assert!(!checkout.exists());

        let restore = repo::RestoreWorktreeRequest {
            registration: archive.registration,
            observation: archive.observation.unwrap(),
        };
        rejected(
            visitor.call::<repo::RestoreWorktree>(&restore).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<repo::RestoreWorktree>(&repo::RestoreWorktreeRequest {
                observation: "0".repeat(64),
                ..restore.clone()
            })
            .await,
            RpcErrorCode::Conflict,
        );
        fs::create_dir(&checkout).unwrap();
        fs::write(checkout.join("sentinel"), "keep the replacement").unwrap();
        rejected(
            peer.call::<repo::RestoreWorktree>(&restore).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read_to_string(checkout.join("sentinel")).unwrap(),
            "keep the replacement"
        );
        fs::remove_file(checkout.join("sentinel")).unwrap();
        fs::remove_dir(&checkout).unwrap();

        let mut other = Peer::open(&config, Some(81), false).await;
        let (first, retry) = tokio::join!(
            peer.call::<repo::RestoreWorktree>(&restore),
            other.call::<repo::RestoreWorktree>(&restore),
        );
        let restored = output::<repo::RestoreWorktree>(first);
        assert_eq!(restored, output::<repo::RestoreWorktree>(retry));
        assert_eq!(restored.checkout, created.checkout);
        assert_ne!(restored.observation.as_ref(), Some(&request.observation));
        let stale_selection = repo::WorktreeRepositorySelection {
            registration: restored.registration.clone(),
            observation: request.observation.clone(),
        };
        rejected(
            peer.call::<repo::WorktreeStatus>(&stale_selection).await,
            RpcErrorCode::Conflict,
        );
        let restored_selection = repo::WorktreeRepositorySelection {
            observation: restored.observation.clone().unwrap(),
            ..stale_selection
        };
        let status = output::<repo::WorktreeStatus>(
            peer.call::<repo::WorktreeStatus>(&restored_selection).await,
        );
        assert!(status.repository_present);
        assert!(status.changes.is_empty());
        let DocumentRpcResult::Value(restored_document) =
            output::<document::Snapshot>(peer.call::<document::Snapshot>(&()).await)
        else {
            panic!("expected a document snapshot after restoration");
        };
        assert_eq!(restored_document.document.worktrees.get(id), Some(ready));
        assert_eq!(restored_document.sequence, archived_document.sequence + 1);
        assert_eq!(
            restored_document.durable_through,
            restored_document.sequence
        );
        assert_eq!(
            fs::read_to_string(checkout.join("managed-note.txt")).unwrap(),
            "selected commit\n"
        );
        git(&checkout, &["status", "--porcelain"]);
        let inventory = output::<repo::Worktrees>(peer.call::<repo::Worktrees>(&()).await);
        assert_eq!(inventory.linked.as_slice(), std::slice::from_ref(&restored));
        assert!(inventory.archives.is_empty());
        rejected(
            peer.call::<repo::VerifyWorktreeArchive>(&verify).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            peer.call::<repo::RemoveWorktree>(&request).await,
            RpcErrorCode::Conflict,
        );
        drop((peer, other, visitor));
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn worktree_skill_sync_checks_registration_and_preserves_local_edits() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    async fn sync(
        peer: &mut Peer,
        request: &skill::WorktreeSkillRequest,
    ) -> skill::WorktreeSkillSync {
        let reply = peer.call::<skill::SyncWorktree>(request).await;
        let Reply::Ok(value) = reply else {
            panic!("skill mirror failed: {reply:?}");
        };
        skill::SyncWorktree::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let (config, packaged) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        let linked = fixture.root().join("mirror-checkout");
        let lookalike = fixture.root().join("unregistered-checkout");
        fs::create_dir(&lookalike).unwrap();
        init_git(workspace);

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(79), false).await;
        let request = skill::WorktreeSkillRequest {
            registration: FilePath::Utf8("mirror-checkout".into()),
            target: skill::BundledSkillTarget {
                id: "cate/cate-cli".into(),
                provider: AgentProvider::Codex,
            },
        };
        rejected(
            peer.call::<skill::SyncWorktree>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        assert!(matches!(
            peer.call::<skill::InstallBundled>(&request.target).await,
            Reply::Ok(_)
        ));
        git(
            workspace,
            &["worktree", "add", "-b", "mirror", linked.to_str().unwrap()],
        );
        let readied_link = fs::read(linked.join(".git")).unwrap();
        let bundle = Path::new(".codex/skills/cate-cli");
        let source = workspace.join(bundle);
        let dest = linked.join(bundle);
        rejected(
            peer.call::<skill::SyncWorktree>(&skill::WorktreeSkillRequest {
                registration: FilePath::Utf8(lookalike.to_str().unwrap().into()),
                ..request.clone()
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        rejected(
            peer.call::<skill::SyncWorktree>(&skill::WorktreeSkillRequest {
                registration: FilePath::Utf8("unregistered-checkout".into()),
                ..request.clone()
            })
            .await,
            RpcErrorCode::Gone,
        );
        assert!(!lookalike.join(".codex").exists());
        fs::write(linked.join(".git"), b"gitdir: ../p/.git\n").unwrap();
        rejected(
            peer.call::<skill::SyncWorktree>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert!(!dest.exists());
        fs::write(linked.join(".git"), readied_link).unwrap();

        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("SKILL.md"), b"local checkout install").unwrap();
        assert_eq!(
            sync(&mut peer, &request).await,
            skill::WorktreeSkillSync::Unchanged
        );
        assert_eq!(
            fs::read(dest.join("SKILL.md")).unwrap(),
            b"local checkout install"
        );
        fs::remove_dir_all(&dest).unwrap();
        assert_eq!(
            sync(&mut peer, &request).await,
            skill::WorktreeSkillSync::Copied
        );
        assert_eq!(
            sync(&mut peer, &request).await,
            skill::WorktreeSkillSync::Unchanged
        );
        assert_eq!(
            fs::read(dest.join("SKILL.md")).unwrap(),
            packaged.files["skills/cate-cli/SKILL.md"]
        );
        assert!(!dest.join(".cate-skill.json").exists());

        fs::write(source.join("SKILL.md"), b"source edit").unwrap();
        fs::write(source.join("source-only.txt"), b"local source note").unwrap();
        assert_eq!(
            sync(&mut peer, &request).await,
            skill::WorktreeSkillSync::Updated
        );
        assert_eq!(fs::read(dest.join("SKILL.md")).unwrap(), b"source edit");
        assert!(!dest.join("source-only.txt").exists());

        fs::write(dest.join("references/agents.md"), b"checkout edit").unwrap();
        fs::write(source.join("SKILL.md"), b"another source edit").unwrap();
        rejected(
            peer.call::<skill::SyncWorktree>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(dest.join("SKILL.md")).unwrap(), b"source edit");
        let source_record = source.join(".cate-skill.json");
        let record = fs::read(&source_record).unwrap();
        fs::remove_file(&source_record).unwrap();
        assert_eq!(
            sync(&mut peer, &request).await,
            skill::WorktreeSkillSync::Unchanged
        );
        assert!(dest.join(".cate-skill-mirror.json").exists());
        fs::write(source_record, record).unwrap();
        assert!(matches!(
            peer.call::<skill::RemoveBundled>(&request.target).await,
            Reply::Ok(_)
        ));
        assert_eq!(
            sync(&mut peer, &request).await,
            skill::WorktreeSkillSync::Unchanged
        );
        assert_eq!(
            fs::read(dest.join("references/agents.md")).unwrap(),
            b"checkout edit"
        );
        assert!(!dest.join("SKILL.md").exists());
        assert!(!dest.join(".cate-skill-mirror.json").exists());
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn managed_skill_mirrors_reconcile_after_mutations_and_restarts() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    run(async {
        let (fixture, config) = config();
        let (config, packaged) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let edited = fixture.root().join("edited-checkout");
        let offline = fixture.root().join("offline-checkout");
        let late = fixture.root().join("late-checkout");
        let bundle = Path::new(".codex/skills/cate-cli");
        let entry = bundle.join("SKILL.md");
        for (branch, checkout) in [("edited", &edited), ("offline", &offline)] {
            git(
                workspace,
                &["worktree", "add", "-b", branch, checkout.to_str().unwrap()],
            );
        }

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(80), false).await;
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let target = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        assert!(matches!(
            peer.call::<skill::InstallBundled>(&target).await,
            Reply::Ok(_)
        ));
        for checkout in [&edited, &offline] {
            assert_eq!(
                fs::read(checkout.join(&entry)).unwrap(),
                packaged.files["skills/cate-cli/SKILL.md"]
            );
        }
        assert!(!offline.join(".cate/bundled-skill-seeds").exists());
        fs::write(edited.join(&entry), b"checkout change").unwrap();
        fs::write(workspace.join(&entry), b"source change").unwrap();
        git(
            workspace,
            &["worktree", "add", "-b", "late", late.to_str().unwrap()],
        );
        assert!(!late.join(bundle).exists());
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        assert_eq!(fs::read(edited.join(&entry)).unwrap(), b"checkout change");
        for checkout in [&offline, &late] {
            assert_eq!(fs::read(checkout.join(&entry)).unwrap(), b"source change");
        }
        let parked = fixture.root().join("temporarily-offline");
        fs::rename(&offline, &parked).unwrap();
        let mut peer = Peer::open(&config, Some(80), false).await;
        assert!(matches!(
            peer.call::<skill::RemoveBundled>(&target).await,
            Reply::Ok(_)
        ));
        assert!(!late.join(bundle).exists());
        assert!(!edited.join(bundle).join(".cate-skill-mirror.json").exists());
        assert_eq!(fs::read(edited.join(&entry)).unwrap(), b"checkout change");
        assert!(parked.join(&entry).exists());
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        fs::rename(parked, &offline).unwrap();
        let without_catalog = EngineConfig::new(workspace, &fixture.root().join("d")).unwrap();
        let (stop, task) = start(&without_catalog).await;
        assert!(!offline.join(bundle).exists());
        assert_eq!(fs::read(workspace.join(&entry)).unwrap(), b"source change");
        assert_eq!(fs::read(edited.join(&entry)).unwrap(), b"checkout change");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn catalog_skill_mirrors_catch_up_after_live_creation_and_offline_removal() {
    use cate_model::AgentProvider;
    use cate_protocol::{repository_rpc as repo, skill_rpc as skill, trust_rpc as trust};

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        match reply {
            Reply::Ok(value) => M::decode_output(value).unwrap(),
            reply => panic!("unexpected RPC reply: {reply:?}"),
        }
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let external = fixture.root().join("catalog-external");
        let parked = fixture.root().join("catalog-parked");
        let bundle = Path::new(".codex/skills/catalog-fixture");
        let source = workspace.join(bundle);
        let markdown = b"---\nname: catalog-fixture\n---\n# Fixture\n";
        let data = b"managed bytes";
        let target = skill::InstalledCatalogSkill {
            id: "example/catalog-fixture".into(),
            provider: AgentProvider::Codex,
            directory: "catalog-fixture".into(),
        };
        git(
            workspace,
            &[
                "worktree",
                "add",
                "-b",
                "catalog-external",
                external.to_str().unwrap(),
            ],
        );
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("SKILL.md"), markdown).unwrap();
        fs::write(source.join("reference.txt"), data).unwrap();
        fs::write(
            source.join(".cate-skill.json"),
            serde_json::json!({
                "format": 1,
                "id": &target.id,
                "provider": target.provider,
                "catalog": { "commit": "a".repeat(40), "directory": &target.directory },
                "files": {
                    "SKILL.md": cate_foundation::sha256_hex(markdown),
                    "reference.txt": cate_foundation::sha256_hex(data)
                },
            })
            .to_string(),
        )
        .unwrap();

        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let expected = runtime.trust().current().cursor;
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(80), false).await;
        assert!(!external.join(bundle).exists());
        output::<trust::Change>(
            peer.call::<trust::Change>(&trust::TrustChange {
                expected,
                trusted: true,
            })
            .await,
        );
        assert_eq!(
            fs::read(external.join(bundle).join("SKILL.md")).unwrap(),
            markdown
        );
        let commit = output::<repo::Status>(peer.call::<repo::Status>(&()).await)
            .head
            .unwrap();
        output::<repo::CreateWorktree>(
            peer.call::<repo::CreateWorktree>(&repo::CreateWorktreeRequest {
                name: "catalog-live".into(),
                commit,
            })
            .await,
        );
        let live = workspace.join(".cate/worktrees/catalog-live").join(bundle);
        assert_eq!(fs::read(live.join("reference.txt")).unwrap(), data);

        let late = fixture.root().join("catalog-late");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        git(
            workspace,
            &[
                "worktree",
                "add",
                "-b",
                "catalog-late",
                late.to_str().unwrap(),
            ],
        );
        assert!(!late.join(bundle).exists());
        let (stop, task) = start(&config).await;
        assert_eq!(
            fs::read(late.join(bundle).join("SKILL.md")).unwrap(),
            markdown
        );

        let independent = fixture.root().join("catalog-independent");
        git(
            workspace,
            &[
                "worktree",
                "add",
                "-b",
                "catalog-independent",
                independent.to_str().unwrap(),
            ],
        );
        let independent = independent.join(bundle);
        let independent_bytes = b"independently installed";
        fs::create_dir_all(&independent).unwrap();
        fs::write(independent.join("SKILL.md"), independent_bytes).unwrap();
        let independent_marker = serde_json::json!({
            "format": 1,
            "id": "another/catalog-fixture",
            "provider": target.provider,
            "catalog": { "commit": "b".repeat(40), "directory": &target.directory },
            "files": { "SKILL.md": cate_foundation::sha256_hex(independent_bytes) },
        })
        .to_string();
        fs::write(independent.join(".cate-skill.json"), &independent_marker).unwrap();

        fs::write(
            external.join(bundle).join("reference.txt"),
            b"checkout edit",
        )
        .unwrap();
        fs::rename(&external, &parked).unwrap();
        let mut peer = Peer::open(&config, Some(80), false).await;
        assert_eq!(
            output::<skill::RemoveCatalog>(peer.call::<skill::RemoveCatalog>(&target).await),
            skill::BundledSkillRemoval::Removed
        );
        assert!(!source.exists());
        assert!(!live.exists());
        assert!(!late.join(bundle).exists());
        assert!(parked.join(bundle).join(".cate-skill-mirror.json").exists());
        let intents = workspace.join(".cate/catalog-skill-mirror-removals/codex");
        assert_eq!(fs::read_dir(&intents).unwrap().count(), 1);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        fs::rename(&parked, &external).unwrap();
        let (stop, task) = start(&config).await;
        let returned = external.join(bundle);
        assert!(!returned.join("SKILL.md").exists());
        assert!(!returned.join(".cate-skill-mirror.json").exists());
        assert_eq!(
            fs::read(returned.join("reference.txt")).unwrap(),
            b"checkout edit"
        );
        assert_eq!(fs::read_dir(&intents).unwrap().count(), 0);
        assert_eq!(
            fs::read(independent.join("SKILL.md")).unwrap(),
            independent_bytes
        );
        assert_eq!(
            fs::read_to_string(independent.join(".cate-skill.json")).unwrap(),
            independent_marker
        );
        assert!(!independent.join(".cate-skill-mirror.json").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn catalog_skill_mirrors_observe_external_worktree_add_and_return_while_open() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    async fn wait_for(mut condition: impl FnMut() -> bool, message: &str) {
        timeout(Duration::from_secs(8), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect(message);
    }

    run(async {
        let (fixture, config) = config();
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let bundle = Path::new(".codex/skills/catalog-live-fixture");
        let target = skill::InstalledCatalogSkill {
            id: "example/catalog-live-fixture".into(),
            provider: AgentProvider::Codex,
            directory: "catalog-live-fixture".into(),
        };
        let fixture_bytes = b"---\nname: catalog-live-fixture\n---\n# Fixture\n";
        let source = workspace.join(bundle);
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("SKILL.md"), fixture_bytes).unwrap();
        fs::write(
            source.join(".cate-skill.json"),
            serde_json::json!({
                "format": 1,
                "id": &target.id,
                "provider": target.provider,
                "catalog": {"commit": "a".repeat(40), "directory": &target.directory},
                "files": {"SKILL.md": cate_foundation::sha256_hex(fixture_bytes)},
            })
            .to_string(),
        )
        .unwrap();
        let add_worktree = |name: &str| {
            let checkout = fixture.root().join(name);
            git(
                workspace,
                &["worktree", "add", "-b", name, checkout.to_str().unwrap()],
            );
            checkout
        };
        let first = add_worktree("first");
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(80), false).await;
        let first_entry = first.join(bundle).join("SKILL.md");
        wait_for(|| first_entry.exists(), "initial live reconciliation").await;

        // Git works outside the runtime. No repository poll or worktree RPC
        // is needed to observe the new verified linked checkout.
        let late = add_worktree("late-live");
        let late_bundle = late.join(bundle);
        let late_entry = late_bundle.join("SKILL.md");
        wait_for(
            || late_entry.exists(),
            "external add caught up while serving",
        )
        .await;
        assert_eq!(fs::read(&late_entry).unwrap(), fixture_bytes);
        fs::write(late_bundle.join("local.txt"), b"local note").unwrap();

        let parked = fixture.root().join("parked-live");
        fs::rename(&late, &parked).unwrap();
        let Reply::Ok(result) = peer.call::<skill::RemoveCatalog>(&target).await else {
            panic!("catalog remove failed");
        };
        assert_eq!(
            skill::RemoveCatalog::decode_output(result).unwrap(),
            skill::BundledSkillRemoval::Removed
        );
        assert!(!first_entry.exists());
        let mirror = ".cate-skill-mirror.json";
        assert!(parked.join(bundle).join(mirror).exists());
        fs::rename(&parked, &late).unwrap();
        wait_for(
            || !late_bundle.join(mirror).exists(),
            "external return caught up while serving",
        )
        .await;
        assert!(!late_entry.exists());
        assert_eq!(
            fs::read(late_bundle.join("local.txt")).unwrap(),
            b"local note"
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn legacy_worktree_mirror_adopts_only_a_verified_unchanged_bundle() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};
    use std::os::unix::fs::MetadataExt;

    fn write_bundle(root: &Path, files: &[(&str, &[u8])]) {
        for (name, bytes) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }

    run(async {
        let (fixture, config) = config();
        let (config, packaged) = installed_skill_fixture(&fixture, config);
        let workspace = config.runtime.workspace();
        init_git(workspace);
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(81), false).await;
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let target = skill::BundledSkillTarget {
            id: "cate/cate-cli".into(),
            provider: AgentProvider::Codex,
        };
        assert!(matches!(
            peer.call::<skill::InstallBundled>(&target).await,
            Reply::Ok(_)
        ));
        let location = Path::new(".codex/skills/cate-cli");
        let source = workspace.join(location);
        fs::remove_file(source.join("references/agents.md")).unwrap();
        let legacy: &[(&str, &[u8])] = &[
            ("SKILL.md", b"legacy entry\n"),
            ("references/guide.md", b"legacy guide\n"),
            ("assets/bytes.bin", &[0, 255, 10]),
        ];
        write_bundle(&source, legacy);
        let hashes: std::collections::BTreeMap<_, _> = legacy
            .iter()
            .map(|(name, bytes)| (*name, cate_foundation::sha256_hex(bytes)))
            .collect();
        fs::write(
            source.join(".cate-skill.json"),
            serde_json::to_vec(&serde_json::json!({
                "format": 1, "id": "cate/cate-cli", "provider": "codex", "files": hashes,
            }))
            .unwrap(),
        )
        .unwrap();

        // Produced with the legacy runtime's localeCompare sort and framed hash.
        let claim = serde_json::json!({"skillId":"cate/cate-cli", "name":"Cate CLI", "targetId":"codex",
            "contentHash":"d3df603a0ba181a25b20c682afc152f8a4dafc1a7898cac19ce9369acdfc2c38"});
        let other = serde_json::json!({"skillId":"elsewhere/demo", "name":"Demo", "targetId":"pi", "contentHash":"untouched"});
        let manifest = serde_json::to_vec(
            &serde_json::json!({"version": 1, "skills": [claim, other], "extra": true}),
        )
        .unwrap();
        let valid = fixture.root().join("legacy-valid");
        let edited = fixture.root().join("legacy-edited");
        for (branch, checkout) in [("valid", &valid), ("edited", &edited)] {
            git(
                workspace,
                &["worktree", "add", "-b", branch, checkout.to_str().unwrap()],
            );
            fs::create_dir(checkout.join(".cate")).unwrap();
            fs::write(checkout.join(".cate/skills-mirror.json"), &manifest).unwrap();
            write_bundle(&checkout.join(location), legacy);
        }
        fs::write(
            edited.join(location).join("references/guide.md"),
            b"checkout edit",
        )
        .unwrap();
        let original_inode = fs::metadata(valid.join(location).join("SKILL.md"))
            .unwrap()
            .ino();
        let request = skill::WorktreeSkillRequest {
            registration: FilePath::Utf8("legacy-valid".into()),
            target: target.clone(),
        };
        let Reply::Ok(value) = peer.call::<skill::SyncWorktree>(&request).await else {
            panic!("legacy mirror adoption failed");
        };
        assert_eq!(
            skill::SyncWorktree::decode_output(value).unwrap(),
            skill::WorktreeSkillSync::Unchanged
        );
        assert_eq!(
            fs::metadata(valid.join(location).join("SKILL.md"))
                .unwrap()
                .ino(),
            original_inode
        );
        assert_eq!(
            fs::read(valid.join(location).join("assets/bytes.bin")).unwrap(),
            [0, 255, 10]
        );
        assert!(
            valid
                .join(location)
                .join(".cate-skill-mirror.json")
                .is_file()
        );
        let after: serde_json::Value =
            serde_json::from_slice(&fs::read(valid.join(".cate/skills-mirror.json")).unwrap())
                .unwrap();
        assert_eq!(
            after,
            serde_json::json!({"version": 1, "skills": [other], "extra": true})
        );
        // Recover the state left by an interruption after publishing native ownership.
        let legacy_manifest_path = valid.join(".cate/skills-mirror.json");
        fs::write(&legacy_manifest_path, &manifest).unwrap();
        let Reply::Ok(value) = peer.call::<skill::SyncWorktree>(&request).await else {
            panic!("legacy mirror adoption retry failed");
        };
        assert_eq!(
            skill::SyncWorktree::decode_output(value).unwrap(),
            skill::WorktreeSkillSync::Unchanged
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&legacy_manifest_path).unwrap())
                .unwrap(),
            after
        );
        rejected(
            peer.call::<skill::SyncWorktree>(&skill::WorktreeSkillRequest {
                registration: FilePath::Utf8("legacy-edited".into()),
                ..request
            })
            .await,
            RpcErrorCode::Conflict,
        );

        assert!(matches!(
            peer.call::<skill::UpdateBundled>(&target).await,
            Reply::Ok(_)
        ));
        assert_eq!(
            fs::read(valid.join(location).join("SKILL.md")).unwrap(),
            packaged.files["skills/cate-cli/SKILL.md"]
        );
        assert!(!valid.join(location).join("assets/bytes.bin").exists());
        assert!(matches!(
            peer.call::<skill::RemoveBundled>(&target).await,
            Reply::Ok(_)
        ));
        assert!(!valid.join(location).exists());
        assert_eq!(
            fs::read(edited.join(location).join("references/guide.md")).unwrap(),
            b"checkout edit"
        );
        assert_eq!(
            fs::read(edited.join(".cate/skills-mirror.json")).unwrap(),
            manifest
        );
        assert!(
            !edited
                .join(location)
                .join(".cate-skill-mirror.json")
                .exists()
        );
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn workspace_skill_sources_are_admitted_validated_and_durable() {
    use cate_protocol::skill_rpc as skill;

    async fn sources(peer: &mut Peer) -> skill::SkillSources {
        let Reply::Ok(value) = peer.call::<skill::Sources>(&()).await else {
            panic!("could not list skill sources");
        };
        skill::Sources::decode_output(value).unwrap()
    }

    async fn add(peer: &mut Peer, input: &skill::SkillSourceSpec) -> skill::SkillSource {
        let reply = peer.call::<skill::AddSource>(input).await;
        let Reply::Ok(value) = reply else {
            panic!("could not add skill source: {reply:?}");
        };
        skill::AddSource::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let (stop, task) = start(&config).await;
        let state = config.runtime.directory().join("skills/sources.json");
        let mut visitor = Peer::open(&config, None, false).await;
        let mut peer = Peer::open(&config, Some(82), false).await;
        let input = skill::SkillSourceSpec {
            repo: "HTTPS://WWW.GITHUB.COM/Example/Skill-Repo.git/".into(),
            reference: Some("release/Stable".into()),
            path: Some("skills/first party".into()),
        };
        rejected(
            visitor.call::<skill::AddSource>(&input).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(sources(&mut peer).await.sources.is_empty());
        for invalid in [
            skill::SkillSourceSpec {
                repo: "https://github.com@outside.invalid/account/repo".into(),
                ..input.clone()
            },
            skill::SkillSourceSpec {
                repo: "example/repo/tree/main".into(),
                ..input.clone()
            },
            skill::SkillSourceSpec {
                repo: "example/repo.git.git".into(),
                ..input.clone()
            },
            skill::SkillSourceSpec {
                reference: Some("release/../main".into()),
                ..input.clone()
            },
            skill::SkillSourceSpec {
                path: Some("skills/../outside".into()),
                ..input.clone()
            },
        ] {
            rejected(
                peer.call::<skill::AddSource>(&invalid).await,
                RpcErrorCode::InvalidRequest,
            );
        }
        assert!(!state.exists());
        let added = add(&mut peer, &input).await;
        let refresh = skill::RefreshSkillSource {
            id: added.id.clone(),
        };
        rejected(
            visitor.call::<skill::RefreshSource>(&refresh).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<skill::RefreshSource>(&skill::RefreshSkillSource {
                id: "bad-id".into(),
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        assert!(skill::valid_source_id(&added.id));
        assert_eq!(added.repo, "example/skill-repo");
        assert_eq!(added.reference, input.reference);
        assert_eq!(added.path, input.path);
        let duplicate = add(
            &mut peer,
            &skill::SkillSourceSpec {
                repo: added.repo.clone(),
                reference: Some("other".into()),
                ..input.clone()
            },
        )
        .await;
        assert_eq!(duplicate, added);
        let other = add(
            &mut peer,
            &skill::SkillSourceSpec {
                path: None,
                ..input
            },
        )
        .await;
        assert_ne!(other.id, added.id);
        assert!(!config.runtime.workspace().join(".cate").exists());
        drop((peer, visitor));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(82), false).await;
        assert_eq!(
            sources(&mut peer).await.sources,
            [added.clone(), other.clone()]
        );
        let request = skill::RemoveSkillSource { id: added.id };
        for removed in [true, false] {
            let Reply::Ok(value) = peer.call::<skill::RemoveSource>(&request).await else {
                panic!("could not remove skill source");
            };
            assert_eq!(skill::RemoveSource::decode_output(value).unwrap(), removed);
        }
        rejected(
            peer.call::<skill::RefreshSource>(&refresh).await,
            RpcErrorCode::Gone,
        );
        assert_eq!(
            sources(&mut peer).await.sources.as_slice(),
            std::slice::from_ref(&other)
        );
        fs::write(&state, b"unverified source data").unwrap();
        rejected(
            peer.call::<skill::Sources>(&()).await,
            RpcErrorCode::Conflict,
        );
        rejected(
            peer.call::<skill::RemoveSource>(&skill::RemoveSkillSource { id: other.id })
                .await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(state).unwrap(), b"unverified source data");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
#[ignore = "requires unauthenticated HTTPS access to GitHub and raw.githubusercontent.com"]
fn live_registered_catalog_download_publishes_exact_pinned_bundle() {
    use cate_model::AgentProvider;
    use cate_protocol::{skill_rpc as skill, trust_rpc::TrustChange};

    const COMMIT: &str = "e4bb5d960d87126ff3b3a8af1a104b7db67560ba";
    const DIRECTORY: &str = "brand-guidelines";
    const FILES: [(&str, &str); 2] = [
        (
            "SKILL.md",
            "1120b3769e2985cefb3d25be981b1f914abeba57ae079b83c20c666c164fa9fe",
        ),
        (
            "LICENSE.txt",
            "bc6b3af2f331cbc7fb0da1344efb2cbe5877a31498b4d70dbc7000f3405a1362",
        ),
    ];

    async fn successful<M: RpcMethod>(peer: &mut Peer, input: &M::Params) -> M::Output {
        let reply = peer.call::<M>(input).await;
        let Reply::Ok(value) = reply else {
            panic!("{} failed: {reply:?}", M::SPEC.name);
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let runtime = config
            .start_local(Arc::new(PanelDocumentGuard::stateless().unwrap()))
            .await
            .unwrap();
        let trust = runtime.trust();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(84), false).await;
        let workspace = config.runtime.workspace();
        let source = skill::SkillSourceSpec {
            repo: "anthropics/skills".into(),
            reference: Some(COMMIT.into()),
            path: Some(format!("skills/{DIRECTORY}")),
        };
        let registered = successful::<skill::AddSource>(&mut peer, &source).await;
        assert_eq!(
            successful::<skill::RefreshSource>(
                &mut peer,
                &skill::RefreshSkillSource {
                    id: registered.id.clone()
                },
            )
            .await,
            1,
        );
        let catalog = successful::<skill::Catalog>(
            &mut peer,
            &skill::SkillCatalogRequest {
                query: Some(DIRECTORY.into()),
                after: None,
            },
        )
        .await;
        let verified = catalog
            .skills
            .into_iter()
            .find(|entry| {
                entry.origin == skill::SkillCatalogOrigin::Registered
                    && entry.source.as_ref() == Some(&source)
            })
            .expect("the pinned registered entry should be visible");
        let target = skill::CatalogSkillTarget {
            id: verified.id,
            provider: AgentProvider::Codex,
        };
        rejected(
            peer.call::<skill::InstallCatalog>(&target).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!workspace.join(".codex").exists());
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();

        let entry = format!(".codex/skills/{DIRECTORY}/SKILL.md");
        let destination = workspace.join(".codex/skills").join(DIRECTORY);
        let installed = successful::<skill::InstallCatalog>(&mut peer, &target).await;
        assert_eq!(installed.commit, COMMIT);
        assert_eq!(installed.entry, entry);
        assert_eq!(installed.target.directory, DIRECTORY);
        assert!(!installed.reused);
        let marker_path = destination.join(".cate-skill.json");
        let marker: serde_json::Value =
            serde_json::from_slice(&fs::read(&marker_path).unwrap()).unwrap();
        assert_eq!(marker["id"], target.id);
        assert_eq!(marker["catalog"]["commit"], COMMIT);
        for (name, digest) in FILES {
            assert_eq!(
                cate_foundation::sha256_hex(&fs::read(destination.join(name)).unwrap()),
                digest
            );
            assert_eq!(marker["files"][name], digest);
        }
        assert_eq!(fs::read_dir(&destination).unwrap().count(), FILES.len() + 1);
        let retry = successful::<skill::InstallCatalog>(&mut peer, &target).await;
        assert_eq!(
            retry,
            skill::CatalogSkillInstallation {
                reused: true,
                ..installed.clone()
            }
        );

        assert!(
            successful::<skill::RemoveSource>(
                &mut peer,
                &skill::RemoveSkillSource { id: registered.id },
            )
            .await
        );
        rejected(
            peer.call::<skill::InstallCatalog>(&target).await,
            RpcErrorCode::Gone,
        );
        assert_eq!(
            successful::<skill::RemoveCatalog>(&mut peer, &installed.target).await,
            skill::BundledSkillRemoval::Removed,
        );
        assert!(!destination.exists());
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
        println!(
            "Downloaded the pinned GitHub skill, verified both published files, and removed it after retiring its registered source."
        );
    });
}

#[test]
fn curated_skill_catalog_is_offline_bounded_and_prefers_bundled_entries() {
    use cate_protocol::skill_rpc as skill;

    async fn catalog(
        peer: &mut Peer,
        request: &skill::SkillCatalogRequest,
    ) -> skill::SkillCatalogPage {
        let reply = peer.call::<skill::Catalog>(request).await;
        let Reply::Ok(value) = reply else {
            panic!("skill catalog failed: {reply:?}");
        };
        skill::Catalog::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut peer = Peer::open(&config, Some(83), false).await;
        let mut request = skill::SkillCatalogRequest {
            query: None,
            after: None,
        };
        rejected(
            visitor.call::<skill::Catalog>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            visitor.call::<skill::RefreshCatalog>(&()).await,
            RpcErrorCode::Unauthorized,
        );
        let seed: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../assets/registry/skills-index.json"))
                .unwrap();
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let page = catalog(&mut peer, &request).await;
            assert_eq!(page.curated_at, seed["generatedAt"]);
            assert!(page.skills.len() <= skill::MAX_SKILL_CATALOG_PAGE);
            for item in page.skills {
                assert_eq!(item.origin, skill::SkillCatalogOrigin::Curated);
                assert!(item.source.is_some());
                assert!(seen.insert(item.id));
            }
            let Some(next) = page.next else {
                break;
            };
            assert!(seen.contains(&next.id));
            request.after = Some(next);
        }
        assert_eq!(seen.len(), seed["skills"].as_array().unwrap().len());
        request.query = Some(" CATE-CLI ".into());
        request.after = None;
        let page = catalog(&mut peer, &request).await;
        assert_eq!(page.skills.len(), 1);
        assert_eq!(page.skills[0].id, "cate/cate-cli");
        assert_eq!(page.skills[0].source.as_ref().unwrap().repo, "0-ai-ug/cate");
        request.after = Some(skill::SkillCatalogCursor {
            revision: cate_foundation::sha256_hex(include_bytes!(
                "../../../assets/registry/skills-index.json"
            )),
            id: "cate/cate-theme".into(),
        });
        rejected(
            peer.call::<skill::Catalog>(&request).await,
            RpcErrorCode::InvalidRequest,
        );
        drop((peer, visitor));
        stop.send(()).unwrap();
        task.await.unwrap();

        let (config, _) = installed_skill_fixture(&fixture, config);
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(83), false).await;
        request.after = None;
        let filtered = catalog(&mut peer, &request).await;
        assert_eq!(filtered.skills.len(), 1);
        assert_eq!(filtered.skills[0].id, "cate/cate-cli");
        assert_eq!(
            filtered.skills[0].origin,
            skill::SkillCatalogOrigin::Bundled
        );
        request.query = None;
        let unfiltered = catalog(&mut peer, &request).await;
        assert_eq!(unfiltered.skills[0].id, "cate/cate-cli");
        assert_eq!(unfiltered.skills.len(), skill::MAX_SKILL_CATALOG_PAGE);
        assert!(!config.runtime.workspace().join(".cate").exists());
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn file_admission_and_resource_ownership_share_the_workspace_control_lifetime() {
    run(async {
        let (_fixture, config) = config();
        fs::write(config.runtime.workspace().join("file"), b"safe").unwrap();
        let (stop, task) = start(&config).await;
        let read = request(1, "file", 4);
        let mut version = Peer::open(&config, None, false).await;
        rejected(
            version.call::<rpc::Read>(&read).await,
            RpcErrorCode::Unauthorized,
        );
        let mut incompatible = Peer::open(&config, Some(3), true).await;
        rejected(
            incompatible.call::<rpc::Read>(&read).await,
            RpcErrorCode::Incompatible,
        );
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut other = Peer::open(&config, Some(2), false).await;
        let handle = owner.read_file(&read).await;
        assert!(!other.release(&handle).await);
        denied(&config, 2, handle.clone()).await;
        assert_eq!(download(&config, 1, handle.clone()).await.unwrap(), b"safe");
        drop(owner);
        timeout(Duration::from_secs(3), async {
            loop {
                if download(&config, 1, handle.clone()).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("closing control must revoke file capture");
        let fresh = other.read_file(&read).await;
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(!config.runtime.socket().exists());
        drop((other, fresh, version, incompatible));
    });
}

#[test]
fn native_file_dispatch_refuses_escape_stale_roots_and_invalid_runtime_encodings() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let private = fixture.root().join("private");
        fs::create_dir(&private).unwrap();
        fs::write(private.join("sentinel"), b"private").unwrap();
        symlink(&private, root.join("escape")).unwrap();
        symlink("escape/", root.join("indirect")).unwrap();
        fs::write(root.join("safe"), b"safe").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let absolute_private = private.join("sentinel");
        for path in [
            "../private/sentinel",
            absolute_private.to_str().unwrap(),
            "escape/sentinel",
            "indirect/sentinel",
        ] {
            let reply = peer.call::<rpc::Read>(&request(1, path, 1024)).await;
            assert!(matches!(reply, Reply::Error(_)), "escaped {path}");
        }
        rejected(
            peer.call::<rpc::Read>(&request(1, "escape/new-file.txt", 1024))
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<rpc::Read>(&FileReadRequest {
                read: 1,
                path: FilePath::WindowsUtf16(vec![65]),
                max_bytes: 1024,
                observed: None,
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );
        rejected(
            peer.call::<rpc::Read>(&request(1, "missing", 1024)).await,
            RpcErrorCode::Gone,
        );
        let handle = peer.read_file(&request(1, "safe", 4)).await;
        // Reads and document traffic retain the same admitted resource scope.
        assert!(matches!(
            peer.call::<cate_protocol::document_rpc::Snapshot>(&())
                .await,
            Reply::Ok(_)
        ));
        assert!(peer.release(&handle).await);
        fs::rename(root, fixture.root().join("retired")).unwrap();
        fs::create_dir(root).unwrap();
        fs::write(root.join("safe"), b"new").unwrap();
        rejected(
            peer.call::<rpc::Read>(&request(2, "safe", 4)).await,
            RpcErrorCode::Unauthorized,
        );
        assert_eq!(fs::read(private.join("sentinel")).unwrap(), b"private");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_file_operations_cannot_mutate_runtime_private_data_via_a_workspace_alias() {
    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let (stop, task) = start(&config).await;
        let private = config.runtime.directory().join("protected-fixture");
        fs::create_dir(&private).unwrap();
        fs::write(private.join("protected.txt"), b"private fixture bytes").unwrap();
        symlink(&private, root.join("runtime-data")).unwrap();
        fs::write(root.join("source.txt"), b"workspace fixture bytes").unwrap();
        let mut peer = Peer::open(&config, Some(1), false).await;
        let entry = |parent: &str, name: &str| rpc::CreateEntryRequest {
            parent: FilePath::Utf8(parent.into()),
            name: FilePath::Utf8(name.into()),
        };
        let assert_refused = |reply: Reply| {
            assert!(
                matches!(reply, Reply::Error(ref error)
                if matches!(error.code, RpcErrorCode::Unauthorized | RpcErrorCode::InvalidRequest | RpcErrorCode::Gone)),
                "the admitted file route must refuse the private parent: {reply:?}"
            );
        };
        assert_eq!(
            ok::<rpc::CreateFile>(&mut peer, &entry(".", "ordinary.txt")).await,
            FilePath::Utf8("ordinary.txt".into())
        );
        assert_refused(
            peer.call::<rpc::Read>(&request(1, "runtime-data/protected.txt", 32))
                .await,
        );
        assert_refused(
            peer.call::<rpc::CreateFile>(&entry("runtime-data", "new.txt"))
                .await,
        );
        assert_refused(
            peer.call::<rpc::CreateDirectory>(&entry("runtime-data", "new-folder"))
                .await,
        );
        let protected = entry("runtime-data", "protected.txt");
        assert_refused(
            peer.call::<rpc::RenameEntry>(&rpc::RenameEntryRequest {
                parent: protected.parent.clone(),
                name: protected.name.clone(),
                new_name: FilePath::Utf8("renamed.txt".into()),
                observed: None,
            })
            .await,
        );
        assert_refused(
            peer.call::<rpc::RemoveEntry>(&rpc::RemoveEntryRequest {
                entry: protected.clone(),
                observed: None,
            })
            .await,
        );
        for (source, destination) in [
            (protected, entry(".", "moved-out.txt")),
            (
                entry(".", "source.txt"),
                entry("runtime-data", "moved-in.txt"),
            ),
        ] {
            assert_refused(
                peer.call::<rpc::MoveEntry>(&rpc::MoveEntryRequest {
                    source,
                    destination,
                    observed: None,
                })
                .await,
            );
        }
        let bytes = b"import fixture";
        let prepare = peer
            .call::<rpc::PrepareImport>(&rpc::ImportFileRequest {
                operation: 1,
                destination: entry("runtime-data", "import.txt"),
                observed: None,
                length: bytes.len() as u64,
                sha256: Sha256::digest(bytes).into(),
            })
            .await;
        match prepare {
            Reply::Ok(value) => {
                let upload = rpc::PrepareImport::decode_output(value).unwrap();
                upload_file(&config, 1, &upload, bytes).await.unwrap();
                assert_refused(peer.call::<rpc::CommitImport>(&upload).await);
            }
            failure => assert_refused(failure),
        }
        assert_eq!(
            fs::read(private.join("protected.txt")).unwrap(),
            b"private fixture bytes"
        );
        assert_eq!(fs::read_dir(private).unwrap().count(), 1);
        assert_eq!(
            fs::read(root.join("source.txt")).unwrap(),
            b"workspace fixture bytes"
        );
        assert!(!root.join("moved-out.txt").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_directory_creation_is_exclusive_and_confined_to_existing_native_parents() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(root.join("parent")).unwrap();
        fs::write(root.join("parent/occupied"), b"keep").unwrap();
        symlink("parent", root.join("inside-alias")).unwrap();
        symlink(&outside, root.join("outside-alias")).unwrap();
        symlink("missing-target", root.join("parent/linked-entry")).unwrap();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut first = Peer::open(&config, Some(1), false).await;
        let mut second = Peer::open(&config, Some(2), false).await;
        let request = |parent: &str, name: &str| rpc::CreateEntryRequest {
            parent: FilePath::Utf8(parent.into()),
            name: FilePath::Utf8(name.into()),
        };

        let new_root_folder = request(".", "new folder");
        rejected(
            visitor.call::<rpc::CreateDirectory>(&new_root_folder).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!root.join("new folder").exists());
        let (left, right) = tokio::join!(
            first.call::<rpc::CreateDirectory>(&new_root_folder),
            second.call::<rpc::CreateDirectory>(&new_root_folder),
        );
        let (created, duplicate) = match (left, right) {
            (Reply::Ok(path), other) | (other, Reply::Ok(path)) => (path, other),
            (left, right) => panic!("directory creation rejected: {left:?}, {right:?}"),
        };
        assert_eq!(
            rpc::CreateDirectory::decode_output(created).unwrap(),
            FilePath::Utf8("new folder".into())
        );
        rejected(duplicate, RpcErrorCode::Conflict);
        assert!(root.join("new folder").is_dir());

        let nested_folder = rpc::CreateEntryRequest {
            parent: FilePath::UnixBytes(b"parent".to_vec()),
            name: FilePath::Utf8("新規".into()),
        };
        let reply = first.call::<rpc::CreateDirectory>(&nested_folder).await;
        let Reply::Ok(path) = reply else {
            panic!("nested directory creation rejected: {reply:?}");
        };
        assert_eq!(
            rpc::CreateDirectory::decode_output(path).unwrap(),
            FilePath::UnixBytes("parent/新規".as_bytes().to_vec())
        );
        let listing = second
            .call::<rpc::List>(&rpc::FileListRequest {
                listing: 1,
                path: nested_folder.parent.clone(),
                after: None,
            })
            .await;
        let Reply::Ok(page) = listing else {
            panic!("listing created directory failed: {listing:?}");
        };
        assert!(
            rpc::List::decode_output(page)
                .unwrap()
                .entries
                .iter()
                .any(|entry| {
                    entry.name == FilePath::UnixBytes("新規".as_bytes().to_vec())
                        && entry.kind == rpc::FileEntryKind::Directory
                })
        );

        for name in ["occupied", "linked-entry"] {
            rejected(
                second
                    .call::<rpc::CreateDirectory>(&request("parent", name))
                    .await,
                RpcErrorCode::Conflict,
            );
        }
        assert_eq!(fs::read(root.join("parent/occupied")).unwrap(), b"keep");
        assert_eq!(
            fs::read_link(root.join("parent/linked-entry")).unwrap(),
            Path::new("missing-target")
        );
        rejected(
            first
                .call::<rpc::CreateDirectory>(&request("missing/deeper", "child"))
                .await,
            RpcErrorCode::Gone,
        );
        assert!(!root.join("missing").exists());
        rejected(
            first
                .call::<rpc::CreateDirectory>(&request(".", "missing/child"))
                .await,
            RpcErrorCode::InvalidRequest,
        );
        for (parent, code) in [
            ("inside-alias", RpcErrorCode::Gone),
            ("outside-alias", RpcErrorCode::Gone),
            ("../outside", RpcErrorCode::InvalidRequest),
        ] {
            rejected(
                first
                    .call::<rpc::CreateDirectory>(&request(parent, "child"))
                    .await,
                code,
            );
        }
        assert!(!root.join("parent/child").exists());
        assert!(!outside.join("child").exists());

        let retired = fixture.root().join("retired");
        fs::rename(root, &retired).unwrap();
        fs::create_dir(root).unwrap();
        rejected(
            second
                .call::<rpc::CreateDirectory>(&request(".", "stale"))
                .await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!retired.join("stale").exists());
        assert!(!root.join("stale").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_file_creation_is_empty_exclusive_and_refuses_aliased_parents() {
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let outside = fixture.root().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::create_dir_all(root.join("parent/directory")).unwrap();
        symlink(&outside, root.join("alias")).unwrap();
        symlink("missing-target", root.join("parent/link")).unwrap();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut first = Peer::open(&config, Some(1), false).await;
        let mut second = Peer::open(&config, Some(2), false).await;
        let request = |parent: &str, name: &str| rpc::CreateEntryRequest {
            parent: FilePath::Utf8(parent.into()),
            name: FilePath::Utf8(name.into()),
        };
        let new_file = rpc::CreateEntryRequest {
            parent: FilePath::Utf8("parent".into()),
            name: FilePath::UnixBytes(b"new\\file.txt".to_vec()),
        };
        let created_path = root.join("parent/new\\file.txt");
        rejected(
            visitor.call::<rpc::CreateFile>(&new_file).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!created_path.exists());
        let (left, right) = tokio::join!(
            first.call::<rpc::CreateFile>(&new_file),
            second.call::<rpc::CreateFile>(&new_file),
        );
        let (created, duplicate) = match (left, right) {
            (Reply::Ok(path), other) | (other, Reply::Ok(path)) => (path, other),
            (left, right) => panic!("file creation rejected: {left:?}, {right:?}"),
        };
        assert_eq!(
            rpc::CreateFile::decode_output(created).unwrap(),
            FilePath::UnixBytes(b"parent/new\\file.txt".to_vec())
        );
        rejected(duplicate, RpcErrorCode::Conflict);
        assert!(created_path.is_file());
        assert!(fs::read(&created_path).unwrap().is_empty());
        fs::write(&created_path, b"keep").unwrap();
        rejected(
            second.call::<rpc::CreateFile>(&new_file).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&created_path).unwrap(), b"keep");

        for name in ["directory", "link"] {
            rejected(
                first
                    .call::<rpc::CreateFile>(&request("parent", name))
                    .await,
                RpcErrorCode::Conflict,
            );
        }
        assert!(root.join("parent/directory").is_dir());
        assert_eq!(
            fs::read_link(root.join("parent/link")).unwrap(),
            Path::new("missing-target")
        );
        assert!(!root.join("parent/missing-target").exists());

        for parent in ["alias", "missing/deeper"] {
            rejected(
                first
                    .call::<rpc::CreateFile>(&request(parent, "child"))
                    .await,
                RpcErrorCode::Gone,
            );
        }
        assert!(!outside.join("child").exists());
        assert!(!root.join("missing").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_rename_preserves_destinations_and_serializes_with_shared_text() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("file RPC refused: {reply:?}");
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("left"), b"left").unwrap();
        fs::write(root.join("right"), b"right").unwrap();
        fs::write(root.join("occupied"), b"keep").unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("folder/note"), b"draft").unwrap();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut first = Peer::open(&config, Some(1), false).await;
        let mut second = Peer::open(&config, Some(2), false).await;
        let rename = |name: &str, new_name: &str| rpc::RenameEntryRequest {
            parent: FilePath::Utf8(".".into()),
            name: FilePath::Utf8(name.into()),
            new_name: FilePath::Utf8(new_name.into()),
            observed: None,
        };
        let left = rename("left", "winner");
        let right = rename("right", "winner");
        rejected(
            visitor.call::<rpc::RenameEntry>(&left).await,
            RpcErrorCode::Unauthorized,
        );
        assert!(!root.join("winner").exists());
        let (left, right) = tokio::join!(
            first.call::<rpc::RenameEntry>(&left),
            second.call::<rpc::RenameEntry>(&right),
        );
        let (winner, loser, accepted, refused) = if matches!(left, Reply::Ok(_)) {
            ("left", "right", left, right)
        } else {
            ("right", "left", right, left)
        };
        assert_eq!(
            output::<rpc::RenameEntry>(accepted),
            FilePath::Utf8("winner".into())
        );
        rejected(refused, RpcErrorCode::Conflict);
        assert_eq!(fs::read(root.join("winner")).unwrap(), winner.as_bytes());
        assert!(!root.join(winner).exists());
        rejected(
            second
                .call::<rpc::RenameEntry>(&rename(loser, "occupied"))
                .await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(root.join(loser)).unwrap(), loser.as_bytes());
        assert_eq!(fs::read(root.join("occupied")).unwrap(), b"keep");

        let mut listing = rpc::FileListRequest {
            listing: 1,
            path: FilePath::Utf8(".".into()),
            after: None,
        };
        let page = output::<rpc::List>(first.call::<rpc::List>(&listing).await);
        let mut observed_rename = rename("occupied", "renamed");
        observed_rename.name = FilePath::UnixBytes(b"occupied".to_vec());
        observed_rename.observed = Some(rpc::FileSourcePage {
            listing: page.listing,
            page: page.page,
        });
        rejected(
            second.call::<rpc::RenameEntry>(&observed_rename).await,
            RpcErrorCode::Gone,
        );
        fs::rename(root.join("occupied"), root.join("retired")).unwrap();
        fs::write(root.join("occupied"), b"replacement").unwrap();
        rejected(
            first.call::<rpc::RenameEntry>(&observed_rename).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(root.join("retired")).unwrap(), b"keep");
        assert_eq!(fs::read(root.join("occupied")).unwrap(), b"replacement");
        assert!(!root.join("renamed").exists());

        listing.listing += 1;
        let page = output::<rpc::List>(first.call::<rpc::List>(&listing).await);
        observed_rename.observed = Some(rpc::FileSourcePage {
            listing: page.listing,
            page: page.page,
        });
        assert_eq!(
            output::<rpc::RenameEntry>(first.call::<rpc::RenameEntry>(&observed_rename).await),
            FilePath::Utf8("renamed".into())
        );
        assert_eq!(fs::read(root.join("renamed")).unwrap(), b"replacement");

        let head = output::<rpc::OpenText>(
            first
                .call::<rpc::OpenText>(&text::Open {
                    path: FilePath::Utf8("folder/note".into()),
                })
                .await,
        );
        let buffer = text::Buffer {
            buffer: head.buffer,
        };
        let edited = output::<rpc::EditText>(
            first
                .call::<rpc::EditText>(&text::Edit {
                    buffer: head.buffer,
                    edit: TextEdit {
                        expected: head.version,
                        start: 5,
                        delete_bytes: 0,
                        insert: " saved".into(),
                    },
                })
                .await,
        );
        assert!(edited.dirty);
        let move_folder = rename("folder", "moved");
        rejected(
            second.call::<rpc::RenameEntry>(&move_folder).await,
            RpcErrorCode::Conflict,
        );
        assert!(!root.join("moved").exists());
        assert_eq!(
            output::<rpc::TextHead>(second.call::<rpc::TextHead>(&buffer).await),
            edited
        );

        let prepared = output::<rpc::PrepareTextSave>(
            first
                .call::<rpc::PrepareTextSave>(&text::PrepareSave {
                    create_parents: false,
                    overwrite: None,
                    destination: None,
                    recreate: false,
                    buffer: buffer.buffer,
                    operation: 1,
                    expected: edited.version,
                    baseline: edited.baseline,
                })
                .await,
        );
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        rejected(
            second.call::<rpc::RenameEntry>(&move_folder).await,
            RpcErrorCode::Conflict,
        );
        let saved = output::<rpc::SaveText>(
            first
                .call::<rpc::SaveText>(&text::Save {
                    buffer: buffer.buffer,
                    operation: 1,
                })
                .await,
        );
        assert!(!saved.head.dirty);
        assert_eq!(
            output::<rpc::RenameEntry>(second.call::<rpc::RenameEntry>(&move_folder).await),
            FilePath::Utf8("moved".into()),
        );
        rejected(
            first.call::<rpc::TextHead>(&buffer).await,
            RpcErrorCode::Gone,
        );
        assert!(!root.join("folder").exists());
        assert_eq!(fs::read(root.join("moved/note")).unwrap(), b"draft saved");
        let reopened = output::<rpc::OpenText>(
            first
                .call::<rpc::OpenText>(&text::Open {
                    path: FilePath::Utf8("moved/note".into()),
                })
                .await,
        );
        assert_ne!(reopened.buffer, buffer.buffer);
        assert!(!reopened.dirty);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_move_between_directories_preserves_buffers_and_destinations() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("file RPC refused: {reply:?}");
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir_all(root.join("from/draft")).unwrap();
        fs::create_dir(root.join("to")).unwrap();
        fs::write(root.join("from/draft/note"), b"before").unwrap();
        fs::write(root.join("from/file"), b"source").unwrap();
        fs::write(root.join("from/replaced"), b"old entry").unwrap();
        fs::write(root.join("to/file"), b"occupied").unwrap();
        fs::write(root.join("to/Retained"), b"draft baseline").unwrap();
        symlink(fixture.root(), root.join("alias")).unwrap();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut first = Peer::open(&config, Some(1), false).await;
        let mut second = Peer::open(&config, Some(2), false).await;
        let path = |text: &str| FilePath::Utf8(text.into());
        let entry = |parent: &str, name: &str| rpc::CreateEntryRequest {
            parent: path(parent),
            name: path(name),
        };
        let relocate = |from, source, to, destination| rpc::MoveEntryRequest {
            source: entry(from, source),
            destination: entry(to, destination),
            observed: None,
        };
        let folder = relocate("from", "draft", "to", "moved");
        rejected(
            visitor.call::<rpc::MoveEntry>(&folder).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            second
                .call::<rpc::MoveEntry>(&relocate("from", "file", "to", "file"))
                .await,
            RpcErrorCode::Conflict,
        );
        rejected(
            second
                .call::<rpc::MoveEntry>(&relocate("from", "file", "from", "renamed"))
                .await,
            RpcErrorCode::InvalidRequest,
        );
        let escape = relocate("from", "file", "..", "escape");
        rejected(
            second.call::<rpc::MoveEntry>(&escape).await,
            RpcErrorCode::InvalidRequest,
        );
        let aliased = relocate("from", "file", "alias", "escape");
        assert!(matches!(
            second.call::<rpc::MoveEntry>(&aliased).await,
            Reply::Error(_)
        ));
        assert!(!fixture.root().join("escape").exists());
        assert_eq!(fs::read(root.join("from/file")).unwrap(), b"source");
        assert_eq!(fs::read(root.join("to/file")).unwrap(), b"occupied");
        let page = output::<rpc::List>(
            second
                .call::<rpc::List>(&rpc::FileListRequest {
                    listing: 1,
                    path: path("from"),
                    after: None,
                })
                .await,
        );
        let mut stale = relocate("from", "replaced", "to", "replaced");
        stale.source.name = FilePath::UnixBytes(b"replaced".to_vec());
        stale.observed = Some(rpc::FileSourcePage {
            listing: page.listing,
            page: page.page,
        });
        fs::rename(root.join("from/replaced"), root.join("from/original")).unwrap();
        fs::write(root.join("from/replaced"), b"replacement entry").unwrap();
        rejected(
            second.call::<rpc::MoveEntry>(&stale).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read(root.join("from/replaced")).unwrap(),
            b"replacement entry"
        );
        assert!(!root.join("to/replaced").exists());

        let head = output::<rpc::OpenText>(
            first
                .call::<rpc::OpenText>(&text::Open {
                    path: path("from/draft/note"),
                })
                .await,
        );
        let buffer = text::Buffer {
            buffer: head.buffer,
        };
        let edited = output::<rpc::EditText>(
            first
                .call::<rpc::EditText>(&text::Edit {
                    buffer: head.buffer,
                    edit: TextEdit {
                        expected: head.version,
                        start: 6,
                        delete_bytes: 0,
                        insert: " saved".into(),
                    },
                })
                .await,
        );
        assert!(edited.dirty);
        rejected(
            second.call::<rpc::MoveEntry>(&folder).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(root.join("from/draft/note")).unwrap(), b"before");
        assert!(!root.join("to/moved").exists());

        let prepared = output::<rpc::PrepareTextSave>(
            first
                .call::<rpc::PrepareTextSave>(&text::PrepareSave {
                    create_parents: false,
                    overwrite: None,
                    destination: None,
                    recreate: false,
                    buffer: head.buffer,
                    operation: 1,
                    expected: edited.version,
                    baseline: edited.baseline,
                })
                .await,
        );
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        rejected(
            second.call::<rpc::MoveEntry>(&folder).await,
            RpcErrorCode::Conflict,
        );
        let saved = output::<rpc::SaveText>(
            first
                .call::<rpc::SaveText>(&text::Save {
                    buffer: head.buffer,
                    operation: 1,
                })
                .await,
        );
        assert!(!saved.head.dirty);
        assert_eq!(
            output::<rpc::MoveEntry>(second.call::<rpc::MoveEntry>(&folder).await),
            path("to/moved"),
        );
        rejected(
            first.call::<rpc::TextHead>(&buffer).await,
            RpcErrorCode::Gone,
        );
        assert!(!root.join("from/draft").exists());
        assert_eq!(
            fs::read(root.join("to/moved/note")).unwrap(),
            b"before saved"
        );
        let moved = output::<rpc::OpenText>(
            second
                .call::<rpc::OpenText>(&text::Open {
                    path: path("to/moved/note"),
                })
                .await,
        );
        assert_ne!(moved.buffer, head.buffer);
        assert!(!moved.dirty);
        let retained = output::<rpc::OpenText>(
            first
                .call::<rpc::OpenText>(&text::Open {
                    path: path("to/Retained"),
                })
                .await,
        );
        let retained = output::<rpc::EditText>(
            first
                .call::<rpc::EditText>(&text::Edit {
                    buffer: retained.buffer,
                    edit: TextEdit {
                        expected: retained.version,
                        start: 0,
                        delete_bytes: 0,
                        insert: "unsaved ".into(),
                    },
                })
                .await,
        );
        fs::remove_file(root.join("to/Retained")).unwrap();
        rejected(
            second
                .call::<rpc::MoveEntry>(&relocate("from", "file", "to", "retained"))
                .await,
            RpcErrorCode::Conflict,
        );
        assert!(
            output::<rpc::TextHead>(
                first
                    .call::<rpc::TextHead>(&text::Buffer {
                        buffer: retained.buffer
                    })
                    .await
            )
            .dirty
        );
        assert_eq!(fs::read(root.join("from/file")).unwrap(), b"source");
        assert!(!root.join("to/retained").exists());
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_remove_deletes_listed_entries_and_protects_drafts() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    fn output<M: RpcMethod>(reply: Reply) -> M::Output {
        let Reply::Ok(value) = reply else {
            panic!("file RPC refused: {reply:?}");
        };
        M::decode_output(value).unwrap()
    }

    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir_all(root.join("folder/nested")).unwrap();
        fs::write(root.join("folder/nested/note"), b"draft").unwrap();
        fs::write(root.join("folder/file"), b"file").unwrap();
        fs::write(root.join("replaced"), b"old entry").unwrap();
        fs::create_dir(fixture.root().join("outside")).unwrap();
        fs::write(fixture.root().join("outside/kept"), b"kept").unwrap();
        symlink(fixture.root().join("outside"), root.join("folder/link")).unwrap();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut first = Peer::open(&config, Some(1), false).await;
        let mut second = Peer::open(&config, Some(2), false).await;
        let path = |text: &str| FilePath::Utf8(text.into());
        let remove = |parent: &str, name: &str| rpc::RemoveEntryRequest {
            entry: rpc::CreateEntryRequest {
                parent: path(parent),
                name: path(name),
            },
            observed: None,
        };
        let folder = remove(".", "folder");
        rejected(
            visitor.call::<rpc::RemoveEntry>(&folder).await,
            RpcErrorCode::Unauthorized,
        );
        for invalid in [
            remove(".", ".."),
            remove("..", "escape"),
            remove(".", "a/b"),
        ] {
            rejected(
                second.call::<rpc::RemoveEntry>(&invalid).await,
                RpcErrorCode::InvalidRequest,
            );
        }
        // A listed symlink is unlinked itself, bound to its observed link;
        // its target folder stays.
        let listed = output::<rpc::List>(
            second
                .call::<rpc::List>(&rpc::FileListRequest {
                    listing: 7,
                    path: path("folder"),
                    after: None,
                })
                .await,
        );
        let mut link = remove("folder", "link");
        link.entry.name = FilePath::UnixBytes(b"link".to_vec());
        link.observed = Some(rpc::FileSourcePage {
            listing: listed.listing,
            page: listed.page,
        });
        fs::remove_file(root.join("folder/link")).unwrap();
        symlink(
            fixture.root().join("outside/kept"),
            root.join("folder/link"),
        )
        .unwrap();
        rejected(
            second.call::<rpc::RemoveEntry>(&link).await,
            RpcErrorCode::Conflict,
        );
        assert!(fs::symlink_metadata(root.join("folder/link")).is_ok());
        let listed = output::<rpc::List>(
            second
                .call::<rpc::List>(&rpc::FileListRequest {
                    listing: 8,
                    path: path("folder"),
                    after: None,
                })
                .await,
        );
        link.observed = Some(rpc::FileSourcePage {
            listing: listed.listing,
            page: listed.page,
        });
        output::<rpc::RemoveEntry>(second.call::<rpc::RemoveEntry>(&link).await);
        assert!(fs::symlink_metadata(root.join("folder/link")).is_err());
        assert_eq!(
            fs::read(fixture.root().join("outside/kept")).unwrap(),
            b"kept"
        );
        rejected(
            second
                .call::<rpc::RemoveEntry>(&remove(".", "missing"))
                .await,
            RpcErrorCode::Gone,
        );

        let page = output::<rpc::List>(
            second
                .call::<rpc::List>(&rpc::FileListRequest {
                    listing: 9,
                    path: path("."),
                    after: None,
                })
                .await,
        );
        let mut stale = remove(".", "replaced");
        stale.entry.name = FilePath::UnixBytes(b"replaced".to_vec());
        stale.observed = Some(rpc::FileSourcePage {
            listing: page.listing,
            page: page.page,
        });
        fs::rename(root.join("replaced"), root.join("original")).unwrap();
        fs::write(root.join("replaced"), b"replacement entry").unwrap();
        rejected(
            second.call::<rpc::RemoveEntry>(&stale).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            fs::read(root.join("replaced")).unwrap(),
            b"replacement entry"
        );

        let head = output::<rpc::OpenText>(
            first
                .call::<rpc::OpenText>(&text::Open {
                    path: path("folder/nested/note"),
                })
                .await,
        );
        let edited = output::<rpc::EditText>(
            first
                .call::<rpc::EditText>(&text::Edit {
                    buffer: head.buffer,
                    edit: TextEdit {
                        expected: head.version,
                        start: 0,
                        delete_bytes: 0,
                        insert: "unsaved ".into(),
                    },
                })
                .await,
        );
        assert!(edited.dirty);
        rejected(
            second.call::<rpc::RemoveEntry>(&folder).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(root.join("folder/nested/note")).unwrap(), b"draft");
        let prepared = output::<rpc::PrepareTextSave>(
            first
                .call::<rpc::PrepareTextSave>(&text::PrepareSave {
                    create_parents: false,
                    overwrite: None,
                    destination: None,
                    recreate: false,
                    buffer: head.buffer,
                    operation: 1,
                    expected: edited.version,
                    baseline: edited.baseline,
                })
                .await,
        );
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        rejected(
            second.call::<rpc::RemoveEntry>(&folder).await,
            RpcErrorCode::Conflict,
        );
        let saved = output::<rpc::SaveText>(
            first
                .call::<rpc::SaveText>(&text::Save {
                    buffer: head.buffer,
                    operation: 1,
                })
                .await,
        );
        assert!(!saved.head.dirty);

        assert_eq!(
            output::<rpc::RemoveEntry>(second.call::<rpc::RemoveEntry>(&folder).await),
            path("folder"),
        );
        assert!(!root.join("folder").exists());
        assert_eq!(
            fs::read(fixture.root().join("outside/kept")).unwrap(),
            b"kept"
        );
        rejected(
            first
                .call::<rpc::TextHead>(&text::Buffer {
                    buffer: head.buffer,
                })
                .await,
            RpcErrorCode::Gone,
        );
        assert_eq!(
            output::<rpc::RemoveEntry>(
                second
                    .call::<rpc::RemoveEntry>(&remove(".", "replaced"))
                    .await
            ),
            path("replaced"),
        );
        assert!(!root.join("replaced").exists());
        assert_eq!(fs::read(root.join("original")).unwrap(), b"old entry");
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_directory_pages_are_retry_safe_bounded_and_owned_by_the_control_session() {
    run(async {
        use rpc::{FileEntryKind, FileListPage, FileListRequest, FileListingId};
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("folder")).unwrap();
        for index in 0..1050 {
            fs::write(root.join("folder").join(format!("entry-{index:04}")), []).unwrap();
        }
        fs::write(root.join("readable"), b"safe").unwrap();
        symlink(fixture.root().join("private"), root.join("external")).unwrap();
        let (stop, task) = start(&config).await;
        let first = FileListRequest {
            listing: 1,
            path: FilePath::Utf8("folder".into()),
            after: None,
        };
        let mut public = Peer::open(&config, None, false).await;
        rejected(
            public.call::<rpc::List>(&first).await,
            RpcErrorCode::Unauthorized,
        );
        let mut incompatible = Peer::open(&config, Some(3), true).await;
        rejected(
            incompatible.call::<rpc::List>(&first).await,
            RpcErrorCode::Incompatible,
        );
        let mut owner = Peer::open(&config, Some(1), false).await;
        let mut other = Peer::open(&config, Some(2), false).await;
        let decode = |reply: Reply| {
            let Reply::Ok(value) = reply else {
                panic!("directory page rejected: {reply:?}")
            };
            rpc::List::decode_output(value).unwrap()
        };
        let page: FileListPage = decode(owner.call::<rpc::List>(&first).await);
        assert!(page.valid());
        assert!(!page.complete);
        assert_eq!(page.entries.len(), rpc::MAX_DIRECTORY_ENTRIES);
        assert_eq!(decode(owner.call::<rpc::List>(&first).await), page);
        assert_eq!(
            other
                .call::<rpc::CloseListing>(&FileListingId { listing: 1 })
                .await,
            Reply::Ok(serde_json::json!(false))
        );
        rejected(
            other
                .call::<rpc::List>(&FileListRequest {
                    after: Some(1),
                    ..first.clone()
                })
                .await,
            RpcErrorCode::Gone,
        );
        rejected(
            owner
                .call::<rpc::List>(&FileListRequest {
                    after: Some(999),
                    ..first.clone()
                })
                .await,
            RpcErrorCode::Conflict,
        );
        rejected(
            owner
                .call::<rpc::List>(&FileListRequest {
                    listing: 2,
                    path: FilePath::Utf8("missing".into()),
                    after: None,
                })
                .await,
            RpcErrorCode::Gone,
        );
        let mut names = std::collections::BTreeSet::new();
        let mut page = page;
        let mut pages = 0;
        loop {
            pages += 1;
            assert!(page.valid());
            for entry in &page.entries {
                assert_eq!(entry.kind, FileEntryKind::File);
                assert!(names.insert(entry.name.clone()));
            }
            if page.complete {
                break;
            }
            let next = FileListRequest {
                after: Some(page.page),
                ..first.clone()
            };
            page = decode(owner.call::<rpc::List>(&next).await);
            assert_eq!(decode(owner.call::<rpc::List>(&next).await), page);
        }
        assert!(pages >= 9);
        assert_eq!(names.len(), 1050);
        rejected(
            owner
                .call::<rpc::List>(&FileListRequest {
                    after: Some(page.page),
                    ..first.clone()
                })
                .await,
            RpcErrorCode::Conflict,
        );
        let root_request = FileListRequest {
            listing: 2,
            path: FilePath::Utf8(".".into()),
            after: None,
        };
        let root_page = decode(owner.call::<rpc::List>(&root_request).await);
        assert!(root_page.complete);
        assert_eq!(root_page.entries.len(), 3);
        assert_eq!(
            root_page
                .entries
                .iter()
                .find(|entry| entry.name == FilePath::UnixBytes(b"external".to_vec()))
                .unwrap()
                .kind,
            FileEntryKind::Symlink
        );
        let name = &root_page
            .entries
            .iter()
            .find(|entry| entry.name == FilePath::UnixBytes(b"readable".to_vec()))
            .unwrap()
            .name;
        let read = FileReadRequest {
            read: 1,
            path: root_request.path.join_name(name).unwrap(),
            max_bytes: 4,
            observed: None,
        };
        let handle = owner.read_file(&read).await;
        assert_eq!(download(&config, 1, handle.clone()).await.unwrap(), b"safe");
        assert!(owner.release(&handle).await);
        // Listing 1 stayed live beside listing 2 until closed.
        assert_eq!(
            owner
                .call::<rpc::CloseListing>(&FileListingId { listing: 1 })
                .await,
            Reply::Ok(serde_json::json!(true))
        );
        assert_eq!(
            owner
                .call::<rpc::CloseListing>(&FileListingId { listing: 2 })
                .await,
            Reply::Ok(serde_json::json!(true))
        );
        rejected(
            owner.call::<rpc::List>(&root_request).await,
            RpcErrorCode::Gone,
        );
        assert_eq!(
            owner
                .call::<rpc::CloseListing>(&FileListingId { listing: 3 })
                .await,
            Reply::Ok(serde_json::json!(false))
        );
        rejected(
            owner
                .call::<rpc::List>(&FileListRequest {
                    listing: 3,
                    path: FilePath::Utf8("folder".into()),
                    after: None,
                })
                .await,
            RpcErrorCode::Gone,
        );
        drop(owner);
        let mut fresh = Peer::open(&config, Some(1), false).await;
        rejected(
            fresh
                .call::<rpc::List>(&FileListRequest {
                    after: Some(1),
                    ..first.clone()
                })
                .await,
            RpcErrorCode::Conflict,
        );
        assert!(decode(fresh.call::<rpc::List>(&first).await).valid());
        stop.send(()).unwrap();
        task.await.unwrap();
        assert!(!config.runtime.socket().exists());
    });
}

#[test]
fn file_path_watch_reports_in_place_writes_replacements_and_unavailable_paths() {
    use rpc::watch::{Path, Request, State};
    run(async {
        let (fixture, config) = config();
        let directory = config.runtime.workspace().join("assets");
        fs::create_dir(&directory).unwrap();
        let image = directory.join("image.png");
        fs::write(&image, b"original").unwrap();
        let outside = fixture.root().join("private.png");
        fs::write(&outside, b"private").unwrap();
        symlink(&outside, directory.join("outside.png")).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(71), false).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut request = Request {
            paths: ["assets/image.png", "assets/outside.png", "../private.png"]
                .into_iter()
                .map(|path| Path {
                    path: FilePath::Utf8(path.into()),
                    max_bytes: 32,
                    after: None,
                })
                .collect(),
        };
        rejected(
            visitor.call::<rpc::WatchPaths>(&request).await,
            RpcErrorCode::Unauthorized,
        );
        let states = |reply: Reply| {
            let Reply::Ok(value) = reply else {
                panic!("path watch failed: {reply:?}");
            };
            rpc::WatchPaths::decode_output(value).unwrap().states
        };
        let initial = states(peer.call::<rpc::WatchPaths>(&request).await);
        assert!(matches!(
            initial.as_slice(),
            [State::Present(_), State::Unavailable, State::Unavailable]
        ));
        for (path, state) in request.paths.iter_mut().zip(&initial) {
            path.after = Some(*state);
        }
        assert_eq!(
            states(peer.call::<rpc::WatchPaths>(&request).await),
            initial
        );
        let original_inode = fs::metadata(&image).unwrap().ino();

        let pending = peer.send::<rpc::WatchPaths>(&request).await;
        tokio::time::sleep(Duration::from_millis(70)).await;
        fs::write(&image, b"in-place").unwrap();
        assert_eq!(fs::metadata(&image).unwrap().ino(), original_inode);
        let (id, reply) = peer.receive().await;
        assert_eq!(id, pending);
        let edited = states(reply);
        assert_ne!(edited[0], initial[0]);
        assert_eq!(&edited[1..], &initial[1..]);

        request.paths[0].after = Some(edited[0]);
        let pending = peer.send::<rpc::WatchPaths>(&request).await;
        let replacement = directory.join("replacement.png");
        fs::write(&replacement, b"replaced").unwrap();
        fs::rename(&replacement, &image).unwrap();
        assert_ne!(fs::metadata(&image).unwrap().ino(), original_inode);
        let (id, reply) = peer.receive().await;
        assert_eq!(id, pending);
        let replaced = states(reply);
        assert_ne!(replaced[0], edited[0]);
        assert_eq!(&replaced[1..], &initial[1..]);

        request.paths[0].after = Some(replaced[0]);
        fs::remove_file(&image).unwrap();
        assert_eq!(
            states(peer.call::<rpc::WatchPaths>(&request).await),
            vec![State::Unavailable; 3]
        );
        request.paths[0].after = Some(State::Unavailable);
        fs::rename(&directory, directory.with_file_name("retired-assets")).unwrap();
        let pending = peer.send::<rpc::WatchPaths>(&request).await;
        assert!(
            timeout(Duration::from_millis(50), peer.receive())
                .await
                .is_err()
        );
        fs::create_dir(&directory).unwrap();
        assert!(
            timeout(Duration::from_millis(150), peer.receive())
                .await
                .is_err()
        );
        fs::write(&image, b"reappeared").unwrap();
        let (id, reply) = peer.receive().await;
        assert_eq!(id, pending);
        assert!(matches!(
            states(reply).as_slice(),
            [State::Present(_), State::Unavailable, State::Unavailable]
        ));
        drop(peer);
        drop(visitor);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn directory_watch_reports_changes_and_retires_with_its_control_listing() {
    use rpc::{FileListPage, FileListRequest, FileListingId};

    fn page(reply: Reply) -> FileListPage {
        let Reply::Ok(value) = reply else {
            panic!("listing failed: {reply:?}");
        };
        rpc::List::decode_output(value).unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let folder = config.runtime.workspace().join("folder");
        fs::create_dir(&folder).unwrap();
        let (stop, task) = start(&config).await;
        let mut visitor = Peer::open(&config, None, false).await;
        let mut peer = Peer::open(&config, Some(65), false).await;
        let mut other = Peer::open(&config, Some(66), false).await;
        let path = FilePath::Utf8("folder".into());
        let request = |listing| FileListRequest {
            listing,
            path: path.clone(),
            after: None,
        };
        let first = FileListingId { listing: 1 };
        assert!(page(peer.call::<rpc::List>(&request(1)).await).complete);
        rejected(
            visitor.call::<rpc::WatchListing>(&first).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            other.call::<rpc::WatchListing>(&first).await,
            RpcErrorCode::Gone,
        );
        assert_eq!(
            peer.call::<rpc::WatchListing>(&first).await,
            Reply::Ok(serde_json::json!({"changed": false}))
        );

        for (index, expected) in [Some("created"), Some("renamed"), None]
            .into_iter()
            .enumerate()
        {
            let current = FileListingId {
                listing: index as u64 + 1,
            };
            let pending = peer.send::<rpc::WatchListing>(&current).await;
            match index {
                0 => fs::write(folder.join("created"), []).unwrap(),
                1 => fs::rename(folder.join("created"), folder.join("renamed")).unwrap(),
                _ => fs::remove_file(folder.join("renamed")).unwrap(),
            }
            let changed = Reply::Ok(serde_json::json!({"changed": true}));
            assert_eq!(peer.receive().await, (pending, changed.clone()));
            assert_eq!(peer.call::<rpc::WatchListing>(&current).await, changed);
            let next = page(peer.call::<rpc::List>(&request(current.listing + 1)).await);
            let names: Vec<_> = next.entries.into_iter().map(|entry| entry.name).collect();
            let expected: Vec<_> = expected
                .into_iter()
                .map(|name| FilePath::UnixBytes(name.as_bytes().to_owned()))
                .collect();
            assert_eq!(names, expected);
        }

        let live = FileListingId { listing: 4 };
        let pending = peer.send::<rpc::WatchListing>(&live).await;
        let mut retirement = None;
        loop {
            let close = peer.send::<rpc::CloseListing>(&live).await;
            let (mut id, mut reply) = peer.receive().await;
            if id == pending {
                assert!(retirement.replace(reply).is_none());
                (id, reply) = peer.receive().await;
            }
            assert_eq!(id, close);
            if matches!(reply, Reply::Error(ref failure) if failure.code == RpcErrorCode::Conflict)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            assert_eq!(reply, Reply::Ok(serde_json::json!(true)));
            break;
        }
        let retired = match retirement {
            Some(reply) => reply,
            None => {
                let (id, reply) = peer.receive().await;
                assert_eq!(id, pending);
                reply
            }
        };
        // A close can supersede the probe while it is waiting for a native
        // worker, or reach the listing lock first during a concurrent probe.
        assert!(
            matches!(retired, Reply::Error(ref failure) if matches!(failure.code, RpcErrorCode::Gone | RpcErrorCode::Conflict)),
            "{retired:?}"
        );
        rejected(
            peer.call::<rpc::WatchListing>(&live).await,
            RpcErrorCode::Gone,
        );

        assert!(page(peer.call::<rpc::List>(&request(5)).await).complete);
        peer.send::<rpc::WatchListing>(&FileListingId { listing: 5 })
            .await;
        drop(peer);
        let mut reattached = Peer::open(&config, Some(65), false).await;
        rejected(
            reattached
                .call::<rpc::WatchListing>(&FileListingId { listing: 5 })
                .await,
            RpcErrorCode::Gone,
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn directory_watch_invalidates_pagination_when_an_ancestor_becomes_a_file() {
    use rpc::{
        FileListRequest, FileListingId,
        search::{Search, SearchMode},
    };
    run(async {
        let (_fixture, config) = config();
        let parent = config.runtime.workspace().join("parent");
        let folder = parent.join("folder");
        fs::create_dir_all(&folder).unwrap();
        for index in 0..=rpc::MAX_DIRECTORY_ENTRIES {
            fs::write(folder.join(format!("entry-{index:04}")), []).unwrap();
        }
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(68), false).await;
        let first = FileListRequest {
            listing: 1,
            path: FilePath::Utf8("parent/folder".into()),
            after: None,
        };
        let page = |reply| {
            let Reply::Ok(value) = reply else {
                panic!("directory listing failed: {reply:?}");
            };
            rpc::List::decode_output(value).unwrap()
        };
        let original = page(peer.call::<rpc::List>(&first).await);
        assert!(!original.complete);
        assert_eq!(page(peer.call::<rpc::List>(&first).await), original);

        fs::rename(&parent, parent.with_file_name("retired-parent")).unwrap();
        fs::write(&parent, b"replacement file").unwrap();
        let watch = FileListingId { listing: 1 };
        let changed = Reply::Ok(serde_json::json!({"changed": true}));
        assert_eq!(peer.call::<rpc::WatchListing>(&watch).await, changed);
        rejected(peer.call::<rpc::List>(&first).await, RpcErrorCode::Gone);
        rejected(
            peer.call::<rpc::List>(&FileListRequest {
                after: Some(original.page),
                ..first.clone()
            })
            .await,
            RpcErrorCode::Gone,
        );
        let refresh = FileListRequest {
            listing: 2,
            ..first
        };
        let read = request(1, "parent/folder/new", 8);
        let search = Search {
            query: "new".into(),
            mode: SearchMode::Path,
            case_sensitive: true,
            max_matches: 4,
            scope: Some(refresh.path.clone()),
            excludes: vec![],
            respect_ignore: true,
            is_regex: false,
            whole_word: false,
            includes: Vec::new(),
        };
        rejected(peer.call::<rpc::List>(&refresh).await, RpcErrorCode::Gone);
        rejected(peer.call::<rpc::Read>(&read).await, RpcErrorCode::Gone);
        rejected(peer.call::<rpc::Search>(&search).await, RpcErrorCode::Gone);

        fs::remove_file(&parent).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("new"), b"new file").unwrap();
        assert_eq!(peer.call::<rpc::WatchListing>(&watch).await, changed);
        // Native Files closes the changed listing before it refreshes.
        assert_eq!(
            peer.call::<rpc::CloseListing>(&watch).await,
            Reply::Ok(serde_json::json!(true))
        );
        let refreshed = page(peer.call::<rpc::List>(&refresh).await);
        assert!(refreshed.complete);
        assert_eq!(refreshed.entries.len(), 1);
        assert_eq!(
            refreshed.entries[0].name,
            FilePath::UnixBytes(b"new".to_vec())
        );
        rejected(
            peer.call::<rpc::WatchListing>(&watch).await,
            RpcErrorCode::Gone,
        );
        let handle = peer.read_file(&read).await;
        assert_eq!(
            download(&config, 68, handle.clone()).await.unwrap(),
            b"new file"
        );
        assert!(peer.release(&handle).await);
        let Reply::Ok(value) = peer.call::<rpc::Search>(&search).await else {
            panic!("search failed after recreating the directory");
        };
        let hits = rpc::Search::decode_output(value).unwrap().matches;
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].path,
            FilePath::UnixBytes(b"parent/folder/new".to_vec())
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn directory_watch_revalidates_symlink_and_root_confinement() {
    use rpc::{FileListRequest, FileListingId};
    run(async {
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        let folder = root.join("folder");
        let external = fixture.root().join("external");
        fs::create_dir(&folder).unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(67), false).await;
        let request = |listing, path: &str| FileListRequest {
            listing,
            path: FilePath::Utf8(path.into()),
            after: None,
        };
        assert!(matches!(
            peer.call::<rpc::List>(&request(1, "folder")).await,
            Reply::Ok(_)
        ));
        fs::rename(&folder, &external).unwrap();
        fs::write(external.join("private"), b"secret").unwrap();
        symlink(&external, &folder).unwrap();
        rejected(
            peer.call::<rpc::WatchListing>(&FileListingId { listing: 1 })
                .await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<rpc::List>(&request(2, "folder")).await,
            RpcErrorCode::Unauthorized,
        );

        assert!(matches!(
            peer.call::<rpc::List>(&request(3, ".")).await,
            Reply::Ok(_)
        ));
        fs::rename(root, fixture.root().join("retired")).unwrap();
        fs::create_dir(root).unwrap();
        fs::write(root.join("replacement"), b"private").unwrap();
        rejected(
            peer.call::<rpc::WatchListing>(&FileListingId { listing: 3 })
                .await,
            RpcErrorCode::Unauthorized,
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn directory_continuation_revalidates_root_directory_and_symlink_authority() {
    run(async {
        use rpc::{FileListRequest, FileListingId};
        let (fixture, config) = config();
        let root = config.runtime.workspace();
        fs::create_dir(root.join("folder")).unwrap();
        for index in 0..200 {
            fs::write(root.join("folder").join(format!("entry-{index:04}")), []).unwrap();
            fs::write(root.join(format!("root-{index:04}")), []).unwrap();
        }
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(1), false).await;
        let first = FileListRequest {
            listing: 1,
            path: FilePath::Utf8("folder".into()),
            after: None,
        };
        let decode = |reply: Reply| {
            let Reply::Ok(value) = reply else {
                panic!("directory rejected: {reply:?}")
            };
            rpc::List::decode_output(value).unwrap()
        };
        let page = decode(peer.call::<rpc::List>(&first).await);
        assert!(!page.complete);
        fs::write(root.join("folder/new"), []).unwrap();
        rejected(
            peer.call::<rpc::List>(&FileListRequest {
                after: Some(page.page),
                ..first.clone()
            })
            .await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            decode(peer.call::<rpc::List>(&first).await),
            page,
            "retry retains its old immutable page"
        );
        let second = FileListRequest {
            listing: 2,
            ..first.clone()
        };
        let page = decode(peer.call::<rpc::List>(&second).await);
        let private = fixture.root().join("private");
        fs::rename(root.join("folder"), &private).unwrap();
        fs::write(private.join("sentinel"), b"private").unwrap();
        symlink(&private, root.join("folder")).unwrap();
        rejected(
            peer.call::<rpc::List>(&FileListRequest {
                after: Some(page.page),
                ..second.clone()
            })
            .await,
            RpcErrorCode::Unauthorized,
        );
        let third = FileListRequest {
            listing: 3,
            path: FilePath::Utf8(".".into()),
            after: None,
        };
        let page = decode(peer.call::<rpc::List>(&third).await);
        assert!(!page.complete);
        fs::rename(root, fixture.root().join("retired")).unwrap();
        fs::create_dir(root).unwrap();
        fs::write(root.join("sentinel"), b"new private state").unwrap();
        rejected(
            peer.call::<rpc::List>(&FileListRequest {
                after: Some(page.page),
                ..third
            })
            .await,
            RpcErrorCode::Unauthorized,
        );
        assert_eq!(
            peer.call::<rpc::CloseListing>(&FileListingId { listing: 3 })
                .await,
            Reply::Ok(serde_json::json!(true))
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_peers_share_revision_bound_text_and_save_through_real_file_rpc() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;
    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("code");
        fs::write(&path, "A界").unwrap();
        let (stop, task) = start(&config).await;
        let mut a = Peer::open(&config, Some(61), false).await;
        let mut b = Peer::open(&config, Some(62), false).await;
        let mut version_only = Peer::open(&config, None, false).await;
        let open = text::Open {
            path: FilePath::Utf8("code".into()),
        };
        rejected(
            version_only.call::<rpc::OpenText>(&open).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            a.call::<rpc::OpenText>(&text::Open {
                path: FilePath::Utf8("../escape".into()),
            })
            .await,
            RpcErrorCode::InvalidRequest,
        );

        let first = ok::<rpc::OpenText>(&mut a, &open).await;
        assert_eq!(ok::<rpc::OpenText>(&mut b, &open).await, first);
        let buffer = text::Buffer {
            buffer: first.buffer,
        };
        rejected(
            version_only.call::<rpc::TextHead>(&buffer).await,
            RpcErrorCode::Unauthorized,
        );
        let request = text::Edit {
            buffer: buffer.buffer,
            edit: TextEdit {
                expected: first.version.clone(),
                start: 4,
                delete_bytes: 0,
                insert: "🙂".into(),
            },
        };
        let mut split = request.clone();
        split.edit.start = 2;
        rejected(
            a.call::<rpc::EditText>(&split).await,
            RpcErrorCode::InvalidRequest,
        );
        let changed = ok::<rpc::EditText>(&mut a, &request).await;
        assert!(changed.dirty);
        assert_eq!(ok::<rpc::TextHead>(&mut b, &buffer).await, changed);
        let second = text::Edit {
            buffer: buffer.buffer,
            edit: TextEdit {
                expected: first.version,
                start: 0,
                delete_bytes: 1,
                insert: "B".into(),
            },
        };
        let changed = ok::<rpc::EditText>(&mut b, &second).await;
        assert_eq!(ok::<rpc::TextHead>(&mut a, &buffer).await, changed);
        let prior = ok::<rpc::CaptureText>(&mut b, &buffer).await;
        fs::write(&path, "disk text").unwrap();
        let conflict = ok::<rpc::RefreshText>(&mut a, &buffer).await;
        let capture = ok::<rpc::CaptureText>(&mut b, &buffer).await;
        assert_eq!(capture.head, conflict);
        assert!(!b.release(&prior.content).await);
        assert!(!a.release(&capture.content).await);
        let bytes = download(&config, 62, capture.content.clone())
            .await
            .unwrap();
        let view = cate_client::verify_text_capture(buffer.buffer, &capture, &bytes).unwrap();
        assert_eq!(view.text, "B界🙂");
        assert_eq!(view.external, Some("disk text"));
        let mut corrupt = bytes;
        corrupt[0] ^= 1;
        assert!(cate_client::verify_text_capture(buffer.buffer, &capture, &corrupt).is_none());
        assert!(b.release(&capture.content).await);

        let resolution = text::Resolve {
            buffer: buffer.buffer,
            expected: conflict.version,
            external: conflict.external.unwrap(),
            resolution: text::Resolution::Keep,
        };
        let kept = ok::<rpc::ResolveText>(&mut a, &resolution).await;
        let prepare = text::PrepareSave {
            create_parents: false,
            overwrite: None,
            destination: None,
            recreate: false,
            buffer: buffer.buffer,
            operation: 1,
            expected: kept.version,
            baseline: kept.baseline,
        };
        let frozen = ok::<rpc::PrepareTextSave>(&mut a, &prepare).await;
        assert_eq!(frozen.status, text::SaveStatus::Pending);
        drop(a);
        let mut a = Peer::open(&config, Some(61), false).await;
        assert_eq!(ok::<rpc::PrepareTextSave>(&mut a, &prepare).await, frozen);
        let save = text::Save {
            buffer: buffer.buffer,
            operation: 1,
        };
        let saved = ok::<rpc::SaveText>(&mut a, &save).await;
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert!(!saved.head.dirty);
        assert_eq!(fs::read_to_string(&path).unwrap(), "B界🙂");
        assert_eq!(
            ok::<rpc::ReconcileTextSave>(&mut b, &save).await.info,
            saved.info
        );
        assert!(
            ok::<rpc::CloseText>(
                &mut b,
                &text::Close {
                    buffer: buffer.buffer,
                    expected: saved.head.version
                }
            )
            .await
        );
        rejected(a.call::<rpc::TextHead>(&buffer).await, RpcErrorCode::Gone);
        assert_ne!(
            ok::<rpc::OpenText>(&mut a, &open).await.buffer,
            buffer.buffer
        );
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn reopening_a_missing_path_recovers_its_draft_without_following_a_replacement_link() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let path = root.join("note");
        let clean_path = root.join("clean");
        fs::write(&path, "base").unwrap();
        fs::write(&clean_path, "clean").unwrap();
        let open = text::Open {
            path: FilePath::Utf8("note".into()),
        };
        let clean = text::Open {
            path: FilePath::Utf8("clean".into()),
        };
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        ok::<rpc::OpenText>(&mut peer, &clean).await;
        let head = ok::<rpc::OpenText>(&mut peer, &open).await;
        let edited = ok::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            },
        )
        .await;
        fs::remove_file(&path).unwrap();
        fs::remove_file(&clean_path).unwrap();
        rejected(peer.call::<rpc::OpenText>(&clean).await, RpcErrorCode::Gone);
        let mut visitor = Peer::open(&config, Some(62), false).await;
        let missing = ok::<rpc::OpenText>(&mut visitor, &open).await;
        assert_eq!(missing.buffer, edited.buffer);
        assert_eq!(missing.version, edited.version);
        assert_eq!(missing.baseline, edited.baseline);
        assert!(missing.dirty && !missing.read_only);
        assert_eq!(missing.disk_observation, text::DiskObservation::Missing);
        assert!(!path.exists());
        drop(visitor);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        symlink("missing-target", &path).unwrap();
        rejected(
            peer.call::<rpc::OpenText>(&open).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read_link(&path).unwrap(), Path::new("missing-target"));
        fs::remove_file(&path).unwrap();
        assert_eq!(ok::<rpc::OpenText>(&mut peer, &open).await, missing);
        let prepare = text::PrepareSave {
            recreate: true,
            create_parents: false,
            destination: None,
            overwrite: None,
            buffer: missing.buffer,
            operation: 1,
            expected: missing.version,
            baseline: missing.baseline,
        };
        let prepared = ok::<rpc::PrepareTextSave>(&mut peer, &prepare).await;
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        let frozen = ok::<rpc::OpenText>(&mut peer, &open).await;
        assert_eq!(frozen.buffer, prepare.buffer);
        assert_eq!(frozen.pending_save, Some(prepared));
        assert!(!path.exists());
        let saved = ok::<rpc::SaveText>(
            &mut peer,
            &text::Save {
                buffer: prepare.buffer,
                operation: prepare.operation,
            },
        )
        .await;
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert_eq!(fs::read(&path).unwrap(), b"base draft");
        assert!(!root.join("missing-target").exists());
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn a_retained_draft_reopens_when_the_disk_file_is_no_longer_utf8() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("note");
        fs::write(&path, "base").unwrap();
        let open = text::Open {
            path: FilePath::Utf8("note".into()),
        };
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        let head = ok::<rpc::OpenText>(&mut peer, &open).await;
        let edited = ok::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            },
        )
        .await;
        assert!(edited.dirty);
        let invalid = b"outside\xff";
        fs::write(&path, invalid).unwrap();
        let mut visitor = Peer::open(&config, Some(62), false).await;
        let recovered = ok::<rpc::OpenText>(&mut visitor, &open).await;
        assert_eq!(recovered.buffer, edited.buffer);
        assert_eq!(recovered.version, edited.version);
        assert_eq!(recovered.baseline, edited.baseline);
        assert!(recovered.dirty && !recovered.read_only);
        assert_eq!(
            recovered.disk_observation,
            text::DiskObservation::Unavailable
        );
        let buffer = text::Buffer {
            buffer: recovered.buffer,
        };
        assert_eq!(ok::<rpc::TextHead>(&mut peer, &buffer).await, recovered);
        drop(visitor);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        assert_eq!(ok::<rpc::OpenText>(&mut peer, &open).await, recovered);
        let capture = ok::<rpc::CaptureText>(&mut peer, &buffer).await;
        let bytes = download(&config, 61, capture.content.clone())
            .await
            .unwrap();
        let view = cate_client::verify_text_capture(buffer.buffer, &capture, &bytes).unwrap();
        assert_eq!(view.text, "base draft");
        assert!(peer.release(&capture.content).await);
        let save = text::PrepareSave {
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
            buffer: buffer.buffer,
            operation: 1,
            expected: recovered.version,
            baseline: recovered.baseline,
        };
        rejected(
            peer.call::<rpc::PrepareTextSave>(&save).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(fs::read(&path).unwrap(), invalid);
        fs::write(&path, "base").unwrap();
        let refreshed = ok::<rpc::RefreshText>(&mut peer, &buffer).await;
        assert!(refreshed.dirty);
        assert_eq!(refreshed.version, save.expected);
        assert_eq!(refreshed.disk_observation, text::DiskObservation::Present);
        let prepared = ok::<rpc::PrepareTextSave>(&mut peer, &save).await;
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        let saved = ok::<rpc::SaveText>(
            &mut peer,
            &text::Save {
                buffer: buffer.buffer,
                operation: 1,
            },
        )
        .await;
        assert!(!saved.head.dirty);
        assert_eq!(fs::read(&path).unwrap(), b"base draft");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn save_as_copies_a_dirty_draft_with_an_unavailable_conflict_source() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let path = root.join("note");
        fs::write(&path, "base").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        let open = text::Open {
            path: FilePath::Utf8("note".into()),
        };
        let head = ok::<rpc::OpenText>(&mut peer, &open).await;
        let buffer = text::Buffer {
            buffer: head.buffer,
        };
        let edited = ok::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            },
        )
        .await;
        fs::write(&path, "another writer").unwrap();
        let conflict = ok::<rpc::RefreshText>(&mut peer, &buffer).await;
        assert!(conflict.external.is_some());
        let invalid = b"outside\xff";
        fs::write(&path, invalid).unwrap();
        let recovered = ok::<rpc::OpenText>(&mut peer, &open).await;
        assert!(recovered.dirty && recovered.external == conflict.external);
        assert_eq!(recovered.version, edited.version);
        assert_eq!(
            recovered.disk_observation,
            text::DiskObservation::Unavailable
        );

        let prepare = text::PrepareSave {
            recreate: true,
            create_parents: false,
            destination: Some(FilePath::Utf8("copy".into())),
            overwrite: None,
            buffer: buffer.buffer,
            operation: 1,
            expected: recovered.version,
            baseline: recovered.baseline,
        };
        let pending = ok::<rpc::PrepareTextSave>(&mut peer, &prepare).await;
        assert_eq!(pending.status, text::SaveStatus::Pending);
        let saved = ok::<rpc::SaveText>(
            &mut peer,
            &text::Save {
                buffer: buffer.buffer,
                operation: prepare.operation,
            },
        )
        .await;
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert!(saved.head.dirty);
        assert_eq!(saved.head.version, prepare.expected);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        assert_eq!(fs::read(root.join("copy")).unwrap(), b"base draft");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn reopening_clean_text_after_an_invalid_utf8_write_retires_its_buffer() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("note");
        fs::write(&path, "base").unwrap();
        let open = text::Open {
            path: FilePath::Utf8("note".into()),
        };
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        let head = ok::<rpc::OpenText>(&mut peer, &open).await;
        let edited = ok::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: head.buffer,
                edit: TextEdit {
                    expected: head.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " saved".into(),
                },
            },
        )
        .await;
        let prepare = text::PrepareSave {
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
            buffer: edited.buffer,
            operation: 1,
            expected: edited.version,
            baseline: edited.baseline,
        };
        let pending = ok::<rpc::PrepareTextSave>(&mut peer, &prepare).await;
        let invalid = b"caf\xe9";
        fs::write(&path, invalid).unwrap();
        let mut visitor = Peer::open(&config, Some(62), false).await;
        let frozen = ok::<rpc::OpenText>(&mut visitor, &open).await;
        assert_eq!(frozen.buffer, prepare.buffer);
        assert_eq!(frozen.pending_save, Some(pending));
        assert!(frozen.dirty && !frozen.read_only);
        assert_eq!(fs::read(&path).unwrap(), invalid);

        fs::write(&path, "base").unwrap();
        let save = text::Save {
            buffer: prepare.buffer,
            operation: prepare.operation,
        };
        let saved = ok::<rpc::SaveText>(&mut peer, &save).await;
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert!(!saved.head.dirty);
        assert_eq!(fs::read(&path).unwrap(), b"base saved");

        fs::write(&path, invalid).unwrap();
        let preview = ok::<rpc::OpenText>(&mut visitor, &open).await;
        assert_ne!(preview.buffer, saved.head.buffer);
        assert!(preview.read_only && !preview.dirty);
        assert_eq!(
            preview.baseline.sha256,
            <[u8; 32]>::from(Sha256::digest(invalid))
        );
        let old = text::Watch {
            buffer: saved.head.buffer,
            after: Some(saved.head),
        };
        rejected(peer.call::<rpc::WatchText>(&old).await, RpcErrorCode::Gone);
        rejected(peer.call::<rpc::SaveText>(&save).await, RpcErrorCode::Gone);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        drop(visitor);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        assert_eq!(ok::<rpc::OpenText>(&mut peer, &open).await, preview);
        rejected(peer.call::<rpc::WatchText>(&old).await, RpcErrorCode::Gone);
        let capture = ok::<rpc::CaptureText>(
            &mut peer,
            &text::Buffer {
                buffer: preview.buffer,
            },
        )
        .await;
        let bytes = download(&config, 61, capture.content.clone())
            .await
            .unwrap();
        let view = cate_client::verify_text_capture(preview.buffer, &capture, &bytes).unwrap();
        assert_eq!(view.text, "caf\u{fffd}");
        assert!(peer.release(&capture.content).await);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn non_utf8_text_opens_read_only_and_preserves_disk_bytes_across_restart() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text;

    async fn verify_refusal(peer: &mut Peer, head: &text::Head) {
        let edit = text::Edit {
            buffer: head.buffer,
            edit: TextEdit {
                expected: head.version.clone(),
                start: 0,
                delete_bytes: 0,
                insert: "write".into(),
            },
        };
        rejected(
            peer.call::<rpc::EditText>(&edit).await,
            RpcErrorCode::Unauthorized,
        );
        let prepare = text::PrepareSave {
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
            buffer: head.buffer,
            operation: 1,
            expected: head.version.clone(),
            baseline: head.baseline,
        };
        rejected(
            peer.call::<rpc::PrepareTextSave>(&prepare).await,
            RpcErrorCode::Unauthorized,
        );
        let save_as = text::PrepareSave {
            recreate: true,
            destination: Some(FilePath::Utf8("copy".into())),
            ..prepare
        };
        rejected(
            peer.call::<rpc::PrepareTextSave>(&save_as).await,
            RpcErrorCode::Unauthorized,
        );
        let save = text::Save {
            buffer: head.buffer,
            operation: 1,
        };
        rejected(
            peer.call::<rpc::SaveText>(&save).await,
            RpcErrorCode::Unauthorized,
        );
        rejected(
            peer.call::<rpc::ReconcileTextSave>(&save).await,
            RpcErrorCode::Unauthorized,
        );
    }

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("latin1");
        let contents = b"caf\xe9\n";
        fs::write(&path, contents).unwrap();
        let open = text::Open {
            path: FilePath::Utf8("latin1".into()),
        };
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        let head = ok::<rpc::OpenText>(&mut peer, &open).await;
        assert!(head.read_only && !head.dirty);
        assert_eq!(
            head.baseline,
            text::DiskVersion {
                bytes: contents.len() as u32,
                sha256: Sha256::digest(contents).into(),
            }
        );
        let request = text::Buffer {
            buffer: head.buffer,
        };
        let capture = ok::<rpc::CaptureText>(&mut peer, &request).await;
        let bytes = download(&config, 61, capture.content.clone())
            .await
            .unwrap();
        let preview = cate_client::verify_text_capture(head.buffer, &capture, &bytes).unwrap();
        assert_eq!(preview.text, "caf\u{fffd}\n");
        assert!(peer.release(&capture.content).await);
        verify_refusal(&mut peer, &head).await;
        assert_eq!(fs::read(&path).unwrap(), contents);
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(61), false).await;
        let restored = ok::<rpc::OpenText>(&mut peer, &open).await;
        assert_eq!(restored, head);
        verify_refusal(&mut peer, &restored).await;
        assert_eq!(fs::read(&path).unwrap(), contents);
        assert!(!config.runtime.workspace().join("copy").exists());

        fs::write(&path, "café\n").unwrap();
        let refreshed = ok::<rpc::RefreshText>(&mut peer, &request).await;
        assert!(refreshed.read_only && !refreshed.dirty);
        assert_eq!(refreshed.buffer, head.buffer);
        verify_refusal(&mut peer, &refreshed).await;
        assert_ne!(refreshed.version, restored.version);
        let stale_close = text::Close {
            buffer: restored.buffer,
            expected: restored.version,
        };
        rejected(
            peer.call::<rpc::CloseText>(&stale_close).await,
            RpcErrorCode::Conflict,
        );
        let current = ok::<rpc::TextHead>(&mut peer, &request).await;
        assert_eq!(current, refreshed);
        assert!(
            ok::<rpc::CloseText>(
                &mut peer,
                &text::Close {
                    buffer: current.buffer,
                    expected: current.version,
                },
            )
            .await
        );
        rejected(
            peer.call::<rpc::TextHead>(&request).await,
            RpcErrorCode::Gone,
        );
        let reopened = ok::<rpc::OpenText>(&mut peer, &open).await;
        assert_ne!(reopened.buffer, head.buffer);
        assert!(!reopened.read_only && !reopened.dirty);
        assert_eq!(fs::read_to_string(&path).unwrap(), "café\n");
        drop(peer);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_editor_session_shares_control_and_bulk_and_recovers_an_explicit_save() {
    use cate_client::{
        DocumentConnectionState, EditorCommand as Command, EditorFailure, EditorIssue, EditorValue,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit};
    use cate_protocol::file_rpc::text;

    /// The submitted `command`'s value; resubmitted while the text owner
    /// is busy (see `Peer::call`).
    async fn result(session: &mut LocalDocumentSession, command: &Command) -> EditorValue {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = session.take_editor_result(cate_desktop::FilesView::new(1)) {
                match result.outcome {
                    Ok(value) => return value,
                    Err(EditorFailure::Remote(error)) if text_owner_busy(&error) => {
                        assert!(Instant::now() < deadline, "text owner remained busy");
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        session
                            .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                            .unwrap();
                        continue;
                    }
                    Err(error) => panic!("editor command failed: {error:?}"),
                }
            }
            if let Ok(progress) = timeout(Duration::from_millis(2), session.step()).await {
                progress.unwrap();
            }
        }
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("code"), "text界").unwrap();
        fs::write(root.join("note"), "preview").unwrap();
        let (stop, task) = start(&config).await;
        let mut session = LocalDocumentSession::new(ClientId::new("editor-session").unwrap());
        let open = Command::Open(text::Open {
            path: FilePath::Utf8("code".into()),
        });
        assert_eq!(
            session.submit_editor(cate_desktop::FilesView::new(1), open.clone()),
            Err(EditorIssue::NotReady)
        );
        let endpoint = config.runtime.socket();
        session.connect(&endpoint, declaration(75)).await.unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        session
            .submit_editor(cate_desktop::FilesView::new(1), open.clone())
            .unwrap();
        let EditorValue::Head(opened) = result(&mut session, &open).await else {
            panic!("expected head")
        };
        let buffer = text::Buffer {
            buffer: opened.buffer,
        };
        let edit = Command::Edit(text::Edit {
            buffer: opened.buffer,
            edit: TextEdit {
                expected: opened.version.clone(),
                start: 7,
                delete_bytes: 0,
                insert: "🙂".into(),
            },
        });
        session
            .submit_editor(cate_desktop::FilesView::new(1), edit.clone())
            .unwrap();
        assert_eq!(
            session.submit_editor(
                cate_desktop::FilesView::new(1),
                Command::Head(buffer.clone())
            ),
            Err(EditorIssue::Busy)
        );
        let EditorValue::Head(edited) = result(&mut session, &edit).await else {
            panic!("expected edit head")
        };
        let capture = Command::Capture(buffer.clone());
        session
            .submit_editor(cate_desktop::FilesView::new(1), capture.clone())
            .unwrap();
        session.read_file(FilePath::Utf8("note".into()), 7).unwrap();
        let EditorValue::Capture(capture) = result(&mut session, &capture).await else {
            panic!("expected capture")
        };
        assert_eq!(capture.head, edited);
        assert_eq!(capture.text, "text界🙂");
        assert_eq!(capture.external, None);
        loop {
            if let Some(preview) = session.take_file_result() {
                assert_eq!(preview.result.unwrap().bytes, b"preview");
                break;
            }
            session.step().await.unwrap();
        }
        let prepare = Command::PrepareSave(text::PrepareSave {
            create_parents: false,
            overwrite: None,
            destination: None,
            recreate: false,
            buffer: buffer.buffer,
            operation: 1,
            expected: edited.version.clone(),
            baseline: edited.baseline,
        });
        session
            .submit_editor(cate_desktop::FilesView::new(1), prepare.clone())
            .unwrap();
        let EditorValue::Prepared(prepared) = result(&mut session, &prepare).await else {
            panic!("expected prepared save")
        };
        assert_eq!(prepared.status, text::SaveStatus::Pending);
        let save = Command::Save(text::Save {
            buffer: buffer.buffer,
            operation: 1,
        });
        session
            .submit_editor(cate_desktop::FilesView::new(1), save.clone())
            .unwrap();
        session.disconnect();
        let unsent = session
            .take_editor_result(cate_desktop::FilesView::new(1))
            .unwrap();
        assert!(matches!(
            unsent.command,
            Command::Save(text::Save { operation: 1, .. })
        ));
        assert!(matches!(unsent.outcome, Err(EditorFailure::NotSent)));
        session.connect(&endpoint, declaration(75)).await.unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        assert_eq!(fs::read_to_string(root.join("code")).unwrap(), "text界");
        session
            .submit_editor(cate_desktop::FilesView::new(1), save.clone())
            .unwrap();
        let EditorValue::Saved(saved) = result(&mut session, &save).await else {
            panic!("expected saved receipt")
        };
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert_eq!(fs::read_to_string(root.join("code")).unwrap(), "text界🙂");
        // A different actor's delayed splice can merge from the original frontier.
        let mut other = Peer::open(&config, Some(76), false).await;
        let merged = ok::<rpc::EditText>(
            &mut other,
            &text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: opened.version,
                    start: 0,
                    delete_bytes: 0,
                    insert: "prefix ".into(),
                },
            },
        )
        .await;
        assert_eq!(merged.buffer, buffer.buffer);
        assert_ne!(merged.version, edited.version);
        assert!(merged.dirty);
        let capture = Command::Capture(buffer);
        session
            .submit_editor(cate_desktop::FilesView::new(1), capture.clone())
            .unwrap();
        let EditorValue::Capture(capture) = result(&mut session, &capture).await else {
            panic!("expected merged capture")
        };
        assert_eq!(capture.head, merged);
        assert_eq!(capture.text, "prefix text界🙂");
        assert_eq!(fs::read_to_string(root.join("code")).unwrap(), "text界🙂");
        assert_eq!(session.core().state(), DocumentConnectionState::Live);
        drop(other);
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_text_watch_observes_peer_edits_conflict_metadata_and_close_without_holding_worker() {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorValue, EditorWatchUpdate};
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit};
    use cate_protocol::file_rpc::text;

    async fn value<M: RpcMethod>(peer: &mut Peer, input: &M::Params) -> M::Output {
        let reply = peer.call::<M>(input).await;
        let Reply::Ok(value) = reply else {
            panic!("text RPC refused: {reply:?}")
        };
        M::decode_output(value).unwrap()
    }

    async fn observed(session: &mut LocalDocumentSession) -> EditorWatchUpdate {
        loop {
            if let Some(update) = session.take_editor_update(cate_desktop::FilesView::new(1)) {
                return update;
            }
            session.step().await.unwrap();
        }
    }

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("shared");
        fs::write(&path, "base").unwrap();
        fs::write(config.runtime.workspace().join("unrelated"), "separate").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(76), false).await;
        let initial = value::<rpc::OpenText>(
            &mut peer,
            &text::Open {
                path: FilePath::Utf8("shared".into()),
            },
        )
        .await;
        let buffer = text::Buffer {
            buffer: initial.buffer,
        };
        let mut version_only = Peer::open(&config, None, false).await;
        rejected(
            version_only
                .call::<rpc::WatchText>(&text::Watch {
                    buffer: buffer.buffer,
                    after: None,
                })
                .await,
            RpcErrorCode::Unauthorized,
        );
        let mut session = LocalDocumentSession::new(ClientId::new("watch-editor").unwrap());
        session
            .connect(&config.runtime.socket(), declaration(77))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        session
            .watch_editor(
                cate_desktop::FilesView::new(1),
                buffer.buffer,
                Some(initial.clone()),
            )
            .unwrap();
        assert!(
            timeout(Duration::from_millis(35), observed(&mut session))
                .await
                .is_err()
        );
        value::<rpc::OpenText>(
            &mut peer,
            &text::Open {
                path: FilePath::Utf8("unrelated".into()),
            },
        )
        .await;
        assert!(
            timeout(Duration::from_millis(35), observed(&mut session))
                .await
                .is_err()
        );
        let changed = value::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: initial.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " local".into(),
                },
            },
        )
        .await;
        assert!(
            matches!(observed(&mut session).await, EditorWatchUpdate::Head(head) if *head == changed)
        );

        fs::write(&path, "external").unwrap();
        let conflict = value::<rpc::RefreshText>(&mut peer, &buffer).await;
        assert_eq!(conflict.version, changed.version);
        assert!(
            matches!(observed(&mut session).await, EditorWatchUpdate::Head(head) if *head == conflict)
        );
        let capture = editor_result(&mut session, |session| {
            session
                .submit_editor(
                    cate_desktop::FilesView::new(1),
                    EditorCommand::Capture(buffer.clone()),
                )
                .unwrap()
        })
        .await;
        let Ok(EditorValue::Capture(capture)) = capture.outcome else {
            panic!("capture failed")
        };
        assert_eq!(capture.text, "base local");
        assert_eq!(capture.external.as_deref(), Some("external"));
        let clean = value::<rpc::ResolveText>(
            &mut peer,
            &text::Resolve {
                buffer: buffer.buffer,
                expected: conflict.version,
                external: conflict.external.unwrap(),
                resolution: text::Resolution::Reload,
            },
        )
        .await;
        assert!(
            matches!(observed(&mut session).await, EditorWatchUpdate::Head(head) if *head == clean)
        );
        assert!(
            value::<rpc::CloseText>(
                &mut peer,
                &text::Close {
                    buffer: buffer.buffer,
                    expected: clean.version
                }
            )
            .await
        );
        assert!(
            matches!(observed(&mut session).await, EditorWatchUpdate::Ended {
            buffer: gone, reason: cate_client::EditorFailure::Remote(error),
        } if gone == buffer.buffer && error.code == RpcErrorCode::Gone)
        );
        assert!(!session.stop_editor_watch(cate_desktop::FilesView::new(1)));
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn runtime_reconciles_disk_changes_and_preserves_editor_text_when_the_file_is_unavailable() {
    use cate_model::TextEdit;
    use cate_protocol::file_rpc::text::{self, DiskObservation, Head, WatchReply};

    async fn value<M: RpcMethod>(peer: &mut Peer, input: &M::Params) -> M::Output {
        let reply = peer.call::<M>(input).await;
        let Reply::Ok(value) = reply else {
            panic!("text RPC refused: {reply:?}")
        };
        M::decode_output(value).unwrap()
    }

    async fn changed(peer: &mut Peer, after: Head) -> Head {
        let request = text::Watch {
            buffer: after.buffer,
            after: Some(after),
        };
        loop {
            match value::<rpc::WatchText>(peer, &request).await {
                WatchReply::Changed(head) => return *head,
                WatchReply::Unchanged => {}
            }
        }
    }

    run(async {
        use std::os::unix::fs::MetadataExt;
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("watched");
        fs::write(&path, "base").unwrap();
        let (stop, task) = start(&config).await;
        let mut peer = Peer::open(&config, Some(78), false).await;
        let base = value::<rpc::OpenText>(
            &mut peer,
            &text::Open {
                path: FilePath::Utf8("watched".into()),
            },
        )
        .await;
        assert_eq!(base.disk_observation, DiskObservation::Present);
        let checkpoint = config.runtime.directory().join("text-buffers.json");
        let inode = fs::metadata(&checkpoint).unwrap().ino();
        let idle = value::<rpc::WatchText>(
            &mut peer,
            &text::Watch {
                buffer: base.buffer,
                after: Some(base.clone()),
            },
        )
        .await;
        assert_eq!(idle, WatchReply::Unchanged);
        assert_eq!(fs::metadata(&checkpoint).unwrap().ino(), inode);

        let staged = path.with_extension("next");
        fs::write(&staged, "external").unwrap();
        fs::rename(staged, &path).unwrap();
        let clean = changed(&mut peer, base).await;
        assert!(!clean.dirty);
        assert_eq!(clean.baseline.bytes, 8);
        let dirty = value::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: clean.buffer,
                edit: TextEdit {
                    expected: clean.version,
                    start: 8,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            },
        )
        .await;
        fs::remove_file(&path).unwrap();
        let missing = changed(&mut peer, dirty.clone()).await;
        assert_eq!(missing.disk_observation, DiskObservation::Missing);
        assert_eq!(missing.version, dirty.version);
        assert_eq!(missing.baseline, dirty.baseline);
        fs::write(&path, [0xff]).unwrap();
        let unavailable = changed(&mut peer, missing).await;
        assert_eq!(unavailable.disk_observation, DiskObservation::Unavailable);
        assert_eq!(unavailable.version, dirty.version);
        fs::write(&path, "other").unwrap();
        let conflict = changed(&mut peer, unavailable).await;
        assert_eq!(conflict.disk_observation, DiskObservation::Present);
        assert_eq!(conflict.version, dirty.version);
        assert!(conflict.dirty);
        let request = text::Buffer {
            buffer: conflict.buffer,
        };
        let capture = loop {
            match peer.call::<rpc::CaptureText>(&request).await {
                Reply::Ok(result) => break rpc::CaptureText::decode_output(result).unwrap(),
                Reply::Error(error) if error.code == RpcErrorCode::Conflict => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                reply => panic!("capture failed: {reply:?}"),
            }
        };
        let bytes = download(&config, 78, capture.content.clone())
            .await
            .unwrap();
        let view = cate_client::verify_text_capture(conflict.buffer, &capture, &bytes).unwrap();
        assert_eq!(view.text, "external draft");
        assert_eq!(view.external, Some("other"));
        assert!(peer.release(&capture.content).await);
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn admitted_desktop_catalog_discovers_and_captures_a_missing_draft_after_restart() {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorValue};
    use cate_desktop::LocalDocumentSession;
    use cate_engine::TextBufferOptions;
    use cate_model::{ClientId, TextEdit};
    use cate_protocol::file_rpc::text::{self, DiskObservation};

    async fn open_runtime(config: &EngineConfig) -> cate_engine::LocalRuntime {
        config
            .start_local_with_text_options(
                Arc::new(PanelDocumentGuard::stateless().unwrap()),
                TextBufferOptions {
                    max_buffers: 24,
                    ..TextBufferOptions::default()
                },
            )
            .await
            .unwrap()
    }

    async fn editor(session: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
        editor_result(session, |session| {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap()
        })
        .await
        .outcome
        .unwrap()
    }

    run(async {
        let (_fixture, config) = config();
        let runtime = open_runtime(&config).await;
        let previous = runtime.endpoint().epoch().clone();
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(79), false).await;
        let mut ids = Vec::new();
        for index in 0..=text::MAX_CATALOG_ENTRIES {
            let name = format!("draft-{index:02}");
            fs::write(config.runtime.workspace().join(&name), "base").unwrap();
            let request = text::Open {
                path: FilePath::Utf8(name),
            };
            loop {
                match peer.call::<rpc::OpenText>(&request).await {
                    Reply::Ok(value) => {
                        ids.push(rpc::OpenText::decode_output(value).unwrap());
                        break;
                    }
                    Reply::Error(error)
                        if error.code == RpcErrorCode::Conflict
                            && error.message == "text owner busy" =>
                    {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    reply => panic!("open refused: {reply:?}"),
                }
            }
        }
        let draft = &ids[0];
        let edit = text::Edit {
            buffer: draft.buffer,
            edit: TextEdit {
                expected: draft.version.clone(),
                start: 4,
                delete_bytes: 0,
                insert: " unsaved".into(),
            },
        };
        let edited = loop {
            match peer.call::<rpc::EditText>(&edit).await {
                Reply::Ok(value) => break rpc::EditText::decode_output(value).unwrap(),
                Reply::Error(error)
                    if error.code == RpcErrorCode::Conflict
                        && error.message == "text owner busy" =>
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                reply => panic!("edit refused: {reply:?}"),
            }
        };
        stop.send(()).unwrap();
        task.await.unwrap();
        let path = config.runtime.workspace().join("draft-00");
        fs::remove_file(&path).unwrap();

        let runtime = open_runtime(&config).await;
        let epoch = runtime.endpoint().epoch().clone();
        assert_ne!(epoch, previous);
        let (stop, task) = serve(runtime);
        let mut peer = Peer::open(&config, Some(79), false).await;
        let stale = text::List {
            epoch: previous,
            after: Some(draft.buffer),
        };
        rejected(
            peer.call::<rpc::ListText>(&stale).await,
            RpcErrorCode::Conflict,
        );
        let mut version_only = Peer::open(&config, None, false).await;
        rejected(
            version_only
                .call::<rpc::ListText>(&text::List {
                    epoch: epoch.clone(),
                    after: None,
                })
                .await,
            RpcErrorCode::Unauthorized,
        );

        let mut session = LocalDocumentSession::new(ClientId::new("draft-catalog").unwrap());
        session
            .connect(&config.runtime.socket(), declaration(80))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        let EditorValue::Catalog(first) = editor(
            &mut session,
            EditorCommand::List(text::List {
                epoch: epoch.clone(),
                after: None,
            }),
        )
        .await
        else {
            panic!("missing first catalog page")
        };
        assert_eq!(first.entries.len(), text::MAX_CATALOG_ENTRIES);
        let EditorValue::Catalog(second) = editor(
            &mut session,
            EditorCommand::List(text::List {
                epoch,
                after: Some(first.next.unwrap()),
            }),
        )
        .await
        else {
            panic!("missing second catalog page")
        };
        assert_eq!(second.entries.len(), 1);
        assert!(second.next.is_none());
        let observed = first
            .entries
            .iter()
            .chain(&second.entries)
            .find(|entry| entry.buffer == draft.buffer)
            .unwrap();
        assert_eq!(observed.path, FilePath::Utf8("draft-00".into()));
        assert!(observed.dirty);
        assert!(matches!(
            observed.disk_observation,
            DiskObservation::Unchecked | DiskObservation::Missing
        ));
        let mut expected: Vec<_> = ids.iter().map(|head| head.buffer).collect();
        expected.sort_unstable();
        assert_eq!(
            first
                .entries
                .iter()
                .chain(&second.entries)
                .map(|entry| entry.buffer)
                .collect::<Vec<_>>(),
            expected
        );

        let EditorValue::Capture(capture) = editor(
            &mut session,
            EditorCommand::Capture(text::Buffer {
                buffer: observed.buffer,
            }),
        )
        .await
        else {
            panic!("missing recovered capture")
        };
        assert_eq!(capture.text, "base unsaved");
        assert_eq!(capture.head.version, edited.version);
        assert!(!path.exists());
        let prepare = text::PrepareSave {
            create_parents: false,
            overwrite: None,
            destination: None,
            recreate: true,
            buffer: capture.head.buffer,
            operation: 1,
            expected: capture.head.version,
            baseline: capture.head.baseline,
        };
        let EditorValue::Prepared(prepared) =
            editor(&mut session, EditorCommand::PrepareSave(prepare.clone())).await
        else {
            panic!("missing recreation reservation");
        };
        assert!(prepared.recreate);
        assert!(!path.exists());
        let mismatched = text::PrepareSave {
            overwrite: None,
            destination: None,
            recreate: false,
            ..prepare
        };
        rejected(
            peer.call::<rpc::PrepareTextSave>(&mismatched).await,
            RpcErrorCode::Conflict,
        );
        let save = text::Save {
            buffer: capture.head.buffer,
            operation: prepared.operation,
        };
        let EditorValue::Saved(saved) =
            editor(&mut session, EditorCommand::Save(save.clone())).await
        else {
            panic!("missing recreation receipt");
        };
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert!(saved.info.recreate);
        assert!(!saved.head.dirty);
        assert_eq!(saved.head.disk_observation, DiskObservation::Present);
        assert_eq!(fs::read_to_string(&path).unwrap(), "base unsaved");
        let EditorValue::Saved(repeated) = editor(&mut session, EditorCommand::Save(save)).await
        else {
            panic!("missing repeated receipt");
        };
        assert_eq!(saved.info, repeated.info);
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_text_inverse_preserves_peer_text_and_redoes_after_runtime_restart() {
    use cate_client::{
        DocumentConnectionState, EditorCommand, EditorFailure, EditorHistoryDirection as Direction,
        EditorHistoryState, EditorResult, EditorValue,
    };
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit, TextInverse};
    use cate_protocol::file_rpc::text;

    async fn connect(session: &mut LocalDocumentSession, config: &EngineConfig, device: u8) {
        session
            .connect(&config.runtime.socket(), declaration(device))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
    }

    async fn editor(session: &mut LocalDocumentSession, command: EditorCommand) -> EditorResult {
        editor_result(session, |session| {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap()
        })
        .await
    }

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("inverse");
        fs::write(&path, "ab").unwrap();
        let (stop, task) = start(&config).await;
        let mut session = LocalDocumentSession::new(ClientId::new("text-inverse").unwrap());
        connect(&mut session, &config, 86).await;
        let EditorValue::Head(opened) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("inverse".into()),
            }),
        )
        .await
        .outcome
        .unwrap() else {
            panic!("missing open head");
        };
        let buffer = text::Buffer {
            buffer: opened.buffer,
        };
        let inserted = editor(
            &mut session,
            EditorCommand::Edit(text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: opened.version,
                    start: 1,
                    delete_bytes: 0,
                    insert: "界🙂".into(),
                },
            }),
        )
        .await;
        let insertion = inserted.confirmed_change().unwrap();
        let EditorValue::Head(inserted) = inserted.outcome.unwrap() else {
            panic!("missing insertion head");
        };
        let mut peer = Peer::open(&config, Some(87), false).await;
        let reply = peer
            .call::<rpc::EditText>(&text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: inserted.version.clone(),
                    start: 4,
                    delete_bytes: 0,
                    insert: "peer".into(),
                },
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("peer edit refused: {reply:?}")
        };
        let peer_head = rpc::EditText::decode_output(value).unwrap();
        let mut request = text::Invert {
            buffer: buffer.buffer,
            inverse: TextInverse {
                expected: inserted.version,
                change: insertion,
            },
        };
        assert!(matches!(
            editor(&mut session, EditorCommand::Invert(request.clone())).await.outcome,
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict
        ));
        request.inverse.expected = peer_head.version.clone();
        rejected(
            peer.call::<rpc::InvertText>(&request).await,
            RpcErrorCode::Conflict,
        );
        assert_eq!(
            session.editor_history(cate_desktop::FilesView::new(1), buffer.buffer),
            EditorHistoryState {
                can_undo: true,
                can_redo: false,
            }
        );
        let undone = editor_result(&mut session, |session| {
            session
                .submit_editor_history(cate_desktop::FilesView::new(1), &peer_head, Direction::Undo)
                .unwrap()
        })
        .await;
        assert!(undone.confirmed_change().is_some());
        let EditorValue::Head(undone) = undone.outcome.unwrap() else {
            panic!("missing undo head");
        };
        let EditorValue::Capture(capture) =
            editor(&mut session, EditorCommand::Capture(buffer.clone()))
                .await
                .outcome
                .unwrap()
        else {
            panic!("missing undo capture");
        };
        assert_eq!(capture.text, "apeerb");
        assert_eq!(
            session.editor_history(cate_desktop::FilesView::new(1), buffer.buffer),
            EditorHistoryState {
                can_undo: false,
                can_redo: true,
            }
        );
        drop(peer);
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();

        let (stop, task) = start(&config).await;
        connect(&mut session, &config, 86).await;
        request.inverse.expected = undone.version.clone();
        assert!(matches!(
            editor(&mut session, EditorCommand::Invert(request.clone())).await.outcome,
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict
        ));
        let redone = editor_result(&mut session, |session| {
            session
                .submit_editor_history(cate_desktop::FilesView::new(1), &undone, Direction::Redo)
                .unwrap()
        })
        .await;
        assert!(redone.confirmed_change().is_some());
        let EditorValue::Capture(capture) =
            editor(&mut session, EditorCommand::Capture(buffer.clone()))
                .await
                .outcome
                .unwrap()
        else {
            panic!("missing redo capture");
        };
        assert_eq!(capture.text, "a界peer🙂b");
        assert_eq!(fs::read_to_string(path).unwrap(), "ab");
        assert_eq!(
            session.editor_history(cate_desktop::FilesView::new(1), buffer.buffer),
            EditorHistoryState {
                can_undo: true,
                can_redo: false,
            }
        );
        connect(&mut session, &config, 87).await;
        assert_eq!(
            session.editor_history(cate_desktop::FilesView::new(1), buffer.buffer),
            EditorHistoryState::default()
        );
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_finds_utf8_draft_matches_and_atomically_replaces_after_peer_edit() {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue};
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit, TextReplace, TextReplaceTarget};
    use cate_protocol::file_rpc::text;

    async fn editor(
        session: &mut LocalDocumentSession,
        command: EditorCommand,
    ) -> Result<EditorValue, EditorFailure> {
        editor_result(session, |session| {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap()
        })
        .await
        .outcome
    }

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("find");
        let original = "α 猫 β 猫\n猫\n猫咪 _猫 猫\u{301}\nÉcole éCOLE PréÉcole Écoles\n";
        fs::write(&path, original).unwrap();
        let (stop, task) = start(&config).await;
        let mut session = LocalDocumentSession::new(ClientId::new("find-replace").unwrap());
        session
            .connect(&config.runtime.socket(), declaration(84))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        let EditorValue::Head(opened) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("find".into()),
            }),
        )
        .await
        .unwrap() else {
            panic!("missing open head");
        };
        let buffer = text::Buffer {
            buffer: opened.buffer,
        };
        let EditorValue::Capture(captured) =
            editor(&mut session, EditorCommand::Capture(buffer.clone()))
                .await
                .unwrap()
        else {
            panic!("missing verified capture");
        };
        let literal_matches = captured.find("猫").collect::<Vec<_>>();
        assert_eq!(&literal_matches[..3], [3..6, 10..13, 14..17]);
        assert_eq!(literal_matches.len(), 6);
        assert!(captured.find("").next().is_none());

        let mut request = text::Replace {
            buffer: buffer.buffer,
            replace: TextReplace {
                expected: captured.head.version,
                query: "猫".into(),
                replacement: "🐾".into(),
                target: TextReplaceTarget::One { start: 10 },
                whole_word: true,
                ignore_case: false,
                regex: false,
            },
        };
        let mut embedded = request.clone();
        embedded.replace.target = TextReplaceTarget::One {
            start: u32::try_from(literal_matches[3].start).unwrap(),
        };
        assert!(matches!(
            editor(&mut session, EditorCommand::Replace(embedded)).await,
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::InvalidRequest
        ));
        let EditorValue::Head(single) =
            editor(&mut session, EditorCommand::Replace(request.clone()))
                .await
                .unwrap()
        else {
            panic!("missing one-match replacement");
        };
        let mut peer = Peer::open(&config, Some(85), false).await;
        let reply = peer
            .call::<rpc::EditText>(&text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: single.version.clone(),
                    start: 0,
                    delete_bytes: 0,
                    insert: "peer ".into(),
                },
            })
            .await;
        let Reply::Ok(value) = reply else {
            panic!("peer edit refused: {reply:?}")
        };
        let peer_head = rpc::EditText::decode_output(value).unwrap();

        request.replace.expected = single.version;
        request.replace.target = TextReplaceTarget::All;
        request.replace.replacement = "犬".into();
        assert!(matches!(
            editor(&mut session, EditorCommand::Replace(request.clone())).await,
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict
        ));
        request.replace.expected = peer_head.version;
        let EditorValue::Head(replaced) =
            editor(&mut session, EditorCommand::Replace(request.clone()))
                .await
                .unwrap()
        else {
            panic!("missing batch replacement");
        };
        request.replace.expected = replaced.version.clone();
        let EditorValue::Head(no_matches) =
            editor(&mut session, EditorCommand::Replace(request.clone()))
                .await
                .unwrap()
        else {
            panic!("missing no-match response");
        };
        assert_eq!(no_matches, replaced);
        request.replace = TextReplace {
            expected: replaced.version,
            query: "École".into(),
            replacement: "École".into(),
            target: TextReplaceTarget::All,
            whole_word: true,
            ignore_case: true,
            regex: false,
        };
        let EditorValue::Head(case_replaced) =
            editor(&mut session, EditorCommand::Replace(request.clone()))
                .await
                .unwrap()
        else {
            panic!("missing case-insensitive replacement");
        };
        assert_ne!(case_replaced.version, request.replace.expected);
        request.replace.expected = case_replaced.version.clone();
        let EditorValue::Head(case_unchanged) =
            editor(&mut session, EditorCommand::Replace(request))
                .await
                .unwrap()
        else {
            panic!("missing case-insensitive no-op response");
        };
        assert_eq!(case_unchanged, case_replaced);
        let EditorValue::Capture(final_capture) =
            editor(&mut session, EditorCommand::Capture(buffer))
                .await
                .unwrap()
        else {
            panic!("missing final capture");
        };
        assert_eq!(
            final_capture.text,
            "peer α 犬 β 🐾\n犬\n猫咪 _猫 猫\u{301}\nÉcole École PréÉcole Écoles\n"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_three_way_merge_uses_recovered_base_and_retains_overlapping_edits() {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue};
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit};
    use cate_protocol::file_rpc::text;

    async fn connect(config: &EngineConfig) -> LocalDocumentSession {
        let mut session = LocalDocumentSession::new(ClientId::new("three-way").unwrap());
        session
            .connect(&config.runtime.socket(), declaration(83))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        session
    }

    async fn editor(
        session: &mut LocalDocumentSession,
        command: EditorCommand,
    ) -> Result<EditorValue, EditorFailure> {
        editor_result(session, |session| {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap()
        })
        .await
        .outcome
    }

    run(async {
        let (_fixture, config) = config();
        let path = config.runtime.workspace().join("merge");
        fs::write(&path, "base\nmiddle\nlast\n").unwrap();
        let (stop, task) = start(&config).await;
        let mut session = connect(&config).await;
        let EditorValue::Head(opened) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("merge".into()),
            }),
        )
        .await
        .unwrap() else {
            panic!("missing open head");
        };
        let buffer = text::Buffer {
            buffer: opened.buffer,
        };
        editor(
            &mut session,
            EditorCommand::Edit(text::Edit {
                buffer: buffer.buffer,
                edit: TextEdit {
                    expected: opened.version,
                    start: 0,
                    delete_bytes: 4,
                    insert: "draft".into(),
                },
            }),
        )
        .await
        .unwrap();
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();

        let disk = "base\nmiddle\ndisk\n";
        fs::write(&path, disk).unwrap();
        let (stop, task) = start(&config).await;
        let mut session = connect(&config).await;
        let EditorValue::Head(conflict) =
            editor(&mut session, EditorCommand::Refresh(buffer.clone()))
                .await
                .unwrap()
        else {
            panic!("missing conflict head");
        };
        let request = text::Resolve {
            buffer: buffer.buffer,
            expected: conflict.version,
            external: conflict.external.unwrap(),
            resolution: text::Resolution::ThreeWayMerge,
        };
        fs::write(&path, "changed since capture").unwrap();
        assert!(matches!(
            editor(&mut session, EditorCommand::Resolve(request.clone())).await,
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict
        ));
        fs::write(&path, disk).unwrap();
        let EditorValue::Head(merged) = editor(&mut session, EditorCommand::Resolve(request))
            .await
            .unwrap()
        else {
            panic!("missing merged head");
        };
        assert!(merged.dirty);
        assert!(merged.external.is_none());
        assert_eq!(merged.baseline, conflict.external.unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), disk);

        let overlapping = "outside\nmiddle\ndisk\n";
        fs::write(&path, overlapping).unwrap();
        let EditorValue::Head(conflict) =
            editor(&mut session, EditorCommand::Refresh(buffer.clone()))
                .await
                .unwrap()
        else {
            panic!("missing overlap head");
        };
        let request = text::Resolve {
            buffer: buffer.buffer,
            expected: conflict.version.clone(),
            external: conflict.external.unwrap(),
            resolution: text::Resolution::ThreeWayMerge,
        };
        assert!(matches!(
            editor(&mut session, EditorCommand::Resolve(request)).await,
            Err(EditorFailure::Remote(error)) if error.code == RpcErrorCode::Conflict
                && error.message == "draft and disk edits overlap"
        ));
        let EditorValue::Capture(capture) = editor(&mut session, EditorCommand::Capture(buffer))
            .await
            .unwrap()
        else {
            panic!("missing verified draft capture");
        };
        assert_eq!(capture.head, conflict);
        assert_eq!(capture.text, "draft\nmiddle\ndisk\n");
        assert_eq!(capture.external.as_deref(), Some(overlapping));
        assert_eq!(fs::read_to_string(&path).unwrap(), overlapping);
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_save_as_creates_a_distinct_buffer_and_keeps_the_source_bound_to_its_path() {
    desktop_save_as_copy("copy", false);
}

#[test]
fn desktop_save_as_explicitly_creates_folders() {
    desktop_save_as_copy("new/notes/copy", true);
}

fn desktop_save_as_copy(destination: &str, create_parents: bool) {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorFailure, EditorValue};
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit};
    use cate_protocol::{RpcError, file_rpc::text};

    async fn editor(session: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap();
            let outcome = loop {
                if let Some(result) = session.take_editor_result(cate_desktop::FilesView::new(1)) {
                    break result.outcome;
                }
                session.step().await.unwrap();
            };
            match outcome {
                Err(EditorFailure::Remote(error)) if owner_busy(&error) => {
                    wait_owner(deadline).await
                }
                outcome => return outcome.unwrap(),
            }
        }
    }

    // A watcher can hold the native worker between commands. Busy is issued
    // before admission, so retrying it cannot replay a change or a save.
    fn owner_busy(error: &RpcError) -> bool {
        error.code == RpcErrorCode::Conflict && error.message == "text owner busy"
    }

    async fn wait_owner(deadline: Instant) {
        assert!(Instant::now() < deadline, "text owner remained busy");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    async fn rejected_observation<M: RpcMethod>(peer: &mut Peer, request: &M::Params) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match peer.call::<M>(request).await {
                Reply::Error(error) if owner_busy(&error) => wait_owner(deadline).await,
                Reply::Error(error) => {
                    assert_eq!(error.code, RpcErrorCode::Conflict);
                    assert_eq!(error.message, "text observation changed");
                    return;
                }
                reply => panic!("expected a rejected text observation, got {reply:?}"),
            }
        }
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        fs::write(root.join("source"), "base").unwrap();
        fs::write(root.join("competitor"), "protected").unwrap();
        let (stop, task) = start(&config).await;
        let mut session = LocalDocumentSession::new(ClientId::new("save-as").unwrap());
        session
            .connect(&config.runtime.socket(), declaration(81))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        let EditorValue::Head(source) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("source".into()),
            }),
        )
        .await
        else {
            panic!("source head unavailable")
        };
        let EditorValue::Head(dirty) = editor(
            &mut session,
            EditorCommand::Edit(text::Edit {
                buffer: source.buffer,
                edit: TextEdit {
                    expected: source.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            }),
        )
        .await
        else {
            panic!("edited head unavailable")
        };
        let prepare = text::PrepareSave {
            create_parents,
            overwrite: None,
            buffer: source.buffer,
            operation: 1,
            expected: dirty.version.clone(),
            baseline: dirty.baseline,
            recreate: true,
            destination: Some(FilePath::Utf8(destination.into())),
        };
        let mut peer = Peer::open(&config, Some(82), false).await;
        rejected_observation::<rpc::PrepareTextSave>(
            &mut peer,
            &text::PrepareSave {
                destination: Some(FilePath::Utf8("competitor".into())),
                ..prepare.clone()
            },
        )
        .await;
        let EditorValue::Prepared(prepared) =
            editor(&mut session, EditorCommand::PrepareSave(prepare.clone())).await
        else {
            panic!("save as not prepared")
        };
        assert_eq!(prepared.destination, prepare.destination);
        assert_eq!(prepared.create_parents, create_parents);
        assert!(!root.join(destination).exists());
        if create_parents {
            assert!(!root.join("new").exists());
            rejected_observation::<rpc::PrepareTextSave>(
                &mut peer,
                &text::PrepareSave {
                    create_parents: false,
                    ..prepare.clone()
                },
            )
            .await;
        }
        rejected_observation::<rpc::PrepareTextSave>(
            &mut peer,
            &text::PrepareSave {
                destination: Some(FilePath::Utf8("ambiguous".into())),
                ..prepare.clone()
            },
        )
        .await;
        let request = text::Save {
            buffer: source.buffer,
            operation: 1,
        };
        let EditorValue::Saved(saved) =
            editor(&mut session, EditorCommand::Save(request.clone())).await
        else {
            panic!("save as result missing")
        };
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert_eq!(saved.info.create_parents, create_parents);
        assert!(saved.head.dirty);
        assert_eq!(saved.head.version, dirty.version);
        assert_eq!(fs::read_to_string(root.join("source")).unwrap(), "base");
        assert_eq!(
            fs::read_to_string(root.join("competitor")).unwrap(),
            "protected"
        );
        let EditorValue::Head(copy) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: saved.info.destination.clone().unwrap(),
            }),
        )
        .await
        else {
            panic!("destination head unavailable")
        };
        assert_ne!(copy.buffer, source.buffer);
        assert!(!copy.dirty);
        assert_eq!(
            fs::read_to_string(root.join(destination)).unwrap(),
            "base draft"
        );
        let EditorValue::Saved(repeated) = editor(&mut session, EditorCommand::Save(request)).await
        else {
            panic!("missing save as repeat")
        };
        assert_eq!(repeated.info, saved.info);
        rejected_observation::<rpc::EditText>(
            &mut peer,
            &text::Edit {
                buffer: copy.buffer,
                edit: TextEdit {
                    expected: dirty.version,
                    start: 0,
                    delete_bytes: 0,
                    insert: "stale ".into(),
                },
            },
        )
        .await;
        if create_parents {
            let raced = text::PrepareSave {
                operation: 2,
                destination: Some(FilePath::Utf8("raced/notes/copy".into())),
                ..prepare
            };
            assert!(matches!(
                editor(&mut session, EditorCommand::PrepareSave(raced)).await,
                EditorValue::Prepared(info) if info.status == text::SaveStatus::Pending
            ));
            fs::create_dir(root.join("raced")).unwrap();
            fs::write(root.join("raced/keep"), "competing directory").unwrap();
            let EditorValue::Saved(raced) = editor(
                &mut session,
                EditorCommand::Save(text::Save {
                    buffer: source.buffer,
                    operation: 2,
                }),
            )
            .await
            else {
                panic!("raced Save As result missing");
            };
            assert_eq!(raced.info.status, text::SaveStatus::NeedsReconcile);
            assert_eq!(
                fs::read_to_string(root.join("raced/keep")).unwrap(),
                "competing directory"
            );
            assert!(!root.join("raced/notes").exists());
            let EditorValue::Saved(reconciled) = editor(
                &mut session,
                EditorCommand::ReconcileSave(text::Save {
                    buffer: source.buffer,
                    operation: 2,
                }),
            )
            .await
            else {
                panic!("raced Save As reconciliation missing");
            };
            assert_eq!(reconciled.info.status, text::SaveStatus::Abandoned);
            assert!(fs::read_dir(root).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".cate-save-")
            }));
        }
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}

#[test]
fn desktop_confirmed_save_as_overwrite_requires_fresh_preview_and_respects_hard_link_owners() {
    use cate_client::{DocumentConnectionState, EditorCommand, EditorValue};
    use cate_desktop::LocalDocumentSession;
    use cate_model::{ClientId, TextEdit};
    use cate_protocol::file_rpc::text;

    async fn editor(session: &mut LocalDocumentSession, command: EditorCommand) -> EditorValue {
        editor_result(session, |session| {
            session
                .submit_editor(cate_desktop::FilesView::new(1), command.clone())
                .unwrap()
        })
        .await
        .outcome
        .unwrap()
    }

    async fn preview(session: &mut LocalDocumentSession) -> (String, text::DiskVersion) {
        session
            .read_file(FilePath::Utf8("target".into()), 64)
            .unwrap();
        loop {
            if let Some(result) = session.take_file_result() {
                let file = result.result.unwrap();
                let bytes = file.bytes.len() as u32;
                return (
                    String::from_utf8(file.bytes).unwrap(),
                    text::DiskVersion {
                        bytes,
                        sha256: file.sha256,
                    },
                );
            }
            session.step().await.unwrap();
        }
    }

    run(async {
        let (_fixture, config) = config();
        let root = config.runtime.workspace();
        let destination = root.join("target");
        fs::write(root.join("source"), "base").unwrap();
        fs::write(&destination, "observed").unwrap();
        fs::hard_link(&destination, root.join("alias")).unwrap();
        let (stop, task) = start(&config).await;
        let mut session = LocalDocumentSession::new(ClientId::new("overwrite-editor").unwrap());
        session
            .connect(&config.runtime.socket(), declaration(83))
            .await
            .unwrap();
        while session.core().state() != DocumentConnectionState::Live {
            session.step().await.unwrap();
        }
        let EditorValue::Head(source) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("source".into()),
            }),
        )
        .await
        else {
            panic!("source head unavailable")
        };
        let EditorValue::Head(dirty) = editor(
            &mut session,
            EditorCommand::Edit(text::Edit {
                buffer: source.buffer,
                edit: TextEdit {
                    expected: source.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            }),
        )
        .await
        else {
            panic!("edited head unavailable")
        };
        let (initial, seen) = preview(&mut session).await;
        assert_eq!(initial, "observed");
        let prepare = text::PrepareSave {
            create_parents: false,
            buffer: source.buffer,
            operation: 1,
            expected: dirty.version,
            baseline: dirty.baseline,
            recreate: false,
            destination: Some(FilePath::Utf8("target".into())),
            overwrite: Some(seen),
        };
        let EditorValue::Head(alias) = editor(
            &mut session,
            EditorCommand::Open(text::Open {
                path: FilePath::Utf8("alias".into()),
            }),
        )
        .await
        else {
            panic!("alias head unavailable")
        };
        let mut peer = Peer::open(&config, Some(84), false).await;
        rejected(
            peer.call::<rpc::PrepareTextSave>(&prepare).await,
            RpcErrorCode::Conflict,
        );
        assert!(matches!(
            editor(
                &mut session,
                EditorCommand::Close(text::Close {
                    buffer: alias.buffer,
                    expected: alias.version,
                })
            )
            .await,
            EditorValue::Closed
        ));
        let EditorValue::Prepared(reserved) =
            editor(&mut session, EditorCommand::PrepareSave(prepare.clone())).await
        else {
            panic!("overwrite not reserved")
        };
        assert_eq!(reserved.overwrite, Some(seen));
        rejected(
            peer.call::<rpc::OpenText>(&text::Open {
                path: FilePath::Utf8("alias".into()),
            })
            .await,
            RpcErrorCode::Conflict,
        );
        fs::write(&destination, "changed by peer").unwrap();
        let save = text::Save {
            buffer: source.buffer,
            operation: 1,
        };
        let EditorValue::Saved(refused) =
            editor(&mut session, EditorCommand::Save(save.clone())).await
        else {
            panic!("missing stale overwrite result")
        };
        assert_eq!(refused.info.status, text::SaveStatus::NeedsReconcile);
        assert_eq!(fs::read_to_string(&destination).unwrap(), "changed by peer");
        let EditorValue::Saved(reconciled) =
            editor(&mut session, EditorCommand::ReconcileSave(save)).await
        else {
            panic!("missing reconciliation result")
        };
        assert_eq!(reconciled.info.status, text::SaveStatus::Abandoned);
        let stale = text::PrepareSave {
            operation: 2,
            ..prepare
        };
        rejected(
            peer.call::<rpc::PrepareTextSave>(&stale).await,
            RpcErrorCode::Conflict,
        );
        let (latest, confirmed) = preview(&mut session).await;
        assert_eq!(latest, "changed by peer");
        let ready = text::PrepareSave {
            overwrite: Some(confirmed),
            ..stale
        };
        assert!(matches!(
            editor(&mut session, EditorCommand::PrepareSave(ready)).await,
            EditorValue::Prepared(_)
        ));
        let EditorValue::Saved(saved) = editor(
            &mut session,
            EditorCommand::Save(text::Save {
                buffer: source.buffer,
                operation: 2,
            }),
        )
        .await
        else {
            panic!("missing confirmed overwrite result")
        };
        assert_eq!(saved.info.status, text::SaveStatus::Saved);
        assert_eq!(saved.info.overwrite, Some(confirmed));
        assert!(saved.head.dirty);
        assert_eq!(fs::read_to_string(&destination).unwrap(), "base draft");
        assert_eq!(
            fs::read_to_string(root.join("alias")).unwrap(),
            "changed by peer"
        );
        assert_eq!(fs::read_to_string(root.join("source")).unwrap(), "base");
        session.disconnect();
        stop.send(()).unwrap();
        task.await.unwrap();
    });
}
