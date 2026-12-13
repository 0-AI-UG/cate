//! Durable worktree creation from a private Git stage. Each final rename
//! starts from a separately verified copy on that destination's filesystem.

use super::super::{
    MAX_GIT_LINK_BYTES, RepositoryRead,
    comparison::commit_id,
    pull_request::{GitHubCredential, VerifiedPullRequest},
    read_exact_path,
};
use super::{
    stage::{PrRemote, Stage, ownership as stage_ownership, stage, stage_pull_request},
    *,
};
use cate_foundation::{
    ConfinedDirectory, ConfinedDirectoryPublisher, ConfinedFileWriter, DirectoryCopyLimits,
    StoreError,
};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const CREATION_JOURNAL: &str = "worktree-creation.json";
const MANAGED_ROOT: &str = ".cate/worktrees";
const GIT_WORKTREES: &str = "worktrees";
const STAGING_CHECKOUT_PARENT: &str = ".cate/worktree-staging";
const STAGING_ADMIN_PARENT: &str = ".cate-worktree-staging";
const STAGED_ADMIN_PARENT: &str = "bare/worktrees";
const STAGED_NAME: &str = "checkout";
const COPY_LIMITS: DirectoryCopyLimits = DirectoryCopyLimits {
    max_entries: super::super::MAX_GIT_METADATA_ENTRIES + 64,
    max_bytes: 512 * 1024 * 1024,
    max_depth: super::super::MAX_GIT_METADATA_DEPTH,
};
type DirectoryId = (u64, u64);
mod pr_branch;
use pr_branch::PrBranch;

pub(crate) struct PublishedWorktree(cate_model::WorktreeId, cate_model::Worktree, bool);

impl PublishedWorktree {
    /// The Ready record of an adopted checkout at `path`.
    pub(super) fn adopted(id: cate_model::WorktreeId, path: String) -> Self {
        Self(
            id,
            cate_model::Worktree {
                path,
                color: String::new(),
                label: None,
                pr_number: None,
                status: cate_model::WorktreeStatus::Ready,
            },
            false,
        )
    }

    /// With the name it shows and the pull request it checks out.
    pub(super) fn described(mut self, label: Option<String>, pull_request: Option<u32>) -> Self {
        self.1.label = label;
        self.1.pr_number = pull_request;
        self
    }

    /// The retirement of the adopted record `worktree` with `id`.
    pub(super) fn retired(id: cate_model::WorktreeId, worktree: cate_model::Worktree) -> Self {
        Self(id, worktree, true)
    }

