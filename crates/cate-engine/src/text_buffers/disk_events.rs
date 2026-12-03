use super::{Registry, Result, TextBufferError, TextBufferId, TextBuffers};
use std::{
    collections::BTreeSet,
    future::Future,
    io, mem,
    path::{Component, PathBuf},
    sync::{Mutex, atomic::Ordering},
    time::Duration,
};
use tokio::sync::Notify;

const MAX_PENDING_PATHS: usize = 128;
const CHECK_SPACING: Duration = Duration::from_millis(25);

#[derive(Default)]
struct DirtyPaths {
    paths: BTreeSet<PathBuf>,
    all: bool,
}

impl DirtyPaths {
    fn add(&mut self, path: Option<PathBuf>) {
        if self.all {
            return;
        }
        if let Some(path) = path
            && (self.paths.len() < MAX_PENDING_PATHS || self.paths.contains(&path))
        {
            self.paths.insert(path);
            return;
        }
        self.paths.clear();
        self.all = true;
    }

    fn targets(self, state: &Registry) -> Vec<TextBufferId> {
        if state.blocked {
            return Vec::new();
        }
        state
            .entries
            .iter()
            .filter(|(_, entry)| {
                self.all || entry.path.ancestors().any(|path| self.paths.contains(path))
            })
            .map(|(&id, _)| id)
            .collect()
    }
}

#[derive(Default)]
pub(super) struct DiskEvents {
    pending: Mutex<DirtyPaths>,
    wake: Notify,
}

impl DiskEvents {
    fn record(&self, path: Option<PathBuf>) {
        if let Ok(mut pending) = self.pending.lock() {
            let idle = !pending.all && pending.paths.is_empty();
            pending.add(path);
            if idle {
                self.wake.notify_one();
            }
        }
    }

    fn take(&self) -> DirtyPaths {
        self.pending
            .lock()
            .map(|mut pending| mem::take(&mut *pending))
            .unwrap_or_default()
    }
}

impl TextBuffers {
    /// Retained canonical relative parents currently needed by the native watcher.
    /// An empty path identifies the workspace root.
    pub(crate) fn disk_watch_parents(&self) -> tokio::sync::watch::Receiver<BTreeSet<PathBuf>> {
        self.0.disk_parents.clone()
    }

