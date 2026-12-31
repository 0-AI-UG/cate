use crate::repository::{
    DOT_GIT, GitLayout, MAX_GIT_LINK_BYTES, MAX_GIT_METADATA_DEPTH, git_layout, real_directory,
};
use cate_foundation::ConfinedDirectory;
use gix::bstr::ByteSlice;
use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher, WatcherKind};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;

const MAX_LOOSE_REF_CHAIN: usize = 5;

/// Whether a watch sees changes in every folder of a checkout. Elsewhere the
/// other backends watch only its top folder.
pub(super) fn reports_every_change() -> bool {
    RecommendedWatcher::kind() == WatcherKind::Fsevent
}

pub(super) struct NativeWatch {
    pub(super) paths: Arc<Paths>,
    _watcher: RecommendedWatcher,
}

#[derive(PartialEq, Eq)]
pub(super) struct Paths {
    checkout: PathBuf,
    local_git: Option<(u64, u64)>,
    local_branch: Option<Branch>,
    linked: Option<Linked>,
}

#[derive(PartialEq, Eq)]
struct Linked {
    layout: GitLayout,
    branch: Option<Branch>,
}

#[derive(PartialEq, Eq)]
struct Branch {
    packed_refs: Option<PathBuf>,
    loose_refs: Vec<LooseRef>,
}

#[derive(PartialEq, Eq)]
struct LooseRef {
    path: PathBuf,
    directory: PathBuf,
    directory_identity: (u64, u64),
}

impl Branch {
    fn discover(layout: &GitLayout) -> Option<Self> {
        let admin = ConfinedDirectory::open(&layout.admin).ok()?;
        let mut contents = admin
            .read_unaliased(Path::new("HEAD"), MAX_GIT_LINK_BYTES)
            .ok()?;
        let common = ConfinedDirectory::open(&layout.common).ok()?;
        let mut loose_refs = Vec::<LooseRef>::new();
        let mut packed_refs = None;
        for _ in 0..MAX_LOOSE_REF_CHAIN {
            let Some((relative, private)) = symbolic_ref(&contents) else {
                break;
            };
            let (root, identity, directory) = if private {
                (&layout.admin, layout.admin_identity, &admin)
            } else {
                (&layout.common, layout.common_identity, &common)
            };
            let Some(reference) = LooseRef::discover(root, identity, &relative) else {
                break;
            };
            if loose_refs
                .iter()
                .any(|current| current.path == reference.path)
            {
                break;
            }
            if !private {
                packed_refs.get_or_insert_with(|| layout.common.join("packed-refs"));
            }
            loose_refs.push(reference);
            // A packed or unborn target has no loose file but still needs its watch.
            let Ok(next) = directory.read_unaliased(&relative, MAX_GIT_LINK_BYTES) else {
                break;
            };
            contents = next;
        }
        (!loose_refs.is_empty()).then_some(Self {
            packed_refs,
            loose_refs,
        })
    }

    fn invalidates(&self, path: &Path) -> bool {
        self.packed_refs.as_deref() == Some(path)
            || self.loose_refs.iter().any(|reference| {
                path.starts_with(&reference.directory) && reference.path.starts_with(path)
            })
    }
}

fn symbolic_ref(contents: &[u8]) -> Option<(PathBuf, bool)> {
    let name = contents.trim_ascii_end().strip_prefix(b"ref: ")?;
    if !name.starts_with(b"refs/") {
        return None;
    }
    let name = gix::refs::FullName::try_from(name.as_bstr()).ok()?;
    let private = name
        .category()
        .is_some_and(|category| category.is_worktree_private());
    Some((name.to_path().ok()?.to_path_buf(), private))
}

impl LooseRef {
    fn discover(root: &Path, identity: (u64, u64), relative: &Path) -> Option<Self> {
        let parent = relative.parent()?;
        if parent.components().count() > MAX_GIT_METADATA_DEPTH {
            return None;
        }

        // A packed or unborn branch may have no loose directory. Watch its
        // nearest existing ancestor and replan when Git creates the next one.
        let mut directory = root.to_owned();
        let mut directory_identity = identity;
        for component in parent.components() {
            let child = directory.join(component);
            let Some(identity) = real_directory(&child).ok()? else {
                break;
            };
            directory = child;
            directory_identity = identity;
        }
        Some(Self {
            path: root.join(relative),
            directory,
            directory_identity,
        })
    }
}

