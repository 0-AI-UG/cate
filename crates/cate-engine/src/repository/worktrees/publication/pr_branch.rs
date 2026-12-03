use super::*;
use cate_foundation::{FileContentVersion, FileReplacement, FileReplacementState};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrBranch {
    reference: String,
    plan: FileReplacement,
}

impl PrBranch {
    pub(super) fn select(
        repository: &RepositoryRead<'_>,
        number: u32,
        commit: &str,
        reserved: &BTreeSet<&str>,
    ) -> Result<Self, RpcError> {
        removal::require_file_refs(repository)?;
        let writer = writer(repository)?;
        writer
            .ensure_directories(Path::new("refs/heads"))
            .map_err(fs_error)?;
        let refs = repository.repo.references().map_err(|_| conflict())?;
        let names = refs
            .local_branches()
            .map_err(|_| conflict())?
            .map(|branch| {
                branch
                    .map(|branch| branch.name().as_bstr().to_vec())
                    .map_err(|_| conflict())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let base = format!("refs/heads/cate-pr-{number}");
        for suffix in 1..=MAX_LINKED_WORKTREES + 1 {
            let reference = if suffix == 1 {
                base.clone()
            } else {
                format!("{base}-{suffix}")
            };
            let prefix = format!("{reference}/");
            if reserved.contains(reference.as_str())
                || names
                    .iter()
                    .any(|name| name == reference.as_bytes() || name.starts_with(prefix.as_bytes()))
                || checked_out(repository, &reference, None)?
            {
                continue;
            }
            let lock = format!("{reference}.lock");
            match writer.read_unaliased(Path::new(&lock), MAX_GIT_LINK_BYTES) {
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(fs_error(error)),
            }
            let plan = writer
                .prepare_recreate(
                    Path::new(&reference),
                    FileContentVersion::of(&[]),
                    FileContentVersion::of(&ref_bytes(commit)),
                )
                .map_err(fs_error)?;
            return Ok(Self { reference, plan });
        }
        Err(error(
            RpcErrorCode::ResourceExhausted,
            "No free local branch name for this pull request",
        ))
    }

    pub(super) fn valid(&self, number: u32, commit: &str) -> bool {
        let base = format!("refs/heads/cate-pr-{number}");
        (self.reference == base
            || self
                .reference
                .strip_prefix(&base)
                .and_then(|tail| tail.strip_prefix('-'))
                .and_then(|suffix| {
                    suffix
                        .parse::<usize>()
                        .ok()
                        .filter(|number| number.to_string() == suffix)
                })
                .is_some_and(|suffix| (2..=MAX_LINKED_WORKTREES + 1).contains(&suffix)))
            && self.plan.valid()
            && self.plan.recreate
            && self.plan.mode == 0o600
            && self.plan.path == self.reference.as_bytes()
            && self.plan.replacement == FileContentVersion::of(&ref_bytes(commit))
    }

    pub(super) fn head(&self) -> String {
        format!("ref: {}", self.reference)
    }

    pub(super) fn reference(&self) -> &str {
        &self.reference
    }

    pub(super) fn lock(
        &self,
        repository: &RepositoryRead<'_>,
        token: &str,
    ) -> Result<BranchLock, RpcError> {
        let lock = BranchLock {
            writer: writer(repository)?,
            path: PathBuf::from(format!("{}.lock", self.reference)),
            proof: format!("Cate managed PR branch lock {token}\n").into_bytes(),
        };
        match lock.writer.read_unaliased(&lock.path, MAX_GIT_LINK_BYTES) {
            Ok(bytes) if bytes == lock.proof => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                lock.writer
                    .replace_if_matches(&lock.path, None, &lock.proof)
                    .map_err(fs_error)?;
            }
            _ => return Err(conflict()),
        }
        let fresh = reopened(repository)?;
        if !matches!(
            lock.writer.observe(&self.plan).map_err(fs_error)?,
            FileReplacementState::Published { .. }
        ) && fresh
            .repo
            .try_find_reference(&self.reference)
            .map_err(|_| conflict())?
            .is_some()
        {
            return Err(conflict());
        }
        Ok(lock)
    }

    pub(super) fn publish(
        &self,
        repository: &RepositoryRead<'_>,
        registration: &str,
        commit: &str,
    ) -> Result<(), RpcError> {
        self.require_unoccupied(repository, Some(registration))?;
        let writer = writer(repository)?;
        let observed = writer.observe(&self.plan).map_err(fs_error)?;
        let published = match observed {
            FileReplacementState::Absent => {
                writer
                    .stage(&self.plan, &ref_bytes(commit))
                    .map_err(fs_error)?;
                writer.publish(&self.plan)
            }
            FileReplacementState::Staged => writer.publish(&self.plan),
            FileReplacementState::Published { .. } => writer.confirm_publication(&self.plan),
            FileReplacementState::Diverged => return Err(conflict()),
        }
        .map_err(fs_error)?;
        if !matches!(published, FileReplacementState::Published { .. }) {
            return Err(conflict());
        }
        self.verify_tip(repository, commit)
    }

    pub(super) fn verify_tip(
        &self,
        repository: &RepositoryRead<'_>,
        commit: &str,
    ) -> Result<(), RpcError> {
        let fresh = reopened(repository)?;
        let reference = fresh
            .repo
            .try_find_reference(&self.reference)
            .map_err(|_| conflict())?
            .ok_or_else(conflict)?;
        let actual: &[u8] = reference.name().as_bstr().as_ref();
        if actual != self.reference.as_bytes() || reference.try_id().is_none_or(|id| id != commit) {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) fn require_unoccupied(
        &self,
        repository: &RepositoryRead<'_>,
        own: Option<&str>,
    ) -> Result<(), RpcError> {
        if checked_out(repository, &self.reference, own)? {
            return Err(error(
                RpcErrorCode::Conflict,
                "The pull request branch is already checked out",
            ));
        }
        Ok(())
    }

    pub(super) fn finish(
        &self,
        repository: &RepositoryRead<'_>,
        token: &str,
    ) -> Result<(), RpcError> {
        let writer = writer(repository)?;
        writer.cleanup(&self.plan, true).map_err(fs_error)?;
        let lock = PathBuf::from(format!("{}.lock", self.reference));
        let proof = format!("Cate managed PR branch lock {token}\n");
        if writer
            .read_unaliased(&lock, MAX_GIT_LINK_BYTES)
            .is_ok_and(|bytes| bytes == proof.as_bytes())
        {
            writer
                .remove_matching(&lock, FileContentVersion::of(proof.as_bytes()))
                .map_err(fs_error)?;
        }
        Ok(())
    }
}

pub(super) struct BranchLock {
    writer: ConfinedFileWriter,
    path: PathBuf,
    proof: Vec<u8>,
}

impl Drop for BranchLock {
    fn drop(&mut self) {
        let _ = self
            .writer
            .remove_matching(&self.path, FileContentVersion::of(&self.proof));
    }
}

fn writer(repository: &RepositoryRead<'_>) -> Result<ConfinedFileWriter, RpcError> {
    ConfinedFileWriter::open_matching(&repository.layout.common, repository.layout.common_identity)
        .map_err(fs_error)
}

fn ref_bytes(commit: &str) -> Vec<u8> {
    format!("{commit}\n").into_bytes()
}

fn reopened<'a>(repository: &RepositoryRead<'a>) -> Result<RepositoryRead<'a>, RpcError> {
    let fresh = RepositoryRead::open(repository.root)?.ok_or_else(conflict)?;
    if fresh.layout != repository.layout {
        return Err(conflict());
    }
    removal::require_file_refs(&fresh)?;
    Ok(fresh)
}

fn checked_out(
    repository: &RepositoryRead<'_>,
    reference: &str,
    own: Option<&str>,
) -> Result<bool, RpcError> {
    let expected = format!("ref: {reference}");
    let admin = writer(repository)?;
    let matches_head = |path: &Path| -> Result<bool, RpcError> {
        let head = admin
            .read_unaliased(path, MAX_GIT_LINK_BYTES)
            .map_err(fs_error)?;
        Ok(head.strip_suffix(b"\n").unwrap_or(&head) == expected.as_bytes())
    };
    if matches_head(Path::new("HEAD"))? {
        return Ok(true);
    }
    let worktrees = match fs::read_dir(repository.layout.common.join(GIT_WORKTREES)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(fs_error(error)),
    };
    for (index, entry) in worktrees.enumerate() {
        if index >= MAX_LINKED_WORKTREES {
            return Err(conflict());
        }
        let entry = entry.map_err(fs_error)?;
        if own.is_some_and(|name| entry.file_name() == name) {
            continue;
        }
        if matches_head(
            &Path::new(GIT_WORKTREES)
                .join(entry.file_name())
                .join("HEAD"),
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}
