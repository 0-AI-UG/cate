//! Git housekeeping may prune the empty worktree registration directory.
//! A prior absence can be repaired without accepting a substituted parent.

use super::*;
use cate_foundation::fill_random;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Repair {
    prior: Scope,
    token: String,
    staged: DirectoryId,
}

impl Repair {
    pub(super) fn valid(&self) -> bool {
        self.token.len() == 32
            && self
                .token
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            && self.staged.0 == self.prior.registration_staging.0
            && self.staged != self.prior.registration_parent
    }

    fn stage_name(&self) -> String {
        format!("parent-{}", self.token)
    }
}

pub(super) fn recreate(
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
) -> Result<(), RpcError> {
    dest.check_archive_scope(creation)?;
    if dest.registration.is_some() {
        return Err(conflict());
    }
    let (mut store, mut state) = load_creations(storage)?;
    if state.registration_repair.is_some() {
        return Err(conflict());
    }
    let mut token = [0; 16];
    fill_random(&mut token).map_err(fs_error)?;
    let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
    let leaf = format!("parent-{token}");
    if dest
        .registration_staging
        .child_directory_identity(OsStr::new(&leaf))
        .map_err(fs_error)?
        .is_some()
    {
        return Err(conflict());
    }
    let writer = ConfinedFileWriter::open_matching(&dest.common, creation.scope.common_id)
        .map_err(fs_error)?;
    writer
        .ensure_directories(&Path::new(STAGING_ADMIN_PARENT).join(&leaf))
        .map_err(fs_error)?;
    let staged = dest
        .registration_staging
        .child_directory_identity(OsStr::new(&leaf))
        .map_err(fs_error)?
        .ok_or_else(conflict)?;
    state.registration_repair = Some(Repair {
        prior: creation.scope.clone(),
        token,
        staged,
    });
    store.save(&state).map_err(|_| journal_error())?;
    complete(dest, &mut store, &mut state)
}

pub(super) fn recover_pending(
    root: &Path,
    storage: &Path,
    workspace_identity: DirectoryId,
) -> Result<(), RpcError> {
    let (mut store, mut state) = load_creations(storage)?;
    if state.registration_repair.is_none() {
        return Ok(());
    }
    let source = repository(root, workspace_identity)?;
    let dest = Destinations::open_archive(&source, workspace_identity)?;
    complete(&dest, &mut store, &mut state)
}

fn complete(
    dest: &Destinations,
    store: &mut JsonStore<Creations>,
    state: &mut Creations,
) -> Result<(), RpcError> {
    let repair = state.registration_repair.as_ref().ok_or_else(conflict)?;
    let mut anchored = repair.prior.clone();
    anchored.registration_parent = if dest.registration.is_some() {
        repair.staged
    } else {
        DirectoryId::default()
    };
    if anchored != dest.scope
        || !state
            .intents
            .iter()
            .any(|intent| intent.scope == repair.prior && intent.phase == Phase::Ready)
    {
        return Err(conflict());
    }

    let leaf = repair.stage_name();
    let source = OsStr::new(&leaf);
    let final_name = OsStr::new(GIT_WORKTREES);
    match dest
        .common_directory
        .child_directory_identity(final_name)
        .map_err(fs_error)?
    {
        None => dest.common_directory.publish(
            final_name,
            &dest.registration_staging,
            source,
            repair.staged,
        ),
        Some(identity) if identity == repair.staged => dest.common_directory.confirm_publication(
            final_name,
            &dest.registration_staging,
            source,
            repair.staged,
        ),
        Some(_) => return Err(conflict()),
    }
    .map_err(fs_error)?;

    for intent in &mut state.intents {
        if intent.scope == repair.prior && intent.phase == Phase::Ready {
            intent.scope.registration_parent = repair.staged;
        }
    }
    state.registration_repair = None;
    store.save(state).map_err(|_| journal_error())
}
