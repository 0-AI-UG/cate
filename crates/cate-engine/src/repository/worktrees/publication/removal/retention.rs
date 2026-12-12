//! A managed Git GC root for each retained worktree archive. The private
//! journal reserves its name before any write. Native Git is never spawned
//! against the workspace to create or validate that root.

use super::*;
use cate_foundation::{FileContentVersion, fill_random};

const REF_NAMESPACE: &str = "refs/cate/worktree-archive";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    token: String,
    sealed: bool,
}

impl Pin {
    pub(super) fn plan() -> Result<Self, RpcError> {
        let mut random = [0; 16];
        fill_random(&mut random).map_err(fs_error)?;
        Ok(Self {
            token: random.iter().map(|byte| format!("{byte:02x}")).collect(),
            sealed: false,
        })
    }

    pub(super) fn valid(&self) -> bool {
        self.token.len() == 32
            && self
                .token
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }

    pub(super) fn token(&self) -> &str {
        &self.token
    }

    pub(super) fn retained(&self) -> bool {
        self.sealed
    }

    pub(super) fn name(&self) -> String {
        format!("{REF_NAMESPACE}/{}", self.token)
    }
}

pub(super) fn verify(
    repository: &RepositoryRead<'_>,
    creation: &Intent,
    pin: &Pin,
) -> Result<(), RpcError> {
    if !pin.sealed {
        return Err(unavailable());
    }
    require_file_refs(repository)?;
    let expected = commit_id(&repository.repo, &creation.commit)?;
    if reference(repository, &pin.name())? != Some(expected) {
        return Err(unavailable());
    }
    Ok(())
}

/// Complete the reserved create-only ref and attest its ownership before
/// moving either live worktree name. Native Git honors the owned .lock leaf.
pub(super) fn seal(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
) -> Result<(), RpcError> {
    let (mut store, mut state) = load_removals(storage)?;
    let record = state
        .entries
        .iter_mut()
        .find(|row| row.name == creation.name && row.creation_token == creation.token)
        .ok_or_else(conflict)?;
    if !matches!(
        record.phase,
        RemovalPhase::Prepared | RemovalPhase::Quarantined
    ) {
        return Err(conflict());
    }
    if record.phase == RemovalPhase::Quarantined {
        dest.check_archive_scope(creation)?;
    } else {
        dest.check_scope(creation)?;
    }
    let pin = record.pin.as_mut().ok_or_else(conflict)?;
    if pin.sealed {
        return verify(repository, creation, pin);
    }

    require_file_refs(repository)?;
    let writer = ConfinedFileWriter::open_matching(&dest.common, creation.scope.common_id)
        .map_err(fs_error)?;
    let name = pin.name();
    let lock_label = format!("{name}.lock");
    let lock = Path::new(&lock_label);
    let proof = format!("Cate managed archive lock {}\n", pin.token);
    match writer.read_unaliased(lock, MAX_GIT_LINK_BYTES) {
        Ok(bytes) if bytes == proof.as_bytes() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            writer
                .replace_if_matches(lock, None, proof.as_bytes())
                .map_err(fs_error)?;
        }
        _ => return Err(unavailable()),
    }

    let result = (|| {
        let refreshed = RepositoryRead::open(repository.root)?.ok_or_else(unavailable)?;
        if refreshed.layout != repository.layout {
            return Err(unavailable());
        }
        require_file_refs(&refreshed)?;
        let expected = commit_id(&refreshed.repo, &creation.commit)?;
        match reference(&refreshed, &name)? {
            None => writer
                .replace_if_matches(Path::new(&name), None, format!("{expected}\n").as_bytes())
                .map_err(fs_error)?,
            Some(current) if current == expected => {}
            Some(_) => return Err(unavailable()),
        }
        let verified = RepositoryRead::open(repository.root)?.ok_or_else(unavailable)?;
        if verified.layout != repository.layout || reference(&verified, &name)? != Some(expected) {
            return Err(unavailable());
        }
        require_file_refs(&verified)
    })();
    let released = writer
        .remove_matching(lock, FileContentVersion::of(proof.as_bytes()))
        .map_err(fs_error);
    result?;
    released?;

    pin.sealed = true;
    store.save(&state).map_err(|_| removal_journal_error())
}

/// Old archives may predate retention. Pin them only while their recorded
/// pair and Git metadata still verify. A sealed pin is never recreated.
pub(super) fn backfill(
    repository: &RepositoryRead<'_>,
    dest: &Destinations,
    storage: &Path,
    creation: &Intent,
) -> Result<(), RpcError> {
    dest.check_archive_scope(creation)?;
    let (mut store, mut ledger) = load_removals(storage)?;
    let row = ledger
        .entries
        .iter_mut()
        .find(|row| row.name == creation.name && row.creation_token == creation.token)
        .ok_or_else(conflict)?;
    if row.phase != RemovalPhase::Quarantined || row.pin.as_ref().is_some_and(Pin::retained) {
        return Ok(());
    }
    let index = row.index_digest.as_deref().ok_or_else(conflict)?;
    archive::verify_archive(repository, dest, creation, index)?;
    if row.pin.is_none() {
        row.pin = Some(Pin::plan()?);
        store.save(&ledger).map_err(|_| removal_journal_error())?;
    }
    seal(repository, dest, storage, creation)
}

fn reference(
    repository: &RepositoryRead<'_>,
    name: &str,
) -> Result<Option<gix::ObjectId>, RpcError> {
    let reference = repository
        .repo
        .try_find_reference(name)
        .map_err(|_| unavailable())?;
    let Some(reference) = reference else {
        return Ok(None);
    };
    let actual: &[u8] = reference.name().as_bstr().as_ref();
    if actual != name.as_bytes() {
        return Err(unavailable());
    }
    let id = reference.try_id().ok_or_else(unavailable)?;
    Ok(Some(id.detach()))
}

pub(in crate::repository::worktrees::publication) fn require_file_refs(
    repository: &RepositoryRead<'_>,
) -> Result<(), RpcError> {
    match fs::symlink_metadata(repository.layout.common.join("reftable")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(unavailable()),
    }
    let dir = ConfinedDirectory::open(&repository.layout.common).map_err(fs_error)?;
    let bytes = dir
        .read_unaliased(Path::new("config"), MAX_GIT_METADATA_BYTES as usize)
        .map_err(fs_error)?;
    let config = gix::config::File::from_bytes_no_includes(
        &bytes,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(|_| unavailable())?;
    if config
        .string("extensions.refStorage")
        .is_some_and(|format| format.as_slice() != b"files")
    {
        return Err(unavailable());
    }
    Ok(())
}

fn unavailable() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git worktree archive reference is missing, occupied, or unverified",
    )
}

#[cfg(test)]
mod tests;