    /// The record to publish into `document`. Its color is chosen here, by
    /// the document owner: a recorded identity keeps its color, and a new
    /// one takes the next free palette color (legacy `pickWorktreeColor`).
    pub(crate) fn into_document_record(
        self,
        document: &cate_model::Document,
    ) -> (cate_model::WorktreeId, cate_model::Worktree, bool) {
        let Self(id, mut worktree, archived) = self;
        worktree.color = match document.worktrees.get(&id) {
            Some(current) => current.color.clone(),
            None => document.pick_worktree_color().into(),
        };
        (id, worktree, archived)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Creations {
    intents: Vec<Intent>,
    #[serde(default)]
    registration_repair: Option<registration_parent::Repair>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    name: String,
    commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull_request: Option<VerifiedPullRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pr_branch: Option<PrBranch>,
    token: String,
    stage: DirectoryId,
    scope: Scope,
    source_registration: DirectoryId,
    source_checkout: DirectoryId,
    prepared_registration: Option<DirectoryId>,
    prepared_checkout: Option<DirectoryId>,
    phase: Phase,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    root: FilePath,
    common: FilePath,
    root_id: DirectoryId,
    common_id: DirectoryId,
    checkout_parent: DirectoryId,
    registration_parent: DirectoryId,
    checkout_staging: DirectoryId,
    registration_staging: DirectoryId,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Prepared,
    RegistrationPublished,
    Ready,
}

struct Destinations {
    checkout: ConfinedDirectoryPublisher,
    registration: Option<ConfinedDirectoryPublisher>,
    checkout_staging: ConfinedDirectoryPublisher,
    registration_staging: ConfinedDirectoryPublisher,
    common: PathBuf,
    common_directory: ConfinedDirectoryPublisher,
    scope: Scope,
}

impl Destinations {
    fn open(
        repository: &RepositoryRead<'_>,
        root_id: DirectoryId,
        create_parents: bool,
    ) -> Result<Self, RpcError> {
        Self::open_scopes(repository, root_id, create_parents, false)
    }

    fn open_archive(
        repository: &RepositoryRead<'_>,
        root_id: DirectoryId,
    ) -> Result<Self, RpcError> {
        Self::open_scopes(repository, root_id, false, true)
    }

    fn open_scopes(
        repository: &RepositoryRead<'_>,
        root_id: DirectoryId,
        create_parents: bool,
        allow_absent_registration: bool,
    ) -> Result<Self, RpcError> {
        let root = repository.root;
        let common = &repository.layout.common;
        let common_id = repository.layout.common_identity;
        let project = ConfinedFileWriter::open_matching(root, root_id).map_err(fs_error)?;
        let git = ConfinedFileWriter::open_matching(common, common_id).map_err(fs_error)?;
        let checkout_parent = Path::new(MANAGED_ROOT);
        let registration_parent = Path::new(GIT_WORKTREES);
        let checkout_staging_path = Path::new(STAGING_CHECKOUT_PARENT);
        let registration_staging_path = Path::new(STAGING_ADMIN_PARENT);
        if create_parents {
            project
                .ensure_directories(checkout_parent)
                .map_err(fs_error)?;
            git.ensure_directories(registration_parent)
                .map_err(fs_error)?;
            project
                .ensure_directories(checkout_staging_path)
                .map_err(fs_error)?;
            git.ensure_directories(registration_staging_path)
                .map_err(fs_error)?;
        }
        let checkout = project
            .open_directory_publisher(checkout_parent)
            .map_err(fs_error)?;
        let common_directory = git
            .open_directory_publisher(Path::new("."))
            .map_err(fs_error)?;
        let registration = match git.open_directory_publisher(registration_parent) {
            Ok(registration) => Some(registration),
            Err(cause)
                if allow_absent_registration
                    && cause.kind() == io::ErrorKind::NotFound
                    && common_directory
                        .child_directory_identity(OsStr::new(GIT_WORKTREES))
                        .map_err(fs_error)?
                        .is_none() =>
            {
                None
            }
            Err(cause) => return Err(fs_error(cause)),
        };
        let checkout_staging = project
            .open_directory_publisher(checkout_staging_path)
            .map_err(fs_error)?;
        let registration_staging = git
            .open_directory_publisher(registration_staging_path)
            .map_err(fs_error)?;
        let scope = Scope {
            root: native(root.as_os_str()).ok_or_else(unverifiable)?,
            common: native(common.as_os_str()).ok_or_else(unverifiable)?,
            root_id,
            common_id,
            checkout_parent: checkout.identity().map_err(fs_error)?,
            registration_parent: registration
                .as_ref()
                .map(ConfinedDirectoryPublisher::identity)
                .transpose()
                .map_err(fs_error)?
                .unwrap_or_default(),
            checkout_staging: checkout_staging.identity().map_err(fs_error)?,
            registration_staging: registration_staging.identity().map_err(fs_error)?,
        };
        if scope.checkout_parent.0 != scope.checkout_staging.0
            || (registration.is_some()
                && scope.registration_parent.0 != scope.registration_staging.0)
        {
            return Err(error(
                RpcErrorCode::Conflict,
                "Git worktree staging parent is on a different filesystem from its destination",
            ));
        }
        repository.verify()?;
        Ok(Self {
            checkout,
            registration,
            checkout_staging,
            registration_staging,
            common: common.clone(),
            common_directory,
            scope,
        })
    }

    fn check_scope(&self, intent: &Intent) -> Result<(), RpcError> {
        self.registration()?;
        if self.scope != intent.scope {
            return Err(conflict());
        }
        Ok(())
    }

    fn registration(&self) -> Result<&ConfinedDirectoryPublisher, RpcError> {
        self.registration.as_ref().ok_or_else(conflict)
    }

    fn check_archive_scope(&self, intent: &Intent) -> Result<(), RpcError> {
        if self.registration.is_some() {
            return self.check_scope(intent);
        }
        let mut anchored = intent.scope.clone();
        anchored.registration_parent = DirectoryId::default();
        if anchored != self.scope
            || self
                .common_directory
                .child_directory_identity(OsStr::new(GIT_WORKTREES))
                .map_err(fs_error)?
                .is_some()
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn registration_child_identity(&self, name: &OsStr) -> Result<Option<DirectoryId>, RpcError> {
        if let Some(registration) = &self.registration {
            return registration
                .child_directory_identity(name)
                .map_err(fs_error);
        }
        if self
            .common_directory
            .child_directory_identity(OsStr::new(GIT_WORKTREES))
            .map_err(fs_error)?
            .is_some()
        {
            return Err(conflict());
        }
        Ok(None)
    }
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn valid_creations(state: &Creations) -> bool {
    let mut names = BTreeSet::new();
    let mut tokens = BTreeSet::new();
    let mut branches = BTreeSet::new();
    state
        .registration_repair
        .as_ref()
        .is_none_or(registration_parent::Repair::valid)
        && state.intents.len() <= MAX_LINKED_WORKTREES
        && state.intents.iter().all(|record| {
            valid_name(&record.name)
                && names.insert(&record.name)
                && gix::ObjectId::from_hex(record.commit.as_bytes()).is_ok()
                && record
                    .pull_request
                    .as_ref()
                    .is_none_or(|proof| proof.valid_for_commit(&record.commit))
                && record.pr_branch.as_ref().is_none_or(|branch| {
                    branches.insert(branch.reference())
                        && record
                            .pull_request
                            .as_ref()
                            .is_some_and(|proof| branch.valid(proof.number(), &record.commit))
                })
                && record.token.len() == 32
                && record.token.bytes().all(|byte| byte.is_ascii_hexdigit())
                && tokens.insert(&record.token)
                && record
                    .prepared_registration
                    .is_none_or(|id| id.0 == record.scope.registration_parent.0)
                && record
                    .prepared_checkout
                    .is_none_or(|id| id.0 == record.scope.checkout_parent.0)
                && (record.phase == Phase::Prepared
                    || record.prepared_registration.is_some() && record.prepared_checkout.is_some())
                && [&record.scope.root, &record.scope.common]
                    .iter()
                    .all(|path| {
                        crate::workspace::native_path((*path).clone())
                            .is_ok_and(|path| path.is_absolute())
                    })
        })
}

fn load_creations(storage: &Path) -> Result<(JsonStore<Creations>, Creations), RpcError> {
    let mut store = JsonStore::new(
        &storage.join(CREATION_JOURNAL),
        MAX_JOURNAL_BYTES,
        valid_creations,
    )
    .map_err(|_| journal_error())?;
    let records = store
        .load_strict()
        .map_err(|_| journal_error())?
        .unwrap_or_default();
    Ok((store, records))
}

pub(super) fn registered(storage: &Path, registration: &FilePath) -> Result<bool, RpcError> {
    let FilePath::Utf8(name) = registration else {
        return Ok(false);
    };
    let (_, state) = load_creations(storage)?;
    Ok(state.intents.iter().any(|intent| &intent.name == name))
}

pub(super) fn owned_generation(
    root: &Path,
    storage: &Path,
    registration: &FilePath,
    identity: &Identity,
) -> Result<Option<String>, RpcError> {
    let (_, state) = load_creations(storage)?;
    let root_identity = directory_id(root)?;
    let FilePath::Utf8(name) = registration else {
        return Ok(None);
    };
    Ok(state
        .intents
        .into_iter()
        .find(|intent| {
            intent.name == *name
                && intent.phase == Phase::Ready
                && intent.scope.root_id == root_identity
                && matches_prepared_identity(intent, identity)
        })
        .map(|intent| intent.token))
}

fn matches_prepared_identity(intent: &Intent, identity: &Identity) -> bool {
    Some(identity.checkout) == intent.prepared_checkout
        && Some(identity.registration) == intent.prepared_registration
}

pub(super) fn records(
    root: &Path,
    storage: &Path,
    linked: &[LinkedWorktree],
) -> Result<Vec<WorktreeRecord>, RpcError> {
    let (_, state) = load_creations(storage)?;
    let root_identity = directory_id(root)?;
    Ok(state
        .intents
        .into_iter()
        .map(|intent| {
            let registration = FilePath::Utf8(intent.name.clone());
            if intent.phase != Phase::Ready {
                return WorktreeRecord::Creating { registration };
            }
            let ready = root_identity == intent.scope.root_id
                && linked
                    .iter()
                    .find(|entry| entry.registration == registration)
                    .and_then(|entry| verified_identity(root, entry).ok())
                    .is_some_and(|identity| matches_prepared_identity(&intent, &identity));
            if ready {
                WorktreeRecord::Managed { registration }
            } else {
                WorktreeRecord::Stale { registration }
            }
        })
        .collect())
}

struct PullRequestCheckout {
    proof: VerifiedPullRequest,
    remote: PrRemote,
}

fn prepare(
    root: &Path,
    storage: &Path,
    name: &str,
    commit: &str,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
    pull_request: Option<PullRequestCheckout>,
) -> Result<(), RpcError> {
    if !valid_name(name) {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid Git worktree name",
        ));
    }
    let (_, adoptions) = load(storage)?;
    let registration = FilePath::Utf8(name.into());
    if adoptions
        .adopted
        .iter()
        .any(|entry| entry.registration == registration)
    {
        return Err(conflict());
    }
    let commit = gix::ObjectId::from_hex(commit.as_bytes())
        .map_err(|_| {
            error(
                RpcErrorCode::InvalidRequest,
                "expected a full Git commit ID",
            )
        })?
        .to_string();
    let verified_repository = pull_request
        .as_ref()
        .map(|pull_request| {
            let repository = repository(root, workspace_identity)?;
            pull_request.proof.verify_origin(&repository)?;
            Ok::<_, RpcError>(repository)
        })
        .transpose()?;
    registration_parent::recover_pending(root, storage, workspace_identity)?;
    let (_, records) = load_creations(storage)?;
    if let Some(existing) = records.intents.iter().find(|entry| entry.name == name) {
        return if commit == existing.commit
            && pull_request.as_ref().map(|request| &request.proof) == existing.pull_request.as_ref()
        {
            Ok(())
        } else {
            Err(conflict())
        };
    }
    if records.intents.len() >= MAX_LINKED_WORKTREES {
        return Err(error(
            RpcErrorCode::ResourceExhausted,
            "Git worktree creation limit reached",
        ));
    }

    let repository = match verified_repository {
        Some(repository) => repository,
        None => repository(root, workspace_identity)?,
    };
    let mut staged = if let Some(request) = &pull_request {
        stage_pull_request(
            &repository,
            storage,
            &request.proof,
            &request.remote,
            cancelled,
        )?
    } else {
        stage(&repository, storage, &commit, cancelled)?
    };
    check_cancelled(cancelled)?;
    let dest =
        match removal::archive_destinations(&repository, storage, &records, workspace_identity)? {
            Some(dest) => dest,
            None => Destinations::open(&repository, workspace_identity, true)?,
        };
    let leaf = OsStr::new(name);
    if dest
        .checkout
        .child_directory_identity(leaf)
        .map_err(fs_error)?
        .is_some()
        || dest
            .registration()?
            .child_directory_identity(leaf)
            .map_err(fs_error)?
            .is_some()
    {
        return Err(conflict());
    }
    let source_registration = directory_id(&staged.registration())?;
    let source_checkout = directory_id(&staged.checkout())?;
    let registered_path = dest.common.join(GIT_WORKTREES).join(name);
    let checkout_path = root.join(MANAGED_ROOT).join(name);
    let pr_branch = pull_request
        .as_ref()
        .map(|request| {
            let reserved = records
                .intents
                .iter()
                .filter_map(|intent| intent.pr_branch.as_ref().map(PrBranch::reference))
                .collect();
            PrBranch::select(&repository, request.proof.number(), &commit, &reserved)
        })
        .transpose()?;
    if let Some(branch) = &pr_branch {
        let path = staged.registration().join("HEAD");
        fs::write(&path, format!("{}\n", branch.head())).map_err(fs_error)?;
        File::open(&path)
            .and_then(|file| file.sync_all())
            .map_err(fs_error)?;
    }
    repoint(&staged, &checkout_path, &registered_path)?;
    check_cancelled(cancelled)?;
    if let Some(request) = &pull_request {
        request.proof.verify_origin(&repository)?;
    }
    let (mut store, mut records) = load_creations(storage)?;
    records.intents.push(Intent {
        name: name.to_owned(),
        commit,
        pull_request: pull_request.map(|request| request.proof),
        pr_branch,
        token: staged.token.clone(),
        stage: staged.identity,
        scope: dest.scope,
        source_registration,
        source_checkout,
        prepared_registration: None,
        prepared_checkout: None,
        phase: Phase::Prepared,
    });
    match store.save(&records) {
        Ok(()) => staged.retain(),
        Err(StoreError::DurabilityUnknown(_)) => {
            staged.retain();
            return Err(journal_error());
        }
        Err(_) => return Err(journal_error()),
    }
    Ok(())
}

fn repoint(stage: &Stage, checkout: &Path, registration: &Path) -> Result<(), RpcError> {
    let link = |prefix: &[u8], path: &Path| -> Result<Vec<u8>, RpcError> {
        let native = path.as_os_str().as_bytes();
        if native.len() + prefix.len() + 1 > MAX_GIT_LINK_BYTES
            || native.iter().any(|byte| matches!(byte, b'\r' | b'\n'))
        {
            return Err(error(
                RpcErrorCode::Conflict,
                "Git worktree path cannot be represented",
            ));
        }
        Ok([prefix, native, b"\n"].concat())
    };
    let gitfile = link(b"gitdir: ", registration)?;
    let gitdir = link(b"", &checkout.join(".git"))?;
    fs::write(stage.checkout().join(".git"), gitfile).map_err(fs_error)?;
    fs::write(stage.registration().join("gitdir"), gitdir).map_err(fs_error)?;
    sync_tree(&stage.checkout()).map_err(fs_error)?;
    sync_tree(&stage.registration()).map_err(fs_error)?;
    let admin_parent = stage
        .registration()
        .parent()
        .expect("staged registrations")
        .to_owned();
    sync_directory(&admin_parent).map_err(fs_error)?;
    sync_directory(admin_parent.parent().expect("staged bare repository")).map_err(fs_error)?;
    sync_directory(&stage.directory).map_err(fs_error)?;
    sync_directory(stage.directory.parent().expect("private storage")).map_err(fs_error)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Git's bounded private checkout supplies only ordinary files, directories
/// and tracked links. Symlinks are synced through the containing directory.
fn sync_tree(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            File::open(entry.path())?.sync_all()?;
        } else if !kind.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected staged entry",
            ));
        }
    }
    sync_directory(path)
}

