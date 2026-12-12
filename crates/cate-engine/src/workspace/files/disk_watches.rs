use crate::TextBuffers;
use cate_foundation::ConfinedDirectory;
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::{Notify, watch};

const RETRY: Duration = Duration::from_secs(5);
const REPAIR_SPACING: Duration = Duration::from_millis(75);
type Parents = BTreeMap<PathBuf, (u64, u64)>;
type RegistrationKey = (PathBuf, (u64, u64));

#[derive(Default)]
pub(super) struct DirectoryWatches(Mutex<BTreeMap<RegistrationKey, Weak<DirectoryEvents>>>);

pub(crate) struct DirectoryEvents {
    // Ordinary hints wake the receivers. A lost-event notice also retires
    // this native registration so the next poll can replace it.
    signal: watch::Sender<bool>,
    _watcher: RecommendedWatcher,
}

impl DirectoryEvents {
    pub(crate) fn subscribe(&self) -> watch::Receiver<bool> {
        self.signal.subscribe()
    }

    pub(crate) fn usable(&self) -> bool {
        *self.signal.borrow()
    }

    #[cfg(test)]
    pub(crate) fn simulate_lost_events(&self) {
        directory_hint(&self.signal, false);
    }
}

fn directory_hint(signal: &watch::Sender<bool>, usable: bool) {
    signal.send_if_modified(|current| {
        if !*current {
            return false;
        }
        *current = usable;
        true
    });
}

impl DirectoryWatches {
    pub(super) fn events(
        &self,
        directory: &ConfinedDirectory,
        root: &Path,
        relative: &Path,
    ) -> Option<Arc<DirectoryEvents>> {
        let identity = directory.unaliased_directory_identity(relative).ok()?;
        let key = (root.join(relative), identity);
        let mut registrations = self.0.lock().ok()?;
        registrations.retain(|_, registration| registration.strong_count() != 0);
        if let Some(events) = registrations
            .get(&key)
            .and_then(Weak::upgrade)
            .filter(|events| events.usable())
        {
            return Some(events);
        }
        let (signal, _) = watch::channel(true);
        let outgoing = signal.clone();
        // Events only wake a later confined metadata check. No callback path
        // or event payload reaches a client.
        let parents = BTreeMap::from([key.clone()]);
        let watcher = watch_parents(root, &parents, move |path, _| {
            directory_hint(&outgoing, path.is_some());
        })
        .ok()??;
        if directory.unaliased_directory_identity(relative).ok()? != identity {
            return None;
        }
        let events = Arc::new(DirectoryEvents {
            signal,
            _watcher: watcher,
        });
        events.usable().then(|| {
            registrations.insert(key, Arc::downgrade(&events));
            events
        })
    }
}

pub(super) async fn drive(root: PathBuf, buffers: TextBuffers) {
    let mut interests = buffers.disk_watch_parents();
    let mut current = Parents::new();
    let mut watcher = None;
    let repair = Arc::new(Notify::new());
    let mut rearm = false;
    loop {
        let desired = interests.borrow_and_update().clone();
        let workspace = root.clone();
        let notify_buffers = buffers.clone();
        let wake = repair.clone();
        let watched_parents = interests.clone();
        let updated = tokio::task::spawn_blocking(move || {
            let parents = editor_watch_paths(&workspace, &desired);
            if !rearm && parents == current {
                return (watcher, current);
            }
            let callback = notify_buffers.clone();
            let next = watch_parents(&workspace, &parents, move |hint, structural| match hint {
                Some(path) => {
                    if structural
                        && watched_parents
                            .borrow()
                            .iter()
                            .any(|parent| parent.starts_with(&path))
                    {
                        wake.notify_one();
                    }
                    callback.invalidate_disk(path);
                }
                None => {
                    callback.invalidate_all_disk();
                    wake.notify_one();
                }
            });
            drop(watcher);
            match next {
                Ok(next) => {
                    // A write can land after the last confined read and before
                    // a new or replaced parent starts delivering events.
                    for relative in desired {
                        let path = workspace.join(&relative);
                        if rearm || current.get(&path) != parents.get(&path) {
                            notify_buffers.invalidate_disk(relative);
                        }
                    }
                    (next, parents)
                }
                Err(_) => (None, Parents::new()),
            }
        })
        .await;
        (watcher, current) = updated.unwrap_or_default();
        rearm = tokio::select! {
            changed = interests.changed() => {
                if changed.is_err() {
                    return;
                }
                false
            },
            () = repair.notified() => {
                // Coalesce topology bursts and avoid restarting a failing backend in a loop.
                tokio::time::sleep(REPAIR_SPACING).await;
                true
            },
            () = tokio::time::sleep(RETRY), if !interests.borrow().is_empty() => false,
        };
    }
}