impl Paths {
    pub(super) fn discover(root: &Path) -> Self {
        Self::discover_with_local_refs(root, RecommendedWatcher::kind() != WatcherKind::Fsevent)
    }

    fn discover_with_local_refs(root: &Path, watch_local_refs: bool) -> Self {
        let git = root.join(DOT_GIT);
        let metadata = fs::symlink_metadata(&git).ok();
        let local_git = metadata
            .as_ref()
            .filter(|metadata| metadata.is_dir())
            .map(|metadata| (metadata.dev(), metadata.ino()));
        let local_branch = if watch_local_refs && let Some(identity) = local_git {
            Branch::discover(&GitLayout {
                admin: git.clone(),
                common: git,
                admin_identity: identity,
                common_identity: identity,
            })
        } else {
            None
        };
        let linked = metadata
            .filter(|metadata| metadata.is_file())
            .and_then(|_| git_layout(root, true).ok().flatten())
            .map(|layout| Linked {
                branch: Branch::discover(&layout),
                layout,
            });
        Self {
            checkout: root.to_owned(),
            local_git,
            local_branch,
            linked,
        }
    }

    fn local_git_directories(&self) -> BTreeSet<PathBuf> {
        let mut directories = BTreeSet::new();
        if self.local_git.is_some() {
            directories.insert(self.checkout.join(DOT_GIT));
        }
        if let Some(branch) = &self.local_branch {
            directories.extend(
                branch
                    .loose_refs
                    .iter()
                    .map(|reference| reference.directory.clone()),
            );
        }
        directories
    }