fn stage_path(storage: &Path, intent: &Intent) -> PathBuf {
    stage_ownership::path(storage, &intent.token)
}

fn directory_id(path: &Path) -> Result<DirectoryId, RpcError> {
    real_directory(path).map_err(fs_error)?.ok_or_else(conflict)
}

fn repository(
    root: &Path,
    workspace_identity: DirectoryId,
) -> Result<RepositoryRead<'_>, RpcError> {
    ConfinedFileWriter::open_matching(root, workspace_identity).map_err(fs_error)?;
    RepositoryRead::open(root)?
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git repository is unavailable"))
}

fn prepare_copy(
    intent: &Intent,
    storage: &Path,
    source_parent: &Path,
    source_identity: DirectoryId,
    destination: &ConfinedDirectoryPublisher,
    cancelled: &AtomicBool,
) -> Result<DirectoryId, RpcError> {
    let stage = ConfinedFileWriter::open_matching(&stage_path(storage, intent), intent.stage)
        .map_err(fs_error)?;
    let source = stage
        .open_directory_publisher(source_parent)
        .map_err(fs_error)?;
    let name = OsStr::new(&intent.token);
    let staged = OsStr::new(STAGED_NAME);
    let result = if destination
        .child_directory_identity(name)
        .map_err(fs_error)?
        .is_some()
    {
        destination.confirm_staged_copy(
            name,
            &source,
            staged,
            source_identity,
            COPY_LIMITS,
            cancelled,
        )
    } else {
        destination.prepare_staged_copy(
            name,
            &source,
            staged,
            source_identity,
            COPY_LIMITS,
            cancelled,
        )
    };
    check_cancelled(cancelled)?;
    result.map_err(fs_error)
}