fn editor_watch_paths(root: &Path, desired: &BTreeSet<PathBuf>) -> Parents {
    // Keep a nonrecursive watch above each parent. If the parent is missing,
    // its nearest surviving ancestor can still report when it reappears.
    desired
        .iter()
        .flat_map(|relative| {
            relative
                .ancestors()
                .map(|ancestor| root.join(ancestor))
                .filter_map(watchable_parent)
                .take(2)
        })
        .collect()
}

#[cfg(test)]
fn watchable_parents(root: &Path, desired: &BTreeSet<PathBuf>) -> Parents {
    desired
        .iter()
        .map(|relative| root.join(relative))
        .filter_map(watchable_parent)
        .collect()
}

fn watchable_parent(path: PathBuf) -> Option<(PathBuf, (u64, u64))> {
    let metadata = fs::symlink_metadata(&path).ok()?;
    // Events only schedule a later read through the confined owner.
    (metadata.is_dir() && fs::canonicalize(&path).ok()? == path)
        .then(|| (path, (metadata.dev(), metadata.ino())))
}

fn watch_parents(
    root: &Path,
    parents: &Parents,
    mut invalidate: impl FnMut(Option<PathBuf>, bool) + Send + 'static,
) -> notify::Result<Option<RecommendedWatcher>> {
    if parents.is_empty() {
        return Ok(None);
    }
    let root = root.to_owned();
    let mut watcher = RecommendedWatcher::new(
        move |result: notify::Result<Event>| match result {
            Ok(event) if !event.need_rescan() && !event.paths.is_empty() => {
                if !event.kind.is_access() {
                    let structural = matches!(
                        event.kind,
                        EventKind::Create(_)
                            | EventKind::Remove(_)
                            | EventKind::Modify(ModifyKind::Name(_))
                    );
                    for path in event.paths {
                        if let Ok(relative) = path.strip_prefix(&root) {
                            invalidate(Some(relative.to_owned()), structural);
                        }
                    }
                }
            }
            _ => invalidate(None, false),
        },
        Config::default().with_follow_symlinks(false),
    )?;
    let mut paths = watcher.paths_mut();
    for parent in parents.keys() {
        paths.add(parent, RecursiveMode::NonRecursive)?;
    }
    paths.commit()?;
    Ok(Some(watcher))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{os::unix::fs::symlink, sync::mpsc, time::Instant};

    #[test]
    fn missing_editor_parent_retains_nearest_unaliased_ancestor_watch() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let intermediate = root.join("outer");
        let parent = intermediate.join("inner");
        fs::create_dir_all(&parent).unwrap();
        let desired = BTreeSet::from([PathBuf::from("outer/inner")]);
        let paths = |desired| {
            editor_watch_paths(&root, desired)
                .into_keys()
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&desired), [intermediate.clone(), parent.clone()]);
        fs::rename(&parent, root.join("retired")).unwrap();
        symlink(root.join("retired"), parent).unwrap();
        assert_eq!(paths(&desired), [root.clone(), intermediate]);
    }

    #[test]
    fn directory_signals_wake_for_writes_to_a_child_without_directory_replacement() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        fs::create_dir(root.join("assets")).unwrap();
        let image = root.join("assets/image");
        fs::write(&image, b"first").unwrap();
        let inode = fs::metadata(&image).unwrap().ino();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let registration = DirectoryWatches::default()
            .events(&directory, &root, Path::new("assets"))
            .unwrap();
        let hints = registration.subscribe();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !hints.has_changed().unwrap() {
            fs::write(&image, b"later").unwrap();
            std::thread::sleep(Duration::from_millis(40));
            assert!(
                Instant::now() < deadline,
                "no native in-place write notification"
            );
        }
        assert_eq!(fs::metadata(&image).unwrap().ino(), inode);
    }

    #[test]
    fn directory_registrations_share_a_native_signal_and_release_it_after_last_owner() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        fs::create_dir(root.join("open")).unwrap();
        let registry = DirectoryWatches::default();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let first = registry
            .events(&directory, &root, Path::new("open"))
            .unwrap();
        let second = registry
            .events(&directory, &root, Path::new("open"))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let mut hints = first.subscribe();
        let weak = Arc::downgrade(&first);
        drop(first);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !hints.has_changed().unwrap() {
            fs::write(root.join("open/staged"), "after").unwrap();
            fs::rename(root.join("open/staged"), root.join("open/file")).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert!(Instant::now() < deadline, "no native directory event");
        }
        hints.borrow_and_update();
        drop(second);
        assert!(weak.upgrade().is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while hints.has_changed().is_ok() {
            std::thread::sleep(Duration::from_millis(10));
            assert!(
                Instant::now() < deadline,
                "native registration did not close"
            );
        }
    }

    #[test]
    fn native_watches_for_the_same_relative_path_keep_workspace_roots_separate() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let base = fixture.root().canonicalize().unwrap();
        let left_root = base.join("project");
        let right_root = base.join("project-neighbor");
        fs::create_dir_all(left_root.join("folder")).unwrap();
        fs::create_dir_all(right_root.join("folder")).unwrap();
        let left_directory = ConfinedDirectory::open(&left_root).unwrap();
        let right_directory = ConfinedDirectory::open(&right_root).unwrap();
        let registry = DirectoryWatches::default();
        let relative = Path::new("folder");
        let left = registry
            .events(&left_directory, &left_root, relative)
            .unwrap();
        let right = registry
            .events(&right_directory, &right_root, relative)
            .unwrap();
        assert!(!Arc::ptr_eq(&left, &right));
        let watch_paths = |root: &Path| {
            let parents = watchable_parents(root, &BTreeSet::from([relative.to_owned()]));
            let (send, receive) = mpsc::channel();
            let watcher = watch_parents(root, &parents, move |path, _| {
                let _ = send.send(path);
            })
            .unwrap()
            .unwrap();
            (watcher, receive)
        };
        // The native stream can deliver its own directory's setup events
        // late. Check the exact file hints, not whether a receiver woke up.
        let (_left_watcher, left_paths) = watch_paths(&left_root);
        let (_right_watcher, right_paths) = watch_paths(&right_root);
        let wait_for_path = |paths: &mpsc::Receiver<Option<PathBuf>>, own: &Path, other: &Path| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let hint = paths
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|error| panic!("no native event for {own:?}: {error}"));
                assert_ne!(
                    hint.as_deref(),
                    Some(other),
                    "received another root's event"
                );
                if hint.as_deref() == Some(own) {
                    break;
                }
            }
        };
        let left_file = Path::new("folder/left");
        let right_file = Path::new("folder/right");
        fs::write(left_root.join(left_file), "left").unwrap();
        wait_for_path(&left_paths, left_file, right_file);

        let released = Arc::downgrade(&left);
        drop(left);
        assert!(released.upgrade().is_none());
        fs::write(right_root.join(right_file), "right").unwrap();
        wait_for_path(&right_paths, right_file, left_file);
        assert!(
            left_paths
                .try_iter()
                .all(|hint| hint.as_deref() != Some(right_file))
        );
        assert!(
            right_paths
                .try_iter()
                .all(|hint| hint.as_deref() != Some(left_file))
        );
        assert!(right.usable());
    }

    #[test]
    fn legacy_exact_directory_watches_observe_hidden_and_excluded_children_independently() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        fs::create_dir_all(root.join(".cate/extension")).unwrap();
        fs::create_dir_all(root.join("node_modules/package")).unwrap();
        let registry = DirectoryWatches::default();
        let directory = ConfinedDirectory::open(&root).unwrap();
        let watch = |relative| {
            registry
                .events(&directory, &root, Path::new(relative))
                .unwrap()
        };
        let covering = watch(".");
        let hidden = watch(".cate/extension");
        let excluded = watch("node_modules/package");
        assert!(!Arc::ptr_eq(&covering, &hidden));
        assert!(!Arc::ptr_eq(&covering, &excluded));
        assert!(!Arc::ptr_eq(&hidden, &excluded));
        let hidden_events = hidden.subscribe();
        let excluded_events = excluded.subscribe();
        drop(covering);

        let deadline = Instant::now() + Duration::from_secs(5);
        while !hidden_events.has_changed().unwrap() || !excluded_events.has_changed().unwrap() {
            fs::write(root.join(".cate/extension/storage.json"), b"state").unwrap();
            fs::write(root.join("node_modules/package/data"), b"state").unwrap();
            std::thread::sleep(Duration::from_millis(40));
            assert!(
                Instant::now() < deadline,
                "an exact nested watch missed its own change"
            );
        }
    }

    #[test]
    fn native_parent_watch_reports_an_atomic_replacement() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        fs::create_dir(root.join("open")).unwrap();
        fs::write(root.join("open/file"), "before").unwrap();
        symlink(root.join("open"), root.join("alias")).unwrap();
        let parents = watchable_parents(&root, &BTreeSet::from(["open".into(), "alias".into()]));
        assert_eq!(parents.keys().collect::<Vec<_>>(), [&root.join("open")]);
        let (hints, receive) = mpsc::channel();
        let watcher = watch_parents(&root, &parents, move |hint, _| {
            let _ = hints.send(hint);
        })
        .unwrap()
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            fs::write(root.join("open/staged"), "after").unwrap();
            fs::rename(root.join("open/staged"), root.join("open/file")).unwrap();
            match receive.recv_timeout(Duration::from_millis(100)) {
                Ok(Some(path)) if path == Path::new("open/file") => break,
                _ => assert!(Instant::now() < deadline, "no native replacement event"),
            }
        }
        drop(watcher);
    }
}