    pub(super) fn open(
        self: Arc<Self>,
        invalidation: watch::Sender<u64>,
    ) -> notify::Result<NativeWatch> {
        let scope = Arc::clone(&self);
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                if scope.invalidates(event) {
                    invalidation.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
                }
            },
            Config::default().with_follow_symlinks(false),
        )?;
        let mut paths = watcher.paths_mut();
        if RecommendedWatcher::kind() == WatcherKind::Fsevent {
            // FSEvents observes a subtree from one registration. Other Unix
            // backends can allocate one watch per directory in recursive mode.
            paths.add(&self.checkout, RecursiveMode::Recursive)?;
        } else {
            paths.add(&self.checkout, RecursiveMode::NonRecursive)?;
            for directory in self.local_git_directories() {
                paths.add(&directory, RecursiveMode::NonRecursive)?;
            }
        }
        if let Some(linked) = &self.linked {
            let mut directories = BTreeSet::from([linked.layout.admin.as_path()]);
            if let Some(branch) = &linked.branch {
                directories.extend(branch.packed_refs.as_deref().and_then(Path::parent));
                directories.extend(
                    branch
                        .loose_refs
                        .iter()
                        .map(|reference| reference.directory.as_path()),
                );
            }
            for directory in directories {
                paths.add(directory, RecursiveMode::NonRecursive)?;
            }
        }
        paths.commit()?;
        if Self::discover(&self.checkout) != *self {
            return Err(notify::Error::generic("Git checkout watch scope changed"));
        }
        Ok(NativeWatch {
            paths: self,
            _watcher: watcher,
        })
    }

    fn invalidates(&self, event: notify::Result<Event>) -> bool {
        let Ok(event) = event else {
            return true;
        };
        event.need_rescan()
            || event.paths.is_empty()
            || (!event.kind.is_access()
                && event.paths.iter().any(|path| {
                    path.starts_with(&self.checkout)
                        || self.linked.as_ref().is_some_and(|linked| {
                            path.starts_with(&linked.layout.admin)
                                || linked
                                    .branch
                                    .as_ref()
                                    .is_some_and(|branch| branch.invalidates(path))
                        })
                }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::{
        EventKind,
        event::{AccessKind, Flag},
    };

    #[test]
    fn symbolic_targets_stay_in_the_current_worktree_and_shared_refs() {
        for (target, private) in [
            (b"ref: refs/remotes/origin/main\n".as_slice(), false),
            (b"ref: refs/worktree/target\n", true),
            (b"ref: refs/bisect/target\n", true),
            (b"ref: refs/rewritten/target\n", true),
        ] {
            assert_eq!(symbolic_ref(target).unwrap().1, private);
        }
        assert!(symbolic_ref(b"ref: main-worktree/HEAD\n").is_none());
        assert!(symbolic_ref(b"ref: worktrees/sibling/refs/worktree/target\n").is_none());
        assert!(symbolic_ref(b"ref: refs/../HEAD\n").is_none());
    }

    #[test]
    fn primary_nonrecursive_scope_replans_for_nested_branch_directories() {
        let (_fixture, checkout) = crate::repository::tests::fixture();
        let git = checkout.join(DOT_GIT);
        fs::create_dir(&git).unwrap();
        fs::write(git.join("HEAD"), b"ref: refs/heads/team/current\n").unwrap();

        let unborn = Paths::discover_with_local_refs(&checkout, true);
        assert_eq!(
            unborn.local_git_directories(),
            BTreeSet::from([git.clone()])
        );

        let branch_parent = git.join("refs/heads/team");
        fs::create_dir_all(&branch_parent).unwrap();
        let created = Paths::discover_with_local_refs(&checkout, true);
        assert!(unborn != created);
        assert_eq!(
            created.local_git_directories(),
            BTreeSet::from([git.clone(), branch_parent.clone()])
        );
        fs::rename(&branch_parent, git.join("retired-team")).unwrap();
        fs::create_dir(&branch_parent).unwrap();
        let replaced = Paths::discover_with_local_refs(&checkout, true);
        assert!(created != replaced);
        assert_eq!(
            replaced.local_git_directories(),
            created.local_git_directories()
        );
    }

    #[test]
    fn overflow_and_backend_errors_invalidate_the_entire_checkout() {
        let paths = Paths {
            checkout: PathBuf::from("/fixture/checkout"),
            local_git: None,
            local_branch: None,
            linked: None,
        };
        assert!(paths.invalidates(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan))));
        assert!(paths.invalidates(Err(notify::Error::generic("fixture"))));
        assert!(!paths.invalidates(Ok(
            Event::new(EventKind::Any).add_path(paths.checkout.with_file_name("checkout-other"))
        )));
        assert!(!paths.invalidates(Ok(
            Event::new(EventKind::Access(AccessKind::Any)).add_path(paths.checkout.join("file"))
        )));
    }

    #[test]
    fn linked_events_ignore_sibling_registrations_and_unrelated_common_metadata() {
        let root = PathBuf::from("/fixture/linked");
        let common = PathBuf::from("/fixture/primary/.git");
        let admin = common.join("worktrees/linked");
        let refs = common.join("refs/heads/team");
        let aliases = common.join("refs/heads/scope");
        let paths = Paths {
            checkout: root.clone(),
            local_git: None,
            local_branch: None,
            linked: Some(Linked {
                layout: GitLayout {
                    admin: admin.clone(),
                    common: common.clone(),
                    admin_identity: (1, 2),
                    common_identity: (1, 3),
                },
                branch: Some(Branch {
                    packed_refs: Some(common.join("packed-refs")),
                    loose_refs: vec![
                        LooseRef {
                            path: refs.join("current"),
                            directory: refs.clone(),
                            directory_identity: (1, 4),
                        },
                        LooseRef {
                            path: aliases.join("alias"),
                            directory: aliases.clone(),
                            directory_identity: (1, 5),
                        },
                    ],
                }),
            }),
        };
        for path in [
            admin.join("index"),
            admin.join("HEAD"),
            root.join("file"),
            common.join("packed-refs"),
            refs.join("current"),
            aliases.join("alias"),
        ] {
            assert!(paths.invalidates(Ok(Event::new(EventKind::Any).add_path(path))));
        }
        for path in [
            common.join("worktrees/linked-other/index"),
            common.join("config"),
            refs.join("other"),
            aliases.join("other"),
        ] {
            assert!(!paths.invalidates(Ok(Event::new(EventKind::Any).add_path(path))));
        }
    }
}