fn prepare_copies(
    store: &mut JsonStore<Creations>,
    state: &mut Creations,
    index: usize,
    storage: &Path,
    dest: &Destinations,
    cancelled: &AtomicBool,
) -> Result<(), RpcError> {
    let intent = &state.intents[index];
    if intent.prepared_registration.is_none() {
        let id = prepare_copy(
            intent,
            storage,
            Path::new(STAGED_ADMIN_PARENT),
            intent.source_registration,
            &dest.registration_staging,
            cancelled,
        )?;
        state.intents[index].prepared_registration = Some(id);
        store.save(state).map_err(|_| journal_error())?;
    }
    let intent = &state.intents[index];
    if intent.prepared_checkout.is_none() {
        let id = prepare_copy(
            intent,
            storage,
            Path::new("."),
            intent.source_checkout,
            &dest.checkout_staging,
            cancelled,
        )?;
        state.intents[index].prepared_checkout = Some(id);
        store.save(state).map_err(|_| journal_error())?;
    }
    Ok(())
}

fn publish_one(
    dest: &ConfinedDirectoryPublisher,
    source: &ConfinedDirectoryPublisher,
    intent: &Intent,
    expected: DirectoryId,
) -> Result<(), RpcError> {
    let name = OsStr::new(&intent.name);
    let staged = OsStr::new(&intent.token);
    match dest.child_directory_identity(name).map_err(fs_error)? {
        Some(current) if current == expected => dest
            .confirm_publication(name, source, staged, expected)
            .map_err(fs_error),
        Some(_) => Err(conflict()),
        None => dest
            .publish(name, source, staged, expected)
            .map_err(fs_error),
    }
}

