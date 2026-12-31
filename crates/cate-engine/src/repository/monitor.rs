use super::{RepositoryRead, error, status, user_git::HostedGit, worktrees};
use crate::TrustHandle;
use cate_foundation::{ConfinedDirectory, sha256_hex};
use cate_model::EpochId;
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::{
        CheckoutsState, RepositoryRevision, RepositoryStatus, RepositoryWatch,
        RepositoryWatchResult, WorktreeRepositorySelection, WorktreeWatchCursor,
        WorktreeWatchRequest, WorktreeWatchResult,
    },
    trust_rpc::{TrustCursor, TrustHealth, TrustSnapshot},
};
use std::{
    path::Path,
    sync::{
        Arc, Mutex as RegistryMutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, sleep_until},
};

mod events;
#[cfg(test)]
mod phase2_status_monitor;

const EVENT_REFRESH_INTERVAL: Duration = Duration::from_millis(75);
const REFRESH_INTERVAL: Duration = Duration::from_millis(350);
/// While the watcher reports every change of a checkout, a change is what has
/// it read again; this only catches what lies outside what is watched.
const WATCHED_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const WATCH_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const MAX_ACTIVE_WORKTREE_MONITORS: usize = 8;

/// A runtime-owned monitor for its current checkout. No task scans while idle.
pub(crate) struct RepositoryMonitor {
    epoch: EpochId,
    cache: Mutex<Cache>,
    invalidation: watch::Sender<u64>,
    refresh_interval: Duration,
    worktrees: RegistryMutex<Vec<(WorktreeRepositorySelection, Weak<RepositoryMonitor>)>>,
    /// Their login shell names the Git whose status this follows.
    sessions: Option<crate::TerminalSessions>,
    /// None until they were read once.
    pub(super) checkouts: watch::Sender<Option<CheckoutsState>>,
}

impl RepositoryMonitor {
    pub(crate) fn new(epoch: EpochId) -> Self {
        Self {
            epoch,
            cache: Mutex::new(Cache::default()),
            invalidation: watch::Sender::new(0),
            refresh_interval: REFRESH_INTERVAL,
            worktrees: RegistryMutex::default(),
            sessions: None,
            checkouts: watch::Sender::default(),
        }
    }

    pub(crate) fn with_sessions(mut self, sessions: Option<crate::TerminalSessions>) -> Self {
        self.sessions = sessions;
        self
    }

    pub(super) async fn watch(
        &self,
        trust: &TrustHandle,
        request: RepositoryWatch,
    ) -> Result<RepositoryWatchResult, RpcError> {
        let interruption = status::Interruption::default();
        let deadline = Instant::now() + POLL_INTERVAL;
        let mut invalidation = self.invalidation.subscribe();
        loop {
            let checked = self.sample(trust, &interruption, None).await?;
            let published = checked.observed.as_ref().map_err(Clone::clone)?;
            if request.after.as_ref() != Some(&published.revision) {
                return Ok(RepositoryWatchResult::Changed {
                    revision: published.revision.clone(),
                    status: published.status.clone(),
                });
            }
            if Instant::now() >= deadline {
                return Ok(RepositoryWatchResult::Unchanged {
                    revision: published.revision.clone(),
                });
            }
            wait_for_sample(&checked, deadline, &mut invalidation).await;
        }
    }

    pub(super) async fn watch_worktree(
        &self,
        trust: &TrustHandle,
        request: WorktreeWatchRequest,
    ) -> Result<WorktreeWatchResult, RpcError> {
        worktrees::validate_selection(&request.checkout)?;
        if request.after.as_ref().is_some_and(|after| {
            after.checkout != request.checkout
                || !valid_digest(&after.status)
                || !valid_digest(&after.content)
        }) {
            return Err(error(
                RpcErrorCode::InvalidRequest,
                "invalid Git worktree watch cursor",
            ));
        }
        let monitor = self.worktree_monitor(&request.checkout)?;
        let interruption = status::Interruption::default();
        let deadline = Instant::now() + POLL_INTERVAL;
        let mut invalidation = monitor.invalidation.subscribe();
        let mut authority = trust.subscribe();
        loop {
            require_worktree_trust(&authority.borrow())?;
            let checked = monitor
                .sample(trust, &interruption, Some(&request.checkout))
                .await;
            // Revocation can wake the poll while its writer still holds the
            // worker permit. Report the withdrawn authority before a busy error.
            require_worktree_trust(&authority.borrow())?;
            let checked = checked?;
            let published = checked.observed.as_ref().map_err(Clone::clone)?;
            let cursor = published.worktree_cursor(&request.checkout)?;
            {
                let current = authority.borrow_and_update();
                require_worktree_trust(&current)?;
                if current.cursor != checked.trust {
                    continue;
                }
            }
            if request.after.as_ref() != Some(&cursor) {
                return Ok(WorktreeWatchResult::Changed {
                    cursor,
                    status: published.status.clone(),
                });
            }
            if Instant::now() >= deadline {
                return Ok(WorktreeWatchResult::Unchanged { cursor });
            }
            tokio::select! {
                () = wait_for_sample(&checked, deadline, &mut invalidation) => (),
                changed = authority.changed() => {
                    if changed.is_err() {
                        return Err(error(RpcErrorCode::Gone, "workspace trust monitor stopped"));
                    }
                }
            }
        }
    }