    /// A workspace-relative native event path, or the empty path for its root.
    /// Hints choose a retained buffer. Only the existing confined reader opens it.
    pub(crate) fn invalidate_disk(&self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            self.invalidate_all_disk();
        } else if path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        {
            self.record_disk_event(Some(path));
        }
    }

    pub(crate) fn invalidate_all_disk(&self) {
        self.record_disk_event(None);
    }

    fn record_disk_event(&self, path: Option<PathBuf>) {
        // The first parent watch may reconcile before open publishes activity.
        if !self.0.closed.load(Ordering::Acquire) && !self.0.disk_parents.borrow().is_empty() {
            self.0.disk_events.record(path);
        }
    }

    pub(crate) async fn drive_disk(&self) {
        tokio::select! {
            () = self.poll_disk() => (),
            () = self.drive_disk_events() => (),
        }
    }

    async fn drive_disk_events(&self) {
        loop {
            self.0.disk_events.wake.notified().await;
            let Ok(targets) = self
                .try_disk_event_check(|| {
                    self.work(|inner, state| Ok(inner.disk_events.take().targets(state)))
                })
                .await
            else {
                if self.0.closed.load(Ordering::Acquire) {
                    return;
                }
                // The periodic driver covers a paused owner.
                self.0.disk_events.take();
                continue;
            };
            for id in targets {
                let _ = self.try_disk_event_check(|| self.check_disk(id)).await;
            }
        }
    }

    async fn try_disk_event_check<T, Check>(&self, mut check: impl FnMut() -> Check) -> Result<T>
    where
        Check: Future<Output = Result<T>>,
    {
        let mut retry_capture = true;
        loop {
            tokio::time::sleep(CHECK_SPACING).await;
            match check().await {
                Err(TextBufferError::Busy) => continue,
                Err(TextBufferError::Io(
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock,
                )) if retry_capture => {
                    // A transient capture failure can consume the only hint.
                    // Retry once here and leave continuing churn to the poll.
                    retry_capture = false;
                }
                outcome => return outcome,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineConfig, TextBufferOptions, text_buffers::TextBufferOwner};
    use cate_foundation::ConfinedDirectory;
    use cate_model::{TextActorId, TextEdit, TextInverse};
    use cate_protocol::file_rpc::text::{DiskObservation, Head};
    use cate_test_support::TestRun;
    use std::{collections::BTreeMap, fs, path::Path, sync::Arc};
    use tokio::{
        sync::{oneshot, watch},
        time::timeout,
    };

    #[test]
    fn duplicates_share_capacity_and_overflow_requests_a_rescan() {
        let mut dirty = DirtyPaths::default();
        for index in 0..MAX_PENDING_PATHS {
            dirty.add(Some(format!("path-{index}").into()));
        }
        dirty.add(Some("path-0".into()));
        assert_eq!(dirty.paths.len(), MAX_PENDING_PATHS);
        assert!(!dirty.all);
        dirty.add(Some("one-more".into()));
        assert!(dirty.paths.is_empty());
        assert!(dirty.all);
        dirty.add(Some("after-overflow".into()));
        assert!(dirty.paths.is_empty());
    }

    async fn observe(
        heads: &mut watch::Receiver<BTreeMap<TextBufferId, Head>>,
        id: TextBufferId,
        predicate: impl Fn(&Head) -> bool,
    ) {
        timeout(Duration::from_secs(5), async {
            loop {
                if heads.borrow_and_update().get(&id).is_some_and(&predicate) {
                    return;
                }
                heads.changed().await.unwrap();
            }
        })
        .await
        .expect("event-driven text reconciliation");
    }

    #[tokio::test]
    async fn event_reconciliation_retries_one_interrupted_capture() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let path = root.join("file");
        fs::write(&path, "original").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let owner =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let files = owner.handle();
        let id = files
            .open_snapshot("file".into())
            .await
            .unwrap()
            .text
            .buffer;
        fs::write(&path, "replacement").unwrap();

        // Simulate a path change detected during the first confined read.
        // The second attempt must reconcile without another event or poll.
        let mut attempts = 0;
        files
            .try_disk_event_check(|| {
                attempts += 1;
                let interrupted = attempts == 1;
                let files = &files;
                async move {
                    if interrupted {
                        Err(TextBufferError::Io(io::ErrorKind::Interrupted))
                    } else {
                        files.check_disk(id).await
                    }
                }
            })
            .await
            .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(files.snapshot(id).await.unwrap().text.text, "replacement");

        let mut attempts = 0;
        let result = timeout(
            Duration::from_secs(5),
            files.try_disk_event_check(|| {
                attempts += 1;
                std::future::ready(Err::<(), _>(TextBufferError::Io(
                    io::ErrorKind::Interrupted,
                )))
            }),
        )
        .await
        .expect("capture retries are bounded");
        assert!(matches!(
            result,
            Err(TextBufferError::Io(io::ErrorKind::Interrupted))
        ));
        assert_eq!(attempts, 2);
    }

    #[tokio::test]
    async fn disk_recheck_adopts_unchanged_external_text_after_the_draft_is_undone() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let path = root.join("file");
        fs::write(&path, "base").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let owner =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let files = owner.handle();
        let original = files.open_snapshot("file".into()).await.unwrap();
        let id = original.text.buffer;
        let actor = TextActorId::new([7; 16]).unwrap();
        let draft = files
            .edit_connected(
                id,
                actor,
                TextEdit {
                    expected: original.text.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            )
            .await
            .unwrap();
        fs::write(&path, "external").unwrap();
        let conflict = files.refresh(id).await.unwrap();
        assert_eq!(conflict.text.version, draft.text.version);
        assert_eq!(conflict.external.as_deref(), Some("external"));
        let [change] = draft.text.version.heads.as_slice() else {
            panic!("expected a single insertion head");
        };
        let undone = files
            .invert_connected(
                id,
                actor,
                TextInverse {
                    expected: conflict.text.version,
                    change: *change,
                },
            )
            .await
            .unwrap();
        assert_eq!(undone.text.text, "base");
        assert!(!undone.dirty);

        let mut heads = files.heads();
        let worker = files.clone();
        let driver = tokio::spawn(async move { worker.drive_disk_events().await });
        files.invalidate_all_disk();
        observe(&mut heads, id, |head| head.external.is_none()).await;
        let adopted = files
            .try_disk_event_check(|| files.snapshot(id))
            .await
            .unwrap();
        assert_eq!(adopted.text.text, "external");
        assert_eq!(adopted.disk_observation, DiskObservation::Present);
        assert!(!adopted.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), "external");
        driver.abort();
        assert!(driver.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn installing_a_native_parent_watch_reconciles_writes_since_open() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir_all(root.join("dir")).unwrap();
        fs::write(root.join("dir/clean"), "original").unwrap();
        fs::write(root.join("dir/dirty"), "original").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = crate::workspace::FileOwner::open(endpoint, TextBufferOptions::default())
            .await
            .unwrap();
        let files = owner.text_buffers();
        let clean = files
            .open_snapshot("dir/clean".into())
            .await
            .unwrap()
            .wire_head();
        let dirty = files
            .open_snapshot("dir/dirty".into())
            .await
            .unwrap()
            .wire_head();
        let edited = files
            .edit_connected(
                dirty.buffer,
                TextActorId::new([7; 16]).unwrap(),
                TextEdit {
                    expected: dirty.version,
                    start: 8,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            )
            .await
            .unwrap()
            .wire_head();
        fs::write(root.join("dir/replacement"), "on disk").unwrap();
        fs::rename(root.join("dir/replacement"), root.join("dir/clean")).unwrap();
        fs::write(root.join("dir/dirty"), "outside edit").unwrap();

        let mut heads = files.heads();
        let worker = files.clone();
        let reconcile = tokio::spawn(async move { worker.drive_disk_events().await });
        let watch = tokio::spawn(async move { owner.drive_disk_watches().await });
        observe(&mut heads, clean.buffer, |head| {
            head.version != clean.version
        })
        .await;
        observe(&mut heads, dirty.buffer, |head| head.external.is_some()).await;
        let adopted = files
            .try_disk_event_check(|| files.snapshot(clean.buffer))
            .await
            .unwrap();
        assert_eq!(adopted.text.text, "on disk");
        assert!(!adopted.dirty);
        let conflict = files
            .try_disk_event_check(|| files.snapshot(dirty.buffer))
            .await
            .unwrap();
        assert_eq!(conflict.text.version, edited.version);
        assert_eq!(conflict.text.text, "original draft");
        assert_eq!(conflict.external.as_deref(), Some("outside edit"));
        watch.abort();
        reconcile.abort();
        assert!(watch.await.unwrap_err().is_cancelled());
        assert!(reconcile.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn first_parent_hint_survives_open_before_activity_publication() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir_all(root.join("dir")).unwrap();
        let path = root.join("dir/file");
        fs::write(&path, "original").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let owner =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let files = owner.handle();
        let mut parents = files.disk_watch_parents();
        let mut heads = files.heads();
        let gated_heads = heads.clone();
        let (locked, wait_locked) = oneshot::channel();
        let (release, wait_release) = oneshot::channel();
        // Pause head publication after parents become visible to the watcher.
        let gate = tokio::task::spawn_blocking(move || {
            let head_guard = gated_heads.borrow();
            locked.send(()).unwrap();
            let _ = wait_release.blocking_recv();
            drop(head_guard);
        });
        wait_locked.await.unwrap();
        let opener = files.clone();
        let open = tokio::spawn(async move {
            opener
                .open("dir/file".into(), TextActorId::new([7; 16]).unwrap())
                .await
        });
        timeout(Duration::from_secs(5), parents.changed())
            .await
            .expect("open published parent interests")
            .unwrap();
        assert_eq!(*parents.borrow(), BTreeSet::from([PathBuf::from("dir")]));
        assert_eq!(*files.activity().borrow(), 0);
        fs::write(&path, "external edit").unwrap();
        files.invalidate_disk("dir".into());
        release.send(()).unwrap();
        gate.await.unwrap();
        let original = open.await.unwrap().unwrap().snapshot().unwrap();
        assert_eq!(original.text, "original");

        let worker = files.clone();
        let driver = tokio::spawn(async move { worker.drive_disk_events().await });
        observe(&mut heads, original.buffer, |head| {
            head.version != original.version
        })
        .await;
        let other_actor = TextActorId::new([8; 16]).unwrap();
        let other = files
            .try_disk_event_check(|| files.join(original.buffer, other_actor))
            .await
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(other.text, "external edit");
        assert_eq!(fs::read_to_string(path).unwrap(), other.text);
        driver.abort();
        assert!(driver.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn native_watch_recovers_a_replaced_parent_without_waiting_for_polling() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        let parent = root.join("dir");
        fs::create_dir_all(&parent).unwrap();
        fs::write(parent.join("clean"), "original").unwrap();
        fs::write(parent.join("dirty"), "original").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = crate::workspace::FileOwner::open(endpoint, TextBufferOptions::default())
            .await
            .unwrap();
        let files = owner.text_buffers();
        let clean = files
            .open_snapshot("dir/clean".into())
            .await
            .unwrap()
            .wire_head();
        let dirty = files
            .open_snapshot("dir/dirty".into())
            .await
            .unwrap()
            .wire_head();
        let edited = files
            .edit_connected(
                dirty.buffer,
                TextActorId::new([7; 16]).unwrap(),
                TextEdit {
                    expected: dirty.version,
                    start: 8,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            )
            .await
            .unwrap()
            .wire_head();
        let mut heads = files.heads();
        let worker = files.clone();
        // Use only native event reconciliation. The rotating per-buffer poll
        // cannot satisfy these observations or mask a lost registration.
        let reconcile = tokio::spawn(async move { worker.drive_disk_events().await });
        let watch = tokio::spawn(async move { owner.drive_disk_watches().await });
        let ready = "watch ready";
        fs::write(parent.join("clean"), ready).unwrap();
        observe(&mut heads, clean.buffer, |head| {
            head.bytes == ready.len() as u32
        })
        .await;

        // Keep the old inode alive, with the watched name missing, before
        // installing a distinct parent and putting both files back.
        timeout(Duration::from_secs(4), async {
            fs::rename(&parent, root.join("retired")).unwrap();
            observe(&mut heads, clean.buffer, |head| {
                head.disk_observation == DiskObservation::Missing
            })
            .await;
            observe(&mut heads, dirty.buffer, |head| {
                head.disk_observation == DiskObservation::Missing
            })
            .await;
            fs::create_dir(&parent).unwrap();
            let restored = "replacement content";
            let external = "replacement outside edit";
            fs::write(parent.join("clean"), restored).unwrap();
            fs::write(parent.join("dirty"), external).unwrap();
            observe(&mut heads, clean.buffer, |head| {
                head.disk_observation == DiskObservation::Present
                    && head.bytes == restored.len() as u32
            })
            .await;
            observe(&mut heads, dirty.buffer, |head| {
                head.external
                    .as_ref()
                    .is_some_and(|version| version.bytes == external.len() as u32)
            })
            .await;

            let changed = "byte update after watch recovery";
            fs::write(parent.join("clean"), changed).unwrap();
            observe(&mut heads, clean.buffer, |head| {
                head.bytes == changed.len() as u32
            })
            .await;
            let adopted = files
                .try_disk_event_check(|| files.snapshot(clean.buffer))
                .await
                .unwrap();
            assert_eq!(adopted.text.text, changed);
            assert!(!adopted.dirty);
            let conflict = files
                .try_disk_event_check(|| files.snapshot(dirty.buffer))
                .await
                .unwrap();
            assert_eq!(conflict.text.version, edited.version);
            assert_eq!(conflict.text.text, "original draft");
            assert_eq!(conflict.external.as_deref(), Some(external));
        })
        .await
        .expect("native parent watch recovery before registration retry");
        watch.abort();
        reconcile.abort();
        assert!(watch.await.unwrap_err().is_cancelled());
        assert!(reconcile.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn disk_hints_reconcile_atomic_replacement_and_rescan_preserves_dirty_conflicts() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir_all(root.join("dir")).unwrap();
        fs::write(root.join("dir/a"), "old").unwrap();
        fs::write(root.join("b"), "base").unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let owner =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let files = owner.handle();
        let mut parents = files.disk_watch_parents();
        assert!(parents.borrow_and_update().is_empty());
        let a = files
            .open_snapshot("dir/a".into())
            .await
            .unwrap()
            .wire_head();
        assert_eq!(*parents.borrow_and_update(), BTreeSet::from(["dir".into()]));
        let b = files.open_snapshot("b".into()).await.unwrap().wire_head();
        assert_eq!(
            *parents.borrow_and_update(),
            BTreeSet::from([PathBuf::new(), "dir".into()])
        );
        let edited = files
            .edit_connected(
                b.buffer,
                TextActorId::new([7; 16]).unwrap(),
                TextEdit {
                    expected: b.version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                },
            )
            .await
            .unwrap()
            .wire_head();
        fs::write(root.join("dir/replacement"), "a new version").unwrap();
        fs::rename(root.join("dir/replacement"), root.join("dir/a")).unwrap();
        fs::write(root.join("b"), "external").unwrap();
        files.invalidate_disk("dir".into());
        files.invalidate_disk("dir".into());
        files.invalidate_disk("dir/unrelated".into());
        files.invalidate_disk(root.join("b"));
        files.invalidate_disk("../b".into());
        let mut heads = files.heads();
        // Drive event hints alone so periodic fallback cannot satisfy the test.
        let worker = files.clone();
        let driver = tokio::spawn(async move { worker.drive_disk_events().await });
        observe(&mut heads, a.buffer, |head| head.version != a.version).await;
        assert_eq!(heads.borrow().get(&b.buffer), Some(&edited));
        let adopted = files
            .try_disk_event_check(|| files.snapshot(a.buffer))
            .await
            .unwrap();
        assert_eq!(adopted.text.text, "a new version");

        files.invalidate_all_disk();
        observe(&mut heads, b.buffer, |head| head.external.is_some()).await;
        let conflict = files
            .try_disk_event_check(|| files.snapshot(b.buffer))
            .await
            .unwrap();
        assert_eq!(conflict.text.text, "base draft");
        assert_eq!(conflict.external.as_deref(), Some("external"));

        fs::remove_file(root.join("dir/a")).unwrap();
        files.invalidate_disk("dir/a".into());
        observe(&mut heads, a.buffer, |head| {
            head.disk_observation == DiskObservation::Missing
        })
        .await;
        driver.abort();
        assert!(driver.await.unwrap_err().is_cancelled());
        let current = files
            .try_disk_event_check(|| files.snapshot(a.buffer))
            .await
            .unwrap();
        files.close(a.buffer, current.text.version).await.unwrap();
        assert_eq!(*parents.borrow(), BTreeSet::from([PathBuf::new()]));
    }
}