fn ready_checkout(
    root: &Path,
    dest: &Destinations,
    intent: &Intent,
) -> Result<LinkedWorktree, RpcError> {
    let checkout_identity = intent.prepared_checkout.ok_or_else(conflict)?;
    let registration_identity = intent.prepared_registration.ok_or_else(conflict)?;
    let name = OsStr::new(&intent.name);
    if dest
        .checkout
        .child_directory_identity(name)
        .map_err(fs_error)?
        != Some(checkout_identity)
        || dest
            .registration()?
            .child_directory_identity(name)
            .map_err(fs_error)?
            != Some(registration_identity)
    {
        return Err(conflict());
    }
    let expected = root.join(MANAGED_ROOT).join(name);
    let admin = dest.common.join(GIT_WORKTREES).join(name);
    let registered = checkout(&admin, &dest.common).map_err(fs_error)?;
    if !matches!(registered,
        RegisteredCheckout::Ready { root, identity } if root == expected && identity == checkout_identity)
    {
        return Err(conflict());
    }
    let locked = match fs::symlink_metadata(admin.join("locked")) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(fs_error(error)),
    };
    if dest
        .checkout
        .child_directory_identity(name)
        .map_err(fs_error)?
        != Some(checkout_identity)
        || dest
            .registration()?
            .child_directory_identity(name)
            .map_err(fs_error)?
            != Some(registration_identity)
    {
        return Err(conflict());
    }
    Ok(LinkedWorktree {
        registration: FilePath::Utf8(intent.name.clone()),
        locked,
        checkout: LinkedCheckout::Ready {
            path: native(expected.as_os_str()).ok_or_else(unverifiable)?,
        },
        observation: Some(super::super::worktree_observation(
            registration_identity,
            checkout_identity,
            &expected,
        )),
    })
}