    fn worktree_monitor(
        &self,
        selection: &WorktreeRepositorySelection,
    ) -> Result<Arc<Self>, RpcError> {
        let mut worktrees = self.worktrees.lock().map_err(|_| super::unverifiable())?;
        worktrees.retain(|(_, monitor)| monitor.strong_count() != 0);
        if let Some(monitor) = worktrees
            .iter()
            .find(|(checkout, _)| checkout == selection)
            .and_then(|(_, monitor)| monitor.upgrade())
        {
            return Ok(monitor);
        }
        if worktrees.len() >= MAX_ACTIVE_WORKTREE_MONITORS {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "too many active Git worktree monitors",
            ));
        }
        let monitor = Arc::new(Self {
            refresh_interval: self.refresh_interval,
            ..Self::new(self.epoch.clone()).with_sessions(self.sessions.clone())
        });
        // Retain only weak references. An idle or cancelled poll releases the native watcher.
        worktrees.push((selection.clone(), Arc::downgrade(&monitor)));
        Ok(monitor)
    }

    async fn sample(
        &self,
        trust: &TrustHandle,
        interruption: &status::Interruption,
        checkout: Option<&WorktreeRepositorySelection>,
    ) -> Result<Checked, RpcError> {
        let git = super::user_git(trust, self.sessions.as_ref()).await?;
        // Waiters share native work instead of taking one workspace-worker permit each.
        let mut cache = self.cache.lock().await;
        let native_paths = cache
            .native
            .as_ref()
            .map(|native| Arc::clone(&native.paths));
        let retry_native = native_paths.is_none()
            && cache
                .retry_native_at
                .is_none_or(|retry| Instant::now() >= retry);
        let previous = (!retry_native).then(|| cache.checked.clone()).flatten();
        let invalidation = self.invalidation.clone();
        let checker = trust.clone();
        let cancelled = interruption.flag();
        // The repository lease revalidates trust and the workspace root even on cache hits.
        let collect =
            move |root: &Path,
                  git: HostedGit,
                  opened: Option<(&RepositoryRead<'_>, &ConfinedDirectory)>| {
                check_cancelled(&cancelled)?;
                let trust = checker.current().cursor;
                let stamp = *invalidation.borrow();
                let mut replacement = None;
                let sample = Sample::collect(previous, trust, stamp, &cancelled, || {
                    if retry_native || native_paths.is_some() {
                        let paths = events::Paths::discover(root);
                        if native_paths.as_deref() != Some(&paths) {
                            replacement = Some(Arc::new(paths).open(invalidation).ok());
                        }
                    }
                    match opened {
                        Some((repo, directory)) => {
                            status::observe_opened(repo, directory, &cancelled)
                        }
                        None => status::observe(root, git, &cancelled),
                    }
                })?;
                Ok((replacement, sample))
            };
        let collected = match checkout {
            Some(checkout) => {
                trust
                    .read_worktree_repository(checkout.clone(), move |repo, directory| {
                        repo.git = git;
                        collect(repo.root, None, Some((repo, directory)))
                    })
                    .await
            }
            None => {
                trust
                    .read_repository(move |root| collect(root, git, None))
                    .await
            }
        };
        let (replacement, sample) = match collected {
            Ok(collected) => collected,
            Err(cause) => {
                if cause.code == RpcErrorCode::Unauthorized {
                    cache.native = None;
                    cache.retry_native_at = None;
                }
                return Err(cause);
            }
        };
        if let Some(watcher) = replacement {
            cache.native = watcher;
            cache.retry_native_at = Some(Instant::now() + WATCH_RETRY_INTERVAL);
        }
        // A failed read is tried again soon.
        let watched = cache.native.is_some()
            && events::reports_every_change()
            && matches!(
                sample,
                Sample::Fresh {
                    observed: Ok(_),
                    ..
                }
            );
        let interval = if watched {
            self.refresh_interval.max(WATCHED_REFRESH_INTERVAL)
        } else {
            self.refresh_interval
        };
        Ok(cache.install(&self.epoch, sample, interval))
    }
}

