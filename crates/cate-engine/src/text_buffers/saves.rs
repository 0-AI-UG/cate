use super::*;
use cate_foundation::{FileContentVersion, FileReplacement, FileReplacementState as Observed};
use cate_protocol::file_rpc::FilePath;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSaveStatus {
    Pending,
    Saved,
    Abandoned,
    NeedsReconcile,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSaveInfo {
    pub destination: Option<FilePath>,
    pub overwrite: Option<TextDiskVersion>,
    pub recreate: bool,
    pub create_parents: bool,
    pub operation: u64,
    pub version: TextVersion,
    pub baseline: TextDiskVersion,
    pub target: TextDiskVersion,
    pub status: TextSaveStatus,
    pub recovery_path: Option<PathBuf>,
}
pub struct TextSaveOutcome {
    pub info: TextSaveInfo,
    pub snapshot: TextFileSnapshot,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Disposition {
    Saved,
    Abandoned,
}
impl Disposition {
    fn status(self) -> TextSaveStatus {
        match self {
            Self::Saved => TextSaveStatus::Saved,
            Self::Abandoned => TextSaveStatus::Abandoned,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destination: Option<FilePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overwrite: Option<TextDiskVersion>,
    #[serde(default)]
    recreate: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    create_parents: bool,
    operation: u64,
    version: TextVersion,
    baseline: TextDiskVersion,
    target: TextDiskVersion,
    disposition: Disposition,
}
impl Receipt {
    fn info(&self) -> TextSaveInfo {
        TextSaveInfo {
            destination: self.destination.clone(),
            overwrite: self.overwrite,
            recreate: self.recreate,
            create_parents: self.create_parents,
            operation: self.operation,
            version: self.version.clone(),
            baseline: self.baseline,
            target: self.target,
            status: self.disposition.status(),
            recovery_path: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Intent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destination: Option<FilePath>,
    #[serde(default, skip_serializing_if = "is_false")]
    create_parents: bool,
    operation: u64,
    version: TextVersion,
    baseline: TextDiskVersion,
    plan: FileReplacement,
    resolved: Option<Disposition>,
    started: bool,
}
fn content(v: TextDiskVersion) -> FileContentVersion {
    FileContentVersion {
        bytes: u64::from(v.bytes),
        sha256: v.sha256,
    }
}
fn is_false(value: &bool) -> bool {
    !value
}
fn disk_version(v: FileContentVersion) -> TextDiskVersion {
    TextDiskVersion {
        bytes: v.bytes as u32,
        sha256: v.sha256,
    }
}
impl Intent {
    fn overwrite(&self) -> Option<TextDiskVersion> {
        (self.destination.is_some() && !self.plan.recreate)
            .then(|| disk_version(self.plan.previous))
    }

    fn info(&self) -> TextSaveInfo {
        TextSaveInfo {
            destination: self.destination.clone(),
            overwrite: self.overwrite(),
            recreate: self.plan.recreate,
            create_parents: self.create_parents,
            operation: self.operation,
            version: self.version.clone(),
            baseline: self.baseline,
            target: disk_version(self.plan.replacement),
            recovery_path: Some(self.plan.staging_path()),
            status: self.resolved.map_or(
                if self.started {
                    TextSaveStatus::NeedsReconcile
                } else {
                    TextSaveStatus::Pending
                },
                Disposition::status,
            ),
        }
    }
}
impl Entry {
    fn require_writable(&self) -> Result<()> {
        if self.read_only {
            return Err(TextBufferError::ReadOnly);
        }
        Ok(())
    }

    pub(super) fn editable(&self) -> Result<()> {
        self.require_writable()?;
        self.without_pending_save()
    }

    pub(super) fn without_pending_save(&self) -> Result<()> {
        if self.save.is_some() {
            Err(TextBufferError::PendingSave)
        } else {
            Ok(())
        }
    }
    pub(super) fn valid_saves(&self) -> bool {
        let Ok(snapshot) = self.replica.snapshot() else {
            return false;
        };
        let pending = self.save.as_ref().is_none_or(|save| {
            save.operation != 0
                && save.operation == self.save_counter
                && save.version == snapshot.version
                && (save.resolved != Some(Disposition::Saved) || save.started)
                && save.plan.valid()
                && (!save.plan.recreate || save.plan.mode == 0o600)
                && (!save.create_parents || (save.plan.recreate && save.destination.is_some()))
                && save.plan.requires_exact_parent() == save.create_parents
                && match &save.destination {
                    Some(destination) => {
                        save.overwrite()
                            .is_none_or(|version| version.bytes <= wire::MAX_TEXT_BYTES)
                            && crate::workspace::native_path(destination.clone()).is_ok_and(
                                |path| {
                                    path != self.path
                                        && save.plan.path == path.as_os_str().as_bytes()
                                },
                            )
                    }
                    None => save.plan.path == self.path.as_os_str().as_bytes(),
                }
                && save.plan.previous == content(save.overwrite().unwrap_or(save.baseline))
                && save.plan.replacement == content(self.draft_disk(&snapshot.text))
                && match save.resolved {
                    Some(Disposition::Saved) if save.destination.is_none() => {
                        self.baseline == self.draft_disk(&snapshot.text)
                    }
                    _ => self.baseline == save.baseline,
                }
        });
        let receipt = self.last_save.as_ref().is_none_or(|r| {
            r.operation != 0
                && r.operation <= self.save_counter
                && r.version.valid()
                && (!r.create_parents
                    || (r.recreate && r.destination.is_some() && r.overwrite.is_none()))
        });
        pending
            && receipt
            && (self.save_counter == 0) == (self.save.is_none() && self.last_save.is_none())
    }
    pub(super) fn reserves_destination(&self, path: &Path, identity: Option<(u64, u64)>) -> bool {
        self.save.as_ref().is_some_and(|save| {
            save.plan.path == path.as_os_str().as_bytes()
                || (!save.plan.recreate && identity == Some(save.plan.previous_identity))
        })
    }
    pub(super) fn pending_save_path(&self) -> Option<&Path> {
        self.save
            .as_ref()
            .map(|save| Path::new(std::ffi::OsStr::from_bytes(&save.plan.path)))
    }
    pub(super) fn pending_info(&self) -> Option<TextSaveInfo> {
        self.save.as_ref().map(Intent::info)
    }
    pub(super) fn receipt_info(&self) -> Option<TextSaveInfo> {
        self.last_save.as_ref().map(Receipt::info)
    }
}
fn outcome(state: &Registry, id: TextBufferId, info: TextSaveInfo) -> Result<TextSaveOutcome> {
    let mut snapshot = state.entry(id)?.snapshot()?;
    snapshot.persistence_blocked = state.blocked;
    Ok(TextSaveOutcome { info, snapshot })
}
fn uncertain(state: &Registry, id: TextBufferId) -> Result<TextSaveOutcome> {
    let mut info = state
        .entry(id)?
        .save
        .as_ref()
        .ok_or(TextBufferError::Conflict)?
        .info();
    info.status = TextSaveStatus::NeedsReconcile;
    outcome(state, id, info)
}
fn saved_text(entry: &Entry) -> Result<String> {
    let text = entry.replica.snapshot()?.text;
    Ok(if entry.bom == Some(true) {
        format!("{UTF8_BOM}{text}")
    } else {
        text
    })
}
fn retire(
    inner: &Inner,
    state: &mut Registry,
    id: TextBufferId,
    intent: Intent,
    disposition: Disposition,
    identity: Option<(u64, u64)>,
    settled: bool,
) -> Result<TextSaveOutcome> {
    let mut candidate = state.entry(id)?.copy();
    if intent.resolved.is_none() {
        if disposition == Disposition::Saved && intent.destination.is_none() {
            candidate.baseline = disk_version(intent.plan.replacement);
            candidate.baseline_text = Some(candidate.replica.snapshot()?.text.into());
            candidate.identity = identity.ok_or(TextBufferError::Conflict)?;
            candidate.external = None;
            candidate.disk_observation = wire::DiskObservation::Present;
        }
        let mut resolved = intent.clone();
        resolved.resolved = Some(disposition);
        candidate.save = Some(resolved);
        if state.adopt(id, candidate, inner.options).is_err() {
            return uncertain(state, id);
        }
    }
    if settled {
        // The outcome is known. Staged evidence that this save did not write
        // stays in the workspace, but it cannot hold back the buffer.
        let text = saved_text(state.entry(id)?)?;
        let _ = inner.writer.discard_settled(&intent.plan, text.as_bytes());
    } else if inner
        .writer
        .cleanup(&intent.plan, disposition == Disposition::Saved)
        .is_err()
    {
        return uncertain(state, id);
    }
    let mut candidate = state.entry(id)?.copy();
    candidate.save = None;
    let receipt = Receipt {
        overwrite: intent.overwrite(),
        destination: intent.destination,
        recreate: intent.plan.recreate,
        create_parents: intent.create_parents,
        operation: intent.operation,
        version: intent.version,
        baseline: intent.baseline,
        target: disk_version(intent.plan.replacement),
        disposition,
    };
    let info = receipt.info();
    candidate.last_save = Some(receipt);
    if state.adopt(id, candidate, inner.options).is_err() {
        return uncertain(state, id);
    }
    if settled && disposition == Disposition::Abandoned {
        // Report what the file holds now: an outside change is a conflict.
        let _ = reconcile_disk(inner, state, id);
    }
    outcome(state, id, info)
}
/// Decide an unfinished save from what its destination holds, without writing
/// the text again. The writer may have died anywhere, so incomplete staging
/// evidence does not matter.
fn settle(
    inner: &Inner,
    state: &mut Registry,
    id: TextBufferId,
    intent: Intent,
) -> Result<TextSaveOutcome> {
    let published = if intent.started {
        match inner.writer.settle(&intent.plan) {
            Ok(published) => published,
            Err(_) => return uncertain(state, id),
        }
    } else {
        None
    };
    let disposition = if published.is_some() {
        Disposition::Saved
    } else {
        Disposition::Abandoned
    };
    retire(inner, state, id, intent, disposition, published, true)
}
fn finish(
    inner: &Inner,
    state: &mut Registry,
    id: TextBufferId,
    operation: u64,
    publish: bool,
) -> Result<TextSaveOutcome> {
    let entry = state.entry(id)?;
    entry.require_writable()?;
    if let Some(receipt) = &entry.last_save
        && receipt.operation == operation
    {
        return outcome(state, id, receipt.info());
    }
    let mut intent = entry
        .save
        .as_ref()
        .filter(|s| s.operation == operation)
        .ok_or(TextBufferError::Conflict)?
        .clone();
    if state.blocked {
        return uncertain(state, id);
    }
    if let Some(disposition) = intent.resolved {
        return retire(inner, state, id, intent, disposition, None, !publish);
    }
    if !publish {
        return settle(inner, state, id, intent);
    }
    // Record attempt admission before workspace I/O. Once admitted, later calls
    // may only observe/reconcile; they cannot forward the same write again.
    let publish = !intent.started;
    if publish {
        intent.started = true;
        let mut candidate = state.entry(id)?.copy();
        candidate.save = Some(intent.clone());
        state.adopt(id, candidate, inner.options)?;
    }
    let mut observed = match inner.writer.observe(&intent.plan) {
        Ok(o) => o,
        Err(_) => return uncertain(state, id),
    };
    // An admitted identical-byte save did not need a staging artifact. A
    // recovery can acknowledge it using the same original inode/content proof.
    if intent.started
        && !intent.plan.recreate
        && observed == Observed::Absent
        && intent.plan.previous == intent.plan.replacement
    {
        if !inner
            .writer
            .original_is_current(&intent.plan)
            .unwrap_or(false)
        {
            return uncertain(state, id);
        }
        let identity = intent.plan.previous_identity;
        return retire(
            inner,
            state,
            id,
            intent,
            Disposition::Saved,
            Some(identity),
            false,
        );
    }
    if publish && matches!(observed, Observed::Absent | Observed::Staged) {
        if observed == Observed::Absent {
            let text = saved_text(state.entry(id)?)?;
            if inner.writer.stage(&intent.plan, text.as_bytes()).is_err() {
                return uncertain(state, id);
            }
        }
        observed = match inner.writer.publish(&intent.plan) {
            Ok(o) => o,
            Err(_) => return uncertain(state, id),
        };
    }
    match observed {
        Observed::Published { identity }
            if publish
                || inner
                    .writer
                    .confirm_publication(&intent.plan)
                    .is_ok_and(|observed| observed == Observed::Published { identity }) =>
        {
            retire(
                inner,
                state,
                id,
                intent,
                Disposition::Saved,
                Some(identity),
                false,
            )
        }
        _ => uncertain(state, id),
    }
}
impl TextBuffers {
    /// Durably reserve an exact native save intent before any workspace writes.
    pub async fn prepare_save(
        &self,
        id: TextBufferId,
        operation: u64,
        expected: TextVersion,
        baseline: TextDiskVersion,
    ) -> Result<TextSaveInfo> {
        self.prepare_observed_save(wire::PrepareSave {
            buffer: id,
            operation,
            expected,
            baseline,
            recreate: false,
            create_parents: false,
            destination: None,
            overwrite: None,
        })
        .await
    }

    pub(crate) async fn prepare_observed_save(
        &self,
        request: wire::PrepareSave,
    ) -> Result<TextSaveInfo> {
        if !request.valid() {
            return Err(TextBufferError::Conflict);
        }
        let wire::PrepareSave {
            buffer: id,
            operation,
            expected,
            baseline,
            recreate,
            create_parents,
            destination,
            overwrite,
        } = request;
        let target = destination
            .clone()
            .map(crate::workspace::native_path)
            .transpose()?;
        self.work(move |inner, state| {
            let entry = state.entry(id)?;
            entry.require_writable()?;
            if let Some(save) = &entry.save
                && save.operation == operation
            {
                return if save.version == expected
                    && save.baseline == baseline
                    && save.plan.recreate == recreate
                    && save.create_parents == create_parents
                    && save.destination == destination
                    && save.overwrite() == overwrite
                {
                    Ok(save.info())
                } else {
                    Err(TextBufferError::Conflict)
                };
            }
            if let Some(receipt) = &entry.last_save
                && receipt.operation == operation
            {
                return if receipt.version == expected
                    && receipt.baseline == baseline
                    && receipt.recreate == recreate
                    && receipt.create_parents == create_parents
                    && receipt.destination == destination
                    && receipt.overwrite == overwrite
                {
                    Ok(receipt.info())
                } else {
                    Err(TextBufferError::Conflict)
                };
            }
            entry.without_pending_save()?;
            if entry.save_counter == u64::MAX {
                return Err(TextBufferError::Capacity);
            }
            if operation == 0 || operation <= entry.save_counter {
                return Err(TextBufferError::Conflict);
            }
            let snapshot = entry.snapshot()?;
            if snapshot.text.version != expected
                || entry.baseline != baseline
                || (!recreate && target.is_none() && entry.external.is_some())
            {
                return Err(TextBufferError::Conflict);
            }
            if state.blocked {
                return Err(TextBufferError::Storage);
            }
            if let Some(path) = &target
                && state
                    .entries
                    .values()
                    .any(|entry| &entry.path == path || entry.reserves_destination(path, None))
            {
                return Err(TextBufferError::Conflict);
            }
            let replacement = content(entry.draft_disk(&snapshot.text.text));
            if replacement.bytes > u64::from(inner.options.text.max_visible_bytes) {
                return Err(TextBufferError::Capacity);
            }
            let path = target.as_deref().unwrap_or(&entry.path);
            let plan = if create_parents {
                inner
                    .writer
                    .prepare_recreate_with_parents(path, content(baseline), replacement)
            } else if recreate {
                inner
                    .writer
                    .prepare_recreate(path, content(baseline), replacement)
            } else {
                inner
                    .writer
                    .prepare(path, content(overwrite.unwrap_or(baseline)), replacement)
            }
            .map_err(|error| {
                if error.kind() == io::ErrorKind::Interrupted {
                    TextBufferError::Conflict
                } else {
                    error.into()
                }
            })?;
            let identity = (!plan.recreate).then_some(plan.previous_identity);
            if state.entries.iter().any(|(other, entry)| {
                *other != id
                    && (identity == Some(entry.identity)
                        || entry.reserves_destination(path, identity))
            }) {
                return Err(TextBufferError::Conflict);
            }
            let mut candidate = entry.copy();
            candidate.save_counter = operation;
            candidate.save = Some(Intent {
                destination,
                create_parents,
                operation,
                version: expected,
                baseline,
                plan,
                resolved: None,
                started: false,
            });
            let info = candidate
                .save
                .as_ref()
                .ok_or(TextBufferError::Conflict)?
                .info();
            state.adopt(id, candidate, inner.options)?;
            Ok(info)
        })
        .await
    }
    /// Commit the already frozen intent. Exact retries observe artifacts/receipts;
    /// they never blindly exchange an already published replacement twice.
    pub async fn save(&self, id: TextBufferId, operation: u64) -> Result<TextSaveOutcome> {
        self.work(move |inner, state| finish(inner, state, id, operation, true))
            .await
    }
    /// Observe/reconcile an uncertain or recovered save without replaying writes.
    pub async fn reconcile_save(
        &self,
        id: TextBufferId,
        operation: u64,
    ) -> Result<TextSaveOutcome> {
        self.work(move |inner, state| finish(inner, state, id, operation, false))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::fs;

    #[tokio::test]
    async fn interrupted_exchange_reconciles_after_restart_without_replacing_the_inode_twice() {
        interrupted_publication(false, None, false, "").await;
    }

    #[tokio::test]
    async fn interrupted_recreation_reconciles_after_restart_using_the_published_inode() {
        interrupted_publication(true, None, false, "").await;
    }

    #[tokio::test]
    async fn interrupted_save_as_recovers_the_destination_and_keeps_the_source_dirty() {
        interrupted_publication(true, Some("copy"), false, "").await;
    }

    #[tokio::test]
    async fn interrupted_save_as_overwrite_keeps_confirmation_and_original_source() {
        interrupted_publication(false, Some("copy"), false, "").await;
    }

    #[tokio::test]
    async fn interrupted_save_as_preserves_the_source_bom_and_its_save_receipt() {
        interrupted_publication(false, Some("copy"), false, UTF8_BOM).await;
    }

    #[tokio::test]
    async fn interrupted_save_as_creates_parents_and_recovers_the_published_inode() {
        interrupted_publication(true, Some("existing/new/nested/copy"), true, "").await;
    }

    #[tokio::test]
    async fn pending_saves_exclude_other_buffers_retargeted_through_hard_links() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let file = root.join("file");
        let destination = root.join("destination");
        fs::write(&file, "base").unwrap();
        fs::write(&destination, "base").unwrap();
        fs::write(root.join("source"), "copy content").unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let owner =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let handle = owner.handle();
        let mut draft = handle
            .open("file".into(), TextActorId::new([1; 16]).unwrap())
            .await
            .unwrap();
        draft
            .edit(&TextEdit {
                expected: draft.snapshot().unwrap().version,
                start: 4,
                delete_bytes: 0,
                insert: " draft".into(),
            })
            .unwrap();
        let draft = handle.merge(Arc::new(draft)).await.unwrap();
        let source = handle.open_snapshot("source".into()).await.unwrap();
        let id = draft.text.buffer;
        let copy = wire::PrepareSave {
            buffer: source.text.buffer,
            operation: 1,
            expected: source.text.version,
            baseline: source.baseline,
            recreate: false,
            create_parents: false,
            destination: Some(FilePath::Utf8("destination".into())),
            overwrite: Some(disk("base")),
        };
        handle.prepare_observed_save(copy.clone()).await.unwrap();

        fs::rename(&file, root.join("original")).unwrap();
        fs::hard_link(&destination, &file).unwrap();
        assert!(matches!(
            handle.refresh(id).await,
            Err(TextBufferError::Conflict)
        ));
        let save = || handle.prepare_save(id, 1, draft.text.version.clone(), draft.baseline);
        assert!(matches!(save().await, Err(TextBufferError::Conflict)));
        let retained = handle.snapshot(id).await.unwrap();
        assert_eq!(retained.text.text, "base draft");
        assert!(retained.dirty && retained.pending_save.is_none());
        assert_eq!(fs::read_to_string(&file).unwrap(), "base");
        assert_eq!(fs::read_to_string(&destination).unwrap(), "base");

        assert_eq!(
            handle
                .reconcile_save(copy.buffer, 1)
                .await
                .unwrap()
                .info
                .status,
            TextSaveStatus::Abandoned
        );
        // Preparing without another refresh reserves the newly observed inode
        // even while the buffer's last admitted inode still names the original.
        save().await.unwrap();
        assert!(matches!(
            handle
                .prepare_observed_save(wire::PrepareSave {
                    operation: 2,
                    ..copy
                })
                .await,
            Err(TextBufferError::Conflict)
        ));
        assert_eq!(
            handle.save(id, 1).await.unwrap().info.status,
            TextSaveStatus::Saved
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "base draft");
        assert_eq!(fs::read_to_string(&destination).unwrap(), "base");
        assert_eq!(fs::read_to_string(root.join("original")).unwrap(), "base");
    }

    #[tokio::test]
    async fn identical_byte_save_recovers_only_an_admitted_intent_without_a_write() {
        for (started, replaced, expected) in [
            (false, false, TextSaveStatus::Abandoned),
            (true, false, TextSaveStatus::Saved),
            // The file holds exactly the text of the save, whoever wrote it.
            (true, true, TextSaveStatus::Saved),
        ] {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            fs::create_dir(&root).unwrap();
            let file = root.join("file");
            fs::write(&file, "unchanged").unwrap();
            let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
            let options = TextBufferOptions::default();
            let owner = TextBufferOwner::new(directory.clone(), &endpoint, options).unwrap();
            let handle = owner.handle();
            let replica = handle
                .open("file".into(), TextActorId::new([1; 16]).unwrap())
                .await
                .unwrap();
            let snapshot = replica.snapshot().unwrap();
            let id = snapshot.buffer;
            let prepared = handle
                .prepare_save(id, 1, snapshot.version, disk("unchanged"))
                .await
                .unwrap();
            assert_eq!(prepared.target, prepared.baseline);
            let stage = root.join(prepared.recovery_path.unwrap());
            if started {
                handle
                    .work(move |_, state| {
                        let mut candidate = state.entry(id)?.copy();
                        candidate.save.as_mut().unwrap().started = true;
                        state.adopt(id, candidate, options)?;
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
            drop(owner);
            drop(endpoint);

            let current = || directory.read_canonical(Path::new("file"), 32).unwrap();
            let original = current().identity;
            if replaced {
                let replacement = root.join("different-inode");
                fs::write(&replacement, "unchanged").unwrap();
                fs::rename(replacement, &file).unwrap();
            }
            let before = current();
            assert_eq!(before.identity != original, replaced);
            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            let owner = TextBufferOwner::new(directory.clone(), &endpoint, options).unwrap();
            let handle = owner.handle();
            let result = handle.reconcile_save(id, 1).await.unwrap();
            assert_eq!(result.info.status, expected);
            assert_eq!(handle.save(id, 1).await.unwrap().info, result.info);
            let after = current();
            assert_eq!(after.identity, before.identity);
            assert_eq!(after.bytes, b"unchanged");
            assert!(!stage.exists());
        }
    }

    #[tokio::test]
    async fn a_save_cut_off_while_staging_is_abandoned_and_the_next_one_works() {
        for (destination, recreate, create_parents) in [
            (None, false, false),
            (None, true, false),
            (Some("copy"), false, false),
            (Some("copy"), true, false),
            (Some("new/nested/copy"), true, true),
        ] {
            let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
            let root = fixture.root().join("p");
            fs::create_dir(&root).unwrap();
            let file = root.join("file");
            fs::write(&file, "base").unwrap();
            let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
            let options = TextBufferOptions::default();
            let owner = TextBufferOwner::new(directory.clone(), &endpoint, options).unwrap();
            let handle = owner.handle();
            let mut replica = handle
                .open("file".into(), TextActorId::new([1; 16]).unwrap())
                .await
                .unwrap();
            replica
                .edit(&TextEdit {
                    expected: replica.snapshot().unwrap().version,
                    start: 4,
                    delete_bytes: 0,
                    insert: " draft".into(),
                })
                .unwrap();
            let snapshot = handle.merge(Arc::new(replica)).await.unwrap();
            let id = snapshot.text.buffer;
            if recreate && destination.is_none() {
                fs::remove_file(&file).unwrap();
            }
            let overwrite = destination.filter(|_| !recreate).map(|path| {
                fs::write(root.join(path), "previous").unwrap();
                disk("previous")
            });
            let request = wire::PrepareSave {
                buffer: id,
                operation: 1,
                expected: snapshot.text.version,
                baseline: snapshot.baseline,
                recreate,
                create_parents,
                destination: destination.map(|path| FilePath::Utf8(path.into())),
                overwrite,
            };
            let prepared = handle.prepare_observed_save(request.clone()).await.unwrap();
            handle
                .work(move |inner, state| {
                    let mut candidate = state.entry(id)?.copy();
                    let intent = candidate.save.as_mut().unwrap();
                    intent.started = true;
                    let plan = intent.plan.clone();
                    state.adopt(id, candidate, options)?;
                    Ok(inner.writer.stage(&plan, b"base draft")?)
                })
                .await
                .unwrap();
            let stage = root.join(prepared.recovery_path.unwrap());
            if create_parents {
                fs::remove_dir_all(stage.join("tree")).unwrap();
            }
            fs::write(stage.join("replacement"), "base dr").unwrap();
            drop(owner);
            drop(endpoint);

            let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
            let owner = TextBufferOwner::new(directory, &endpoint, options).unwrap();
            let handle = owner.handle();
            let settled = handle.reconcile_save(id, 1).await.unwrap();
            assert_eq!(settled.info.status, TextSaveStatus::Abandoned);
            assert!(settled.snapshot.dirty && settled.snapshot.pending_save.is_none());
            assert!(!stage.exists());
            let target = root.join(destination.unwrap_or("file"));
            assert_eq!(
                fs::read_to_string(&target).ok().as_deref(),
                match (recreate, destination) {
                    (true, _) => None,
                    (false, Some(_)) => Some("previous"),
                    (false, None) => Some("base"),
                }
            );
            handle
                .prepare_observed_save(wire::PrepareSave {
                    operation: 2,
                    ..request
                })
                .await
                .unwrap();
            assert_eq!(
                handle.save(id, 2).await.unwrap().info.status,
                TextSaveStatus::Saved
            );
            assert_eq!(fs::read_to_string(target).unwrap(), "base draft");
        }
    }

    async fn interrupted_publication(
        recreate: bool,
        destination: Option<&str>,
        create_parents: bool,
        source_prefix: &str,
    ) {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        if create_parents {
            fs::create_dir(root.join("existing")).unwrap();
        }
        let file = root.join("file");
        let original = format!("{source_prefix}base");
        let replacement = format!("{source_prefix}base draft");
        fs::write(&file, &original).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let options = TextBufferOptions::default();
        let owner = TextBufferOwner::new(directory.clone(), &endpoint, options).unwrap();
        let handle = owner.handle();
        let mut replica = handle
            .open("file".into(), TextActorId::new([1; 16]).unwrap())
            .await
            .unwrap();
        let edit = TextEdit {
            expected: replica.snapshot().unwrap().version,
            start: 4,
            delete_bytes: 0,
            insert: " draft".into(),
        };
        replica.edit(&edit).unwrap();
        let snapshot = handle.merge(Arc::new(replica)).await.unwrap();
        let id = snapshot.text.buffer;
        if recreate && destination.is_none() {
            fs::remove_file(&file).unwrap();
        }
        let overwrite = destination.filter(|_| !recreate).map(|path| {
            fs::write(root.join(path), "previous destination").unwrap();
            disk("previous destination")
        });
        let prepared = handle
            .prepare_observed_save(wire::PrepareSave {
                buffer: id,
                operation: 1,
                expected: snapshot.text.version,
                baseline: snapshot.baseline,
                recreate,
                create_parents,
                destination: destination.map(|path| FilePath::Utf8(path.into())),
                overwrite,
            })
            .await
            .unwrap();
        assert_eq!(prepared.target, disk(&replacement));
        if create_parents {
            assert!(!root.join("existing/new").exists());
        }
        let staged = replacement.clone();
        let identity = handle
            .work(move |inner, state| {
                let mut candidate = state.entry(id)?.copy();
                let intent = candidate.save.as_mut().unwrap();
                intent.started = true;
                let plan = intent.plan.clone();
                state.adopt(id, candidate, options)?;
                inner.writer.stage(&plan, staged.as_bytes())?;
                let Observed::Published { identity } = inner.writer.publish(&plan)? else {
                    panic!("save did not publish")
                };
                Ok(identity)
            })
            .await
            .unwrap();
        drop(owner);
        drop(endpoint);

        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = TextBufferOwner::new(directory.clone(), &endpoint, options).unwrap();
        let handle = owner.handle();
        assert!(handle.snapshot(id).await.unwrap().dirty);
        if let Some(path) = destination {
            assert!(matches!(
                handle
                    .open(path.into(), TextActorId::new([2; 16]).unwrap())
                    .await,
                Err(TextBufferError::Conflict)
            ));
        }
        let result = handle.reconcile_save(id, 1).await.unwrap();
        assert_eq!(result.info.status, TextSaveStatus::Saved);
        assert_eq!(result.info.recreate, recreate);
        assert_eq!(result.info.create_parents, create_parents);
        assert_eq!(result.info.overwrite, overwrite);
        assert_eq!(result.snapshot.dirty, destination.is_some());
        assert_eq!(
            result.info.destination,
            destination.map(|path| FilePath::Utf8(path.into()))
        );
        assert_eq!(
            directory
                .read_canonical(Path::new(destination.unwrap_or("file")), 32)
                .unwrap()
                .identity,
            identity
        );
        assert_eq!(
            fs::read_to_string(root.join(destination.unwrap_or("file"))).unwrap(),
            replacement
        );
        if let Some(path) = destination {
            assert_eq!(fs::read_to_string(file).unwrap(), original);
            let opened = handle
                .open(path.into(), TextActorId::new([2; 16]).unwrap())
                .await
                .unwrap();
            let opened = opened.snapshot().unwrap();
            assert_ne!(opened.buffer, id);
            assert_eq!(opened.text, "base draft");
        }
        assert!(!root.join(prepared.recovery_path.unwrap()).exists());
        assert_eq!(handle.save(id, 1).await.unwrap().info, result.info);
    }
}