fn verify_pending_registration(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    intent: &Intent,
) -> Result<(), RpcError> {
    let path = dest.common.join(GIT_WORKTREES).join(&intent.name);
    let expected = intent.prepared_registration.ok_or_else(conflict)?;
    if directory_id(&path)? != expected {
        return Err(conflict());
    }
    let registration = ConfinedDirectory::open(&path).map_err(fs_error)?;
    let lock = read_exact_path(&registration, Path::new("locked")).map_err(fs_error)?;
    let head = read_exact_path(&registration, Path::new("HEAD")).map_err(fs_error)?;
    if lock.strip_suffix(b"\n").unwrap_or(&lock)
        != format!("Cate worktree {}", intent.token).as_bytes()
        || head.strip_suffix(b"\n").unwrap_or(&head) != intent.head().as_bytes()
        || directory_id(&path)? != expected
    {
        return Err(conflict());
    }
    if let Some(branch) = &intent.pr_branch {
        branch.verify_tip(repository, &intent.commit)?;
    }
    Ok(())
}

impl Intent {
    fn head(&self) -> String {
        self.pr_branch
            .as_ref()
            .map_or_else(|| self.commit.clone(), PrBranch::head)
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), RpcError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(error(
            RpcErrorCode::Gone,
            "Git worktree operation was interrupted",
        ));
    }
    Ok(())
}