fn require_worktree_trust(authority: &TrustSnapshot) -> Result<(), RpcError> {
    if authority.trusted && authority.decided && authority.health == TrustHealth::Ready {
        Ok(())
    } else {
        Err(error(
            RpcErrorCode::Unauthorized,
            "trusted workspace required for Git worktree watch",
        ))
    }
}

async fn wait_for_sample(
    checked: &Checked,
    deadline: Instant,
    invalidation: &mut watch::Receiver<u64>,
) {
    let refresh_at = checked.refresh_at.min(deadline);
    if *invalidation.borrow_and_update() != checked.invalidation {
        sleep_until(checked.event_refresh_at.min(refresh_at)).await;
    } else {
        tokio::select! {
            () = sleep_until(refresh_at) => (),
            _ = invalidation.changed() => (),
        }
    }
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

struct Published {
    revision: RepositoryRevision,
    status: RepositoryStatus,
    fingerprint: [u8; 32],
}

impl Published {
    fn worktree_cursor(
        &self,
        checkout: &WorktreeRepositorySelection,
    ) -> Result<WorktreeWatchCursor, RpcError> {
        let mut observation = serde_json::to_vec(&(&self.revision.epoch, checkout, &self.status))
            .map_err(|_| super::unverifiable())?;
        let status = sha256_hex(&observation);
        observation.extend_from_slice(&self.fingerprint);
        let content = sha256_hex(&observation);
        Ok(WorktreeWatchCursor {
            epoch: self.revision.epoch.clone(),
            checkout: checkout.clone(),
            status,
            content,
        })
    }
}

#[derive(Clone)]
struct Checked {
    trust: TrustCursor,
    refresh_at: Instant,
    event_refresh_at: Instant,
    invalidation: u64,
    observed: Result<Arc<Published>, RpcError>,
}

enum Sample {
    Reused(Checked),
    Fresh {
        trust: TrustCursor,
        invalidation: u64,
        observed: Result<status::Observation, RpcError>,
    },
}

impl Sample {
    fn collect(
        previous: Option<Checked>,
        trust: TrustCursor,
        invalidation: u64,
        cancelled: &AtomicBool,
        observe: impl FnOnce() -> Result<status::Observation, RpcError>,
    ) -> Result<Self, RpcError> {
        check_cancelled(cancelled)?;
        let now = Instant::now();
        if let Some(checked) = previous.filter(|checked| {
            checked.trust == trust
                && now < checked.refresh_at
                && (invalidation == checked.invalidation || now < checked.event_refresh_at)
        }) {
            return Ok(Self::Reused(checked));
        }
        let observed = observe();
        check_cancelled(cancelled)?;
        Ok(Self::Fresh {
            trust,
            invalidation,
            observed,
        })
    }
}

#[derive(Default)]
struct Cache {
    published: Option<Arc<Published>>,
    checked: Option<Checked>,
    native: Option<events::NativeWatch>,
    retry_native_at: Option<Instant>,
}

impl Cache {
    fn install(&mut self, epoch: &EpochId, sample: Sample, refresh_interval: Duration) -> Checked {
        let (trust, invalidation, observed) = match sample {
            Sample::Reused(checked) => return checked,
            Sample::Fresh {
                trust,
                invalidation,
                observed,
            } => (trust, invalidation, observed),
        };
        let observed = observed.and_then(|observation| self.publish(epoch, observation));
        let now = Instant::now();
        let checked = Checked {
            trust,
            refresh_at: now + refresh_interval,
            event_refresh_at: now + EVENT_REFRESH_INTERVAL,
            invalidation,
            observed,
        };
        self.checked = Some(checked.clone());
        checked
    }

    fn publish(
        &mut self,
        epoch: &EpochId,
        observation: status::Observation,
    ) -> Result<Arc<Published>, RpcError> {
        let revision = if let Some(previous) = &self.published {
            let changed_status = previous.status != observation.status;
            if !changed_status && previous.fingerprint == observation.content {
                return Ok(Arc::clone(previous));
            }
            RepositoryRevision {
                epoch: epoch.clone(),
                status: bump(previous.revision.status, changed_status)?,
                content: bump(previous.revision.content, true)?,
            }
        } else {
            RepositoryRevision {
                epoch: epoch.clone(),
                status: 1,
                content: 1,
            }
        };
        let published = Arc::new(Published {
            revision,
            status: observation.status,
            fingerprint: observation.content,
        });
        self.published = Some(Arc::clone(&published));
        Ok(published)
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(error(
            RpcErrorCode::Cancelled,
            "Git monitor watch was cancelled",
        ))
    } else {
        Ok(())
    }
}

fn bump(previous: u64, changed: bool) -> Result<u64, RpcError> {
    previous.checked_add(u64::from(changed)).ok_or_else(|| {
        error(
            RpcErrorCode::ResourceExhausted,
            "Git monitor revisions are exhausted",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Cache {
        fn sample(
            &mut self,
            epoch: &EpochId,
            trust: TrustCursor,
            cancelled: &AtomicBool,
            observe: impl FnOnce() -> Result<status::Observation, RpcError>,
        ) -> Result<(Arc<Published>, Instant), RpcError> {
            let sample = Sample::collect(self.checked.clone(), trust, 0, cancelled, observe)?;
            let checked = self.install(epoch, sample, REFRESH_INTERVAL);
            checked.observed.map(|item| (item, checked.refresh_at))
        }
    }

    fn observation(present: bool, fingerprint: u8) -> status::Observation {
        status::Observation {
            status: RepositoryStatus {
                repository_present: present,
                head: None,
                changes: Vec::new(),
                truncated: false,
            },
            content: [fingerprint; 32],
        }
    }

    #[test]
    fn bursts_are_coalesced_without_consuming_a_hint_before_the_next_scan() {
        let mut cache = Cache::default();
        let epoch = EpochId::new("monitor-epoch").unwrap();
        let trust = TrustCursor {
            epoch: epoch.clone(),
            revision: 1,
        };
        let cancelled = AtomicBool::new(false);
        cache
            .sample(&epoch, trust.clone(), &cancelled, || {
                Ok(observation(true, 0))
            })
            .unwrap();
        let now = Instant::now();
        let checked = cache.checked.as_mut().unwrap();
        checked.event_refresh_at = now + Duration::from_secs(30);
        checked.refresh_at = now + Duration::from_secs(60);
        let burst = Sample::collect(cache.checked.clone(), trust.clone(), 20, &cancelled, || {
            panic!("burst must not force a scan during the coalescing interval");
        })
        .unwrap();
        assert_eq!(
            cache.install(&epoch, burst, REFRESH_INTERVAL).invalidation,
            0
        );

        cache.checked.as_mut().unwrap().event_refresh_at = Instant::now();
        let invalidated = Sample::collect(cache.checked.clone(), trust, 20, &cancelled, || {
            Ok(observation(true, 1))
        })
        .unwrap();
        let checked = cache.install(&epoch, invalidated, REFRESH_INTERVAL);
        assert_eq!(checked.invalidation, 20);
        let published = checked.observed.unwrap();
        assert_eq!(published.revision.status, 1);
        assert_eq!(published.revision.content, 2);
    }

    #[tokio::test]
    async fn native_checkout_events_refresh_content_before_the_periodic_fallback() {
        use crate::EngineConfig;
        use cate_protocol::trust_rpc::TrustChange;
        use notify::{RecommendedWatcher, Watcher, WatcherKind};
        use std::fs;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "main"]);
        let directory = if RecommendedWatcher::kind() == WatcherKind::Fsevent {
            root.join("nested")
        } else {
            root.clone()
        };
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("note.txt");
        fs::write(&path, b"initial content\n").unwrap();
        git(&root, &["add", "--", "."]);
        git(&root, &["commit", "-m", "initial"]);
        fs::write(&path, b"one!\n").unwrap();

        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial status must be published");
        };
        assert!(
            monitor.cache.lock().await.native.is_some(),
            "native checkout observer"
        );
        let update = async {
            let request = RepositoryWatch {
                after: Some(revision.clone()),
            };
            loop {
                if let changed @ RepositoryWatchResult::Changed { .. } =
                    monitor.watch(&trust, request.clone()).await.unwrap()
                {
                    return changed;
                }
            }
        };
        let edit = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let replacement = directory.join("replacement");
            fs::write(&replacement, b"two!\n").unwrap();
            fs::rename(replacement, path).unwrap();
        };
        let (changed, ()) =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(update, edit) })
                .await
                .expect("native checkout replacement must invalidate the shared cache");
        assert_eq!(
            changed,
            RepositoryWatchResult::Changed {
                revision: RepositoryRevision {
                    content: revision.content + 1,
                    ..revision
                },
                status,
            }
        );
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn primary_checkout_rebuilds_native_scope_after_git_directory_changes() {
        use cate_protocol::{repository_rpc::ChangeArea, trust_rpc::TrustChange};
        use std::fs;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let native_paths =
            || async { Arc::clone(&monitor.cache.lock().await.native.as_ref().unwrap().paths) };
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial non-repository status must be published");
        };
        assert!(!status.repository_present);
        let without_git = native_paths().await;

        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("note.txt"), b"original metadata\n").unwrap();
        git(&root, &["add", "--", "note.txt"]);
        git(&root, &["commit", "-m", "initial"]);
        let head = git(&root, &["rev-parse", "HEAD"]);
        let initialized = watch_head(&monitor, &trust, revision, Some(&head)).await;
        let first_git = native_paths().await;
        assert!(!Arc::ptr_eq(&without_git, &first_git));

        let replacement = root.with_file_name("replacement");
        fs::create_dir(&replacement).unwrap();
        git(&replacement, &["init", "-b", "main"]);
        fs::write(replacement.join("note.txt"), b"replacement metadata\n").unwrap();
        git(&replacement, &["add", "--", "note.txt"]);
        git(&replacement, &["commit", "-m", "replacement"]);
        let replacement_head = git(&replacement, &["rev-parse", "HEAD"]);
        fs::rename(root.join(".git"), root.with_file_name("old-git")).unwrap();
        fs::rename(replacement.join(".git"), root.join(".git")).unwrap();
        let replaced = watch_head(&monitor, &trust, initialized, Some(&replacement_head)).await;
        assert!(!Arc::ptr_eq(&first_git, &native_paths().await));

        git(&root, &["add", "--", "note.txt"]);
        let request = RepositoryWatch {
            after: Some(replaced),
        };
        let staged = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RepositoryWatchResult::Changed { status, .. } =
                    monitor.watch(&trust, request.clone()).await.unwrap()
                {
                    return status;
                }
            }
        })
        .await
        .expect("the replacement index must invalidate the checkout before fallback");
        assert_eq!(staged.changes.len(), 1);
        assert_eq!(staged.changes[0].area, ChangeArea::Staged);
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn primary_checkout_branch_event_refreshes_head_before_the_periodic_fallback() {
        use cate_protocol::trust_rpc::TrustChange;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "team/current"]);
        git(&root, &["config", "core.logAllRefUpdates", "false"]);
        git(&root, &["commit", "--allow-empty", "-m", "first"]);
        let first = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["commit", "--allow-empty", "-m", "second"]);
        let second = git(&root, &["rev-parse", "HEAD"]);

        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial primary branch must be published");
        };
        assert!(monitor.cache.lock().await.native.is_some());
        assert_eq!(status.head.as_deref(), Some(second.as_str()));

        git(&root, &["update-ref", "refs/heads/team/current", &first]);
        watch_head(&monitor, &trust, revision, Some(&first)).await;
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn linked_checkout_index_events_refresh_status_before_the_periodic_fallback() {
        use crate::EngineConfig;
        use cate_protocol::{repository_rpc::ChangeArea, trust_rpc::TrustChange};
        use std::fs;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("note.txt"), b"initial content\n").unwrap();
        git(&root, &["add", "--", "note.txt"]);
        git(&root, &["commit", "-m", "initial"]);
        let linked = root.with_file_name("linked");
        git(
            &root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        fs::write(linked.join("note.txt"), b"linked edit\n").unwrap();

        let config = EngineConfig::new(&linked, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial linked checkout status must be published");
        };
        assert!(monitor.cache.lock().await.native.is_some());
        assert_eq!(status.changes.len(), 1);
        assert_eq!(status.changes[0].area, ChangeArea::Working);

        let request = RepositoryWatch {
            after: Some(revision.clone()),
        };
        fs::write(root.join("note.txt"), b"primary edit\n").unwrap();
        git(&root, &["add", "--", "note.txt"]);
        assert_eq!(
            monitor.watch(&trust, request.clone()).await.unwrap(),
            RepositoryWatchResult::Unchanged {
                revision: revision.clone()
            }
        );

        git(&linked, &["add", "--", "note.txt"]);
        let (staged_revision, staged) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RepositoryWatchResult::Changed { revision, status } =
                    monitor.watch(&trust, request.clone()).await.unwrap()
                {
                    return (revision, status);
                }
            }
        })
        .await
        .expect("the linked index update must invalidate its checkout status");
        assert_eq!(staged_revision.status, revision.status + 1);
        assert_eq!(staged_revision.content, revision.content + 1);
        assert_eq!(staged.changes.len(), 1);
        assert_eq!(staged.changes[0].area, ChangeArea::Staged);
        assert_eq!(staged.changes[0].path, status.changes[0].path);

        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: false,
            })
            .await
            .unwrap();
        assert_eq!(
            monitor.watch(&trust, request).await.unwrap_err().code,
            RpcErrorCode::Unauthorized
        );
        assert!(monitor.cache.lock().await.native.is_none());
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn selected_worktree_watch_reuses_native_index_events_and_releases_when_idle() {
        use cate_protocol::{repository_rpc::AdoptWorktreeRequest, trust_rpc::TrustChange};
        use std::fs;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("note.txt"), b"base\n").unwrap();
        git(&root, &["add", "--", "note.txt"]);
        git(&root, &["commit", "-m", "initial"]);
        let linked = root.with_file_name("linked");
        git(
            &root,
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        fs::write(linked.join("note.txt"), b"edited\n").unwrap();

        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let worktree = trust.repository_worktrees().await.unwrap().linked.remove(0);
        let selection = WorktreeRepositorySelection {
            registration: worktree.registration,
            observation: worktree.observation.unwrap(),
        };
        trust
            .adopt_worktree(
                runtime.document_handle(),
                AdoptWorktreeRequest {
                    registration: selection.registration.clone(),
                    observation: selection.observation.clone(),
                },
            )
            .await
            .unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let held = monitor.worktree_monitor(&selection).unwrap();
        assert!(Arc::ptr_eq(
            &held,
            &monitor.worktree_monitor(&selection).unwrap()
        ));
        let start = WorktreeWatchRequest {
            checkout: selection,
            after: None,
        };
        let WorktreeWatchResult::Changed { cursor, .. } =
            monitor.watch_worktree(&trust, start.clone()).await.unwrap()
        else {
            panic!("initial selected checkout status must be published");
        };
        assert!(held.cache.lock().await.native.is_some());
        let request = WorktreeWatchRequest {
            after: Some(cursor.clone()),
            ..start
        };
        git(&linked, &["add", "--", "note.txt"]);
        let WorktreeWatchResult::Changed {
            cursor: changed,
            status,
        } = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let changed @ WorktreeWatchResult::Changed { .. } = monitor
                    .watch_worktree(&trust, request.clone())
                    .await
                    .unwrap()
                {
                    return changed;
                }
            }
        })
        .await
        .expect("the linked index event must preempt the polling fallback")
        else {
            unreachable!()
        };
        assert_ne!(cursor.status, changed.status);
        assert_ne!(cursor.content, changed.content);
        assert_eq!(
            status.changes[0].area,
            cate_protocol::repository_rpc::ChangeArea::Staged
        );

        let weak = Arc::downgrade(&held);
        drop(held);
        assert!(weak.upgrade().is_none());
        assert_eq!(
            monitor
                .watch_worktree(
                    &trust,
                    WorktreeWatchRequest {
                        after: Some(changed.clone()),
                        ..request
                    }
                )
                .await
                .unwrap(),
            WorktreeWatchResult::Unchanged { cursor: changed }
        );
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn linked_checkout_shared_ref_events_follow_the_current_branch() {
        use crate::EngineConfig;
        use cate_protocol::trust_rpc::TrustChange;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "main"]);
        git(&root, &["commit", "--allow-empty", "-m", "first"]);
        let first = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["commit", "--allow-empty", "-m", "second"]);
        let second = git(&root, &["rev-parse", "HEAD"]);
        let linked = root.with_file_name("linked");
        git(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                "scope/linked",
                linked.to_str().unwrap(),
                &first,
            ],
        );
        git(&root, &["branch", "next/linked", &first]);
        git(&root, &["pack-refs", "--all", "--prune"]);
        assert!(!root.join(".git/refs/heads/scope/linked").exists());

        let config = EngineConfig::new(&linked, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial linked branch must be published");
        };
        assert_eq!(status.head.as_deref(), Some(first.as_str()));

        git(&root, &["update-ref", "-d", "refs/heads/scope/linked"]);
        let unborn = watch_head(&monitor, &trust, revision, None).await;
        git(&root, &["update-ref", "refs/heads/scope/linked", &second]);
        let recreated = watch_head(&monitor, &trust, unborn, Some(&second)).await;
        git(&linked, &["symbolic-ref", "HEAD", "refs/heads/next/linked"]);
        let switched = watch_head(&monitor, &trust, recreated, Some(&first)).await;
        git(&root, &["update-ref", "refs/heads/next/linked", &second]);
        watch_head(&monitor, &trust, switched, Some(&second)).await;
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn linked_checkout_symbolic_branch_events_follow_the_shared_target() {
        use crate::EngineConfig;
        use cate_protocol::trust_rpc::TrustChange;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "main"]);
        git(&root, &["commit", "--allow-empty", "-m", "first"]);
        let first = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["commit", "--allow-empty", "-m", "second"]);
        let second = git(&root, &["rev-parse", "HEAD"]);
        let linked = root.with_file_name("linked");
        git(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                "scope/alias",
                linked.to_str().unwrap(),
                &first,
            ],
        );
        git(&root, &["branch", "team/target", &first]);
        git(&root, &["update-ref", "refs/remotes/origin/target", &first]);
        git(&root, &["branch", "unrelated/quiet", &first]);
        git(
            &root,
            &[
                "symbolic-ref",
                "refs/heads/scope/alias",
                "refs/heads/team/target",
            ],
        );

        let config = EngineConfig::new(&linked, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial symbolic branch must be published");
        };
        assert!(monitor.cache.lock().await.native.is_some());
        assert_eq!(status.head.as_deref(), Some(first.as_str()));

        git(
            &root,
            &["update-ref", "refs/heads/unrelated/quiet", &second],
        );
        assert_eq!(
            monitor
                .watch(
                    &trust,
                    RepositoryWatch {
                        after: Some(revision.clone())
                    }
                )
                .await
                .unwrap(),
            RepositoryWatchResult::Unchanged {
                revision: revision.clone()
            }
        );

        git(&root, &["update-ref", "refs/heads/team/target", &second]);
        let advanced = watch_head(&monitor, &trust, revision, Some(&second)).await;
        git(
            &root,
            &[
                "symbolic-ref",
                "refs/heads/scope/alias",
                "refs/remotes/origin/target",
            ],
        );
        let retargeted = watch_head(&monitor, &trust, advanced, Some(&first)).await;
        git(&root, &["update-ref", "refs/heads/team/target", &first]);
        git(&root, &["update-ref", "refs/remotes/origin/quiet", &second]);
        assert_eq!(
            monitor
                .watch(
                    &trust,
                    RepositoryWatch {
                        after: Some(retargeted.clone())
                    }
                )
                .await
                .unwrap(),
            RepositoryWatchResult::Unchanged {
                revision: retargeted.clone()
            }
        );
        git(
            &root,
            &["update-ref", "refs/remotes/origin/target", &second],
        );
        watch_head(&monitor, &trust, retargeted, Some(&second)).await;
        runtime.serve(async {}).await.unwrap();
    }

    #[tokio::test]
    async fn linked_checkout_native_events_follow_private_and_shared_head_targets() {
        use cate_protocol::trust_rpc::TrustChange;

        let (fixture, root) = super::super::tests::fixture();
        let git = super::super::tests::git;
        git(&root, &["init", "-b", "main"]);
        git(&root, &["commit", "--allow-empty", "-m", "first"]);
        let first = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["commit", "--allow-empty", "-m", "second"]);
        let second = git(&root, &["rev-parse", "HEAD"]);
        let linked = root.with_file_name("linked");
        git(
            &root,
            &[
                "worktree",
                "add",
                "--detach",
                linked.to_str().unwrap(),
                &first,
            ],
        );
        let private = "refs/worktree/scope/selected";
        let shared = "refs/heads/team/selected";
        git(&linked, &["update-ref", private, &first]);
        git(&linked, &["symbolic-ref", "HEAD", private]);
        git(&root, &["update-ref", shared, &first]);

        let config = crate::EngineConfig::new(&linked, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let monitor = RepositoryMonitor {
            refresh_interval: Duration::from_secs(30),
            ..RepositoryMonitor::new(runtime.endpoint().epoch().clone())
        };
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let RepositoryWatchResult::Changed { revision, status } = monitor
            .watch(&trust, RepositoryWatch { after: None })
            .await
            .unwrap()
        else {
            panic!("initial private HEAD must be published");
        };
        assert!(monitor.cache.lock().await.native.is_some());
        assert_eq!(status.head.as_deref(), Some(first.as_str()));

        git(&linked, &["update-ref", private, &second]);
        let advanced = watch_head(&monitor, &trust, revision, Some(&second)).await;
        git(&linked, &["symbolic-ref", private, shared]);
        let retargeted = watch_head(&monitor, &trust, advanced, Some(&first)).await;
        git(&root, &["update-ref", shared, &second]);
        watch_head(&monitor, &trust, retargeted, Some(&second)).await;
        runtime.serve(async {}).await.unwrap();
    }

    async fn watch_head(
        monitor: &RepositoryMonitor,
        trust: &TrustHandle,
        previous: RepositoryRevision,
        head: Option<&str>,
    ) -> RepositoryRevision {
        let request = RepositoryWatch {
            after: Some(previous.clone()),
        };
        let (revision, status) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RepositoryWatchResult::Changed { revision, status } =
                    monitor.watch(trust, request.clone()).await.unwrap()
                {
                    return (revision, status);
                }
            }
        })
        .await
        .expect("the Git branch tip must refresh before the polling fallback");
        assert_eq!(status.head.as_deref(), head);
        assert_eq!(revision.status, previous.status + 1);
        assert_eq!(revision.content, previous.content + 1);
        revision
    }

    #[test]
    fn cache_coalesces_current_samples_and_advances_status_and_content_independently() {
        let mut cache = Cache::default();
        let epoch = EpochId::new("monitor-epoch").unwrap();
        let mut trust = TrustCursor {
            epoch: epoch.clone(),
            revision: 1,
        };
        let cancelled = AtomicBool::new(false);
        let (initial, _) = cache
            .sample(&epoch, trust.clone(), &cancelled, || {
                Ok(observation(false, 0))
            })
            .unwrap();
        let (same, _) = cache
            .sample(&epoch, trust.clone(), &cancelled, || {
                panic!("fresh observation must be shared")
            })
            .unwrap();
        assert!(Arc::ptr_eq(&initial, &same));
        assert_eq!(initial.revision.status, 1);
        assert_eq!(initial.revision.content, 1);
        assert_eq!(initial.revision.epoch, epoch);

        // A trust change forces revalidation even before the cache expires.
        trust.revision += 1;
        let (changed_content, _) = cache
            .sample(&epoch, trust.clone(), &cancelled, || {
                Ok(observation(false, 1))
            })
            .unwrap();
        assert_eq!(changed_content.revision.status, 1);
        assert_eq!(changed_content.revision.content, 2);

        cache.checked.as_mut().unwrap().refresh_at = Instant::now();
        let (changed_status, _) = cache
            .sample(&epoch, trust, &cancelled, || Ok(observation(true, 1)))
            .unwrap();
        assert_eq!(changed_status.revision.status, 2);
        assert_eq!(changed_status.revision.content, 3);
    }

    #[test]
    fn failed_and_cancelled_checks_keep_last_good_revisions_without_serving_stale() {
        let mut cache = Cache::default();
        let epoch = EpochId::new("monitor-epoch").unwrap();
        let trust = TrustCursor {
            epoch: epoch.clone(),
            revision: 1,
        };
        let cancelled = AtomicBool::new(false);
        cache
            .sample(&epoch, trust.clone(), &cancelled, || {
                Ok(observation(false, 0))
            })
            .unwrap();
        cache.checked.as_mut().unwrap().refresh_at = Instant::now();
        let failure = error(RpcErrorCode::Conflict, "fixture could not be verified");
        let result = cache.sample(&epoch, trust.clone(), &cancelled, || Err(failure.clone()));
        assert_eq!(result.err(), Some(failure.clone()));
        let result = cache.sample(&epoch, trust.clone(), &cancelled, || {
            panic!("failed scan must be coalesced")
        });
        assert_eq!(result.err(), Some(failure));

        cache.checked.as_mut().unwrap().refresh_at = Instant::now();
        let stopped = cache.sample(&epoch, trust.clone(), &cancelled, || {
            cancelled.store(true, Ordering::Relaxed);
            Ok(observation(true, 3))
        });
        assert_eq!(stopped.err().unwrap().code, RpcErrorCode::Cancelled);
        cancelled.store(false, Ordering::Relaxed);
        let (after, _) = cache
            .sample(&epoch, trust, &cancelled, || Ok(observation(true, 4)))
            .unwrap();
        assert_eq!(after.revision.status, 2);
        assert_eq!(after.revision.content, 2);
    }
}