fn reconcile(
    root: &Path,
    storage: &Path,
    name: &str,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<LinkedWorktree, RpcError> {
    check_cancelled(cancelled)?;
    let (mut store, mut state) = load_creations(storage)?;
    let index = state
        .intents
        .iter()
        .position(|intent| intent.name == name)
        .ok_or_else(|| error(RpcErrorCode::Gone, "Git worktree creation is unavailable"))?;
    let repository = repository(root, workspace_identity)?;
    let dest = Destinations::open(&repository, workspace_identity, false)?;
    let intent = &state.intents[index];
    dest.check_scope(intent)?;
    let _branch_lock = if intent.phase != Phase::Ready {
        commit_id(&repository.repo, &intent.commit)?;
        intent
            .pr_branch
            .as_ref()
            .map(|branch| branch.lock(&repository, &intent.token))
            .transpose()?
    } else {
        None
    };
    if intent.phase == Phase::Prepared {
        if let Some(current) = dest
            .checkout
            .child_directory_identity(OsStr::new(&intent.name))
            .map_err(fs_error)?
            && Some(current) != intent.prepared_checkout
        {
            return Err(conflict());
        }
        if let Some(current) = dest
            .registration()?
            .child_directory_identity(OsStr::new(&intent.name))
            .map_err(fs_error)?
            && Some(current) != intent.prepared_registration
        {
            return Err(conflict());
        }
        prepare_copies(&mut store, &mut state, index, storage, &dest, cancelled)?;
        check_cancelled(cancelled)?;
        let intent = &state.intents[index];
        publish_one(
            dest.registration()?,
            &dest.registration_staging,
            intent,
            intent.prepared_registration.ok_or_else(conflict)?,
        )?;
        if let Some(branch) = &intent.pr_branch {
            branch.publish(&repository, &intent.name, &intent.commit)?;
        }
        verify_pending_registration(&repository, &dest, intent)?;
        state.intents[index].phase = Phase::RegistrationPublished;
        store.save(&state).map_err(|_| journal_error())?;
    }
    check_cancelled(cancelled)?;
    let intent = &state.intents[index];
    let ready = if intent.phase == Phase::RegistrationPublished {
        if let Some(branch) = &intent.pr_branch {
            branch.publish(&repository, &intent.name, &intent.commit)?;
        }
        verify_pending_registration(&repository, &dest, intent)?;
        commit_id(&repository.repo, &intent.commit)?;
        publish_one(
            &dest.checkout,
            &dest.checkout_staging,
            intent,
            intent.prepared_checkout.ok_or_else(conflict)?,
        )?;
        let ready = ready_checkout(root, &dest, intent)?;
        state.intents[index].phase = Phase::Ready;
        store.save(&state).map_err(|_| journal_error())?;
        ready
    } else {
        ready_checkout(root, &dest, intent)?
    };
    if let Some(branch) = &state.intents[index].pr_branch {
        branch.finish(&repository, &state.intents[index].token)?;
    }
    cleanup_private_stage(storage, &state.intents[index])?;
    repository.verify()?;
    Ok(ready)
}

fn cleanup_private_stage(storage: &Path, intent: &Intent) -> Result<(), RpcError> {
    stage_ownership::cleanup(storage, &intent.token, intent.stage).map_err(fs_error)
}

pub(crate) fn create(
    root: &Path,
    storage: &Path,
    name: &str,
    commit: &str,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<LinkedWorktree, RpcError> {
    create_managed(
        root,
        storage,
        name,
        commit,
        cancelled,
        workspace_identity,
        None,
    )
}

fn create_managed(
    root: &Path,
    storage: &Path,
    name: &str,
    commit: &str,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
    pull_request: Option<PullRequestCheckout>,
) -> Result<LinkedWorktree, RpcError> {
    check_cancelled(cancelled)?;
    prepare(
        root,
        storage,
        name,
        commit,
        cancelled,
        workspace_identity,
        pull_request,
    )?;
    let mut ready = reconcile(root, storage, name, cancelled, workspace_identity)?;
    refresh_live_observations(storage, std::slice::from_mut(&mut ready))?;
    Ok(ready)
}

pub(crate) fn create_with_document_record(
    root: &Path,
    storage: &Path,
    name: &str,
    commit: &str,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
    let ready = create(root, storage, name, commit, cancelled, workspace_identity)?;
    let published = document_publication(storage, &ready)?;
    Ok((ready, published))
}

#[cfg(test)]
fn create_pull_request(
    root: &Path,
    storage: &Path,
    name: &str,
    pull_request: VerifiedPullRequest,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
    create_pull_request_with_credential(
        root,
        storage,
        name,
        pull_request,
        cancelled,
        workspace_identity,
        None,
    )
}

pub(crate) fn create_pull_request_with_credential(
    root: &Path,
    storage: &Path,
    name: &str,
    pull_request: VerifiedPullRequest,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
    credential: Option<Arc<GitHubCredential>>,
) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
    let remote = PrRemote::Hosted {
        url: pull_request.git_remote(),
        credential,
    };
    publish_pull_request(
        root,
        storage,
        name,
        PullRequestCheckout {
            proof: pull_request,
            remote,
        },
        cancelled,
        workspace_identity,
    )
}

#[cfg(test)]
fn create_pull_request_from_remote(
    root: &Path,
    storage: &Path,
    name: &str,
    pull_request: VerifiedPullRequest,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
    remote: &Path,
) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
    let url = reqwest::Url::from_file_path(remote).map_err(|_| conflict())?;
    let remote = PrRemote::Fixture(url.into());
    publish_pull_request(
        root,
        storage,
        name,
        PullRequestCheckout {
            proof: pull_request,
            remote,
        },
        cancelled,
        workspace_identity,
    )
}

fn publish_pull_request(
    root: &Path,
    storage: &Path,
    name: &str,
    pull_request: PullRequestCheckout,
    cancelled: &AtomicBool,
    workspace_identity: DirectoryId,
) -> Result<(LinkedWorktree, Option<PublishedWorktree>), RpcError> {
    let commit = pull_request.proof.head().to_owned();
    let ready = create_managed(
        root,
        storage,
        name,
        &commit,
        cancelled,
        workspace_identity,
        Some(pull_request),
    )?;
    let published = document_publication(storage, &ready)?;
    Ok((ready, published))
}

pub(super) fn document_publication(
    storage: &Path,
    linked: &LinkedWorktree,
) -> Result<Option<PublishedWorktree>, RpcError> {
    let FilePath::Utf8(name) = &linked.registration else {
        return Err(conflict());
    };
    let LinkedCheckout::Ready { path } = &linked.checkout else {
        return Err(conflict());
    };
    let FilePath::Utf8(path) = path else {
        return Ok(None);
    };
    if linked.observation.is_none() {
        return Err(conflict());
    }
    let (_, state) = load_creations(storage)?;
    let intent = state
        .intents
        .iter()
        .find(|intent| intent.name == *name && intent.phase == Phase::Ready)
        .ok_or_else(conflict)?;
    document_record(intent, path, false).map(Some)
}

fn document_record(
    intent: &Intent,
    path: &str,
    archived: bool,
) -> Result<PublishedWorktree, RpcError> {
    use cate_model::{Worktree, WorktreeStatus};
    let id = managed_document_id(intent)?;
    Ok(PublishedWorktree(
        id,
        Worktree {
            path: path.to_owned(),
            color: String::new(),
            label: None,
            pr_number: intent
                .pull_request
                .as_ref()
                .map(VerifiedPullRequest::number),
            status: WorktreeStatus::Ready,
        },
        archived,
    ))
}

pub(super) fn recorded(
    storage: &Path,
    registration: &FilePath,
) -> Result<Option<cate_model::WorktreeId>, RpcError> {
    let FilePath::Utf8(name) = registration else {
        return Ok(None);
    };
    let (_, state) = load_creations(storage)?;
    (state.intents.iter())
        .find(|intent| intent.name == *name && intent.phase == Phase::Ready)
        .map(managed_document_id)
        .transpose()
}

fn managed_document_id(intent: &Intent) -> Result<cate_model::WorktreeId, RpcError> {
    cate_model::WorktreeId::new(format!("managed-{}", intent.token)).map_err(|_| journal_error())
}

pub(crate) fn recover(
    root: &Path,
    storage: &Path,
    workspace_identity: DirectoryId,
) -> Result<(), RpcError> {
    registration_parent::recover_pending(root, storage, workspace_identity)?;
    let (_, state) = load_creations(storage)?;
    let cancelled = AtomicBool::new(false);
    let mut failure = None;
    for intent in &state.intents {
        let result = if intent.phase == Phase::Ready {
            (|| {
                if let Some(branch) = &intent.pr_branch {
                    let repository = repository(root, workspace_identity)?;
                    branch.finish(&repository, &intent.token)?;
                }
                cleanup_private_stage(storage, intent)
            })()
        } else {
            reconcile(root, storage, &intent.name, &cancelled, workspace_identity).map(|_| ())
        };
        if let Err(error) = result {
            failure.get_or_insert(error);
        }
    }
    let stage_recovery = stage_ownership::reclaim(storage, |token| {
        state.intents.iter().any(|intent| intent.token == token)
    })
    .map_err(fs_error);
    let removal_recovery = removal::recover_all(root, storage, workspace_identity);
    failure.map_or(stage_recovery.and(removal_recovery), Err)
}

fn fs_error(cause: io::Error) -> RpcError {
    match cause.kind() {
        io::ErrorKind::PermissionDenied => error(
            RpcErrorCode::Unauthorized,
            "Git worktree publication is denied",
        ),
        _ => conflict(),
    }
}

fn conflict() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree destination changed or already exists",
    )
}

fn journal_error() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree creation journal is unavailable",
    )
}

mod registration_parent;
mod removal;
pub(super) use removal::retire;
pub(crate) use removal::{
    archives, recover_document_publications, refresh_live_observations, remove, restore,
    verify_archive,
};
#[cfg(test)]
mod tests;
