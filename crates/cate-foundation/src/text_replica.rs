use automerge::{
    ActorId, Automerge, Change, ObjId, ObjType, ROOT, ReadDoc, SaveOptions, TextEncoding, Value,
    transaction::{CommitOptions, Transactable},
};
use cate_model::{
    TextActorId, TextBufferId, TextEdit, TextError as E, TextHistoryUsage, TextLimits, TextReplace,
    TextReplaceTarget, TextSearch, TextSearchOptions, TextSnapshot, TextVersion,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

const MAX_REPLACE_MATCHES: usize = 4096;

#[derive(Clone, Default)]
struct Usage {
    operations: u64,
    changes: u64,
    actors: BTreeSet<Vec<u8>>,
    raw_bytes: u64,
}
impl Usage {
    fn extend(&mut self, changes: &[Change], limits: TextLimits) -> Result<(), E> {
        for change in changes {
            self.operations = self
                .operations
                .checked_add(change.len() as u64)
                .ok_or(E::Limit)?;
            self.changes = self.changes.checked_add(1).ok_or(E::Limit)?;
            self.raw_bytes = self
                .raw_bytes
                .checked_add(change.raw_bytes().len() as u64)
                .ok_or(E::Limit)?;
            self.actors.insert(change.actor_id().to_bytes().to_vec());
        }
        self.check(limits)
    }
    fn check(&self, limits: TextLimits) -> Result<(), E> {
        check_usage(self.summary(), limits)
    }
    fn summary(&self) -> TextHistoryUsage {
        TextHistoryUsage {
            operations: self.operations,
            changes: self.changes,
            actors: self.actors.len() as u16,
            raw_bytes: self.raw_bytes,
        }
    }
}
fn check_usage(usage: TextHistoryUsage, limits: TextLimits) -> Result<(), E> {
    if !limits.valid() {
        return Err(E::InvalidLimits);
    }
    if usage.operations > u64::from(limits.max_operations)
        || usage.changes > u64::from(limits.max_changes)
        || usage.raw_bytes > u64::from(limits.max_history_bytes)
        || usage.actors > limits.max_actors
    {
        return Err(E::Limit);
    }
    Ok(())
}
mod inverse;
mod recovery;
#[derive(Clone)]
struct Checkpoint {
    buffer: TextBufferId,
    bytes: Vec<u8>,
    digest: [u8; 32],
    version: TextVersion,
    usage: TextHistoryUsage,
}
/// Immutable generated seed. Arbitrary serialized data cannot construct one.
#[derive(Clone)]
pub struct TextSeed(Checkpoint);
/// Native-generated checkpoint retains the complete causal history and actor.
/// No public constructor accepts external bytes; hostile decoding is not admitted.
#[derive(Clone)]
pub struct TextCheckpoint {
    data: Checkpoint,
    actor: TextActorId,
}
impl TextCheckpoint {
    pub fn bytes(&self) -> &[u8] {
        &self.data.bytes
    }
    pub fn digest(&self) -> [u8; 32] {
        self.data.digest
    }
    pub fn actor(&self) -> TextActorId {
        self.actor
    }
}
/// Native construction/loading boundary. The fields and Automerge implementation
/// stay private; holding this adapter grants no file or network authority.
pub struct TextReplica {
    buffer: TextBufferId,
    actor: TextActorId,
    doc: Automerge,
    object: ObjId,
    usage: Usage,
    limits: TextLimits,
}
fn version(doc: &Automerge) -> TextVersion {
    let mut heads: Vec<_> = doc.get_heads().into_iter().map(|h| h.0).collect();
    heads.sort_unstable();
    TextVersion { heads }
}
fn name(buffer: TextBufferId) -> String {
    buffer
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn schema(doc: &Automerge, buffer: TextBufferId) -> Result<ObjId, E> {
    let keys: BTreeSet<_> = doc.keys(ROOT).collect();
    if keys != BTreeSet::from(["buffer".to_owned(), "format".to_owned(), "text".to_owned()]) {
        return Err(E::InvalidReplica);
    }
    for key in ["buffer", "format", "text"] {
        if doc.get_all(ROOT, key).map_err(|_| E::InvalidReplica)?.len() != 1 {
            return Err(E::InvalidReplica);
        }
    }
    if doc
        .get(ROOT, "buffer")
        .map_err(|_| E::InvalidReplica)?
        .is_none_or(|(v, _)| v.as_str() != Some(name(buffer).as_str()))
        || doc
            .get(ROOT, "format")
            .map_err(|_| E::InvalidReplica)?
            .is_none_or(|(v, _)| v.as_u64() != Some(1))
    {
        return Err(E::InvalidReplica);
    }
    match doc.get(ROOT, "text").map_err(|_| E::InvalidReplica)? {
        Some((Value::Object(ObjType::Text), object)) => Ok(object),
        _ => Err(E::InvalidReplica),
    }
}
fn save(
    doc: &Automerge,
    buffer: TextBufferId,
    usage: &Usage,
    limits: TextLimits,
) -> Result<Checkpoint, E> {
    usage.check(limits)?;
    let bytes = doc.save_with_options(SaveOptions {
        deflate: false,
        retain_orphans: false,
    });
    if bytes.len() > limits.max_checkpoint_bytes as usize {
        return Err(E::Limit);
    }
    let digest = Sha256::digest(&bytes).into();
    Ok(Checkpoint {
        buffer,
        bytes,
        digest,
        version: version(doc),
        usage: usage.summary(),
    })
}
impl TextSeed {
    pub fn new(buffer: TextBufferId, initial: &str, limits: TextLimits) -> Result<Self, E> {
        if !limits.valid() {
            return Err(E::InvalidLimits);
        }
        if initial.len() > limits.max_visible_bytes as usize
            || initial.chars().count().saturating_add(3) > limits.max_operations as usize
        {
            return Err(E::Limit);
        }
        let mut hash = Sha256::new();
        hash.update(b"cate-text-seed-v1\0");
        hash.update(buffer.as_bytes());
        let seed_actor: [u8; 32] = hash.finalize().into();
        let mut doc = Automerge::new_with_encoding(TextEncoding::Utf8CodeUnit)
            .with_actor(ActorId::from(seed_actor.to_vec()));
        let mut tx = doc.transaction();
        tx.put(ROOT, "buffer", name(buffer))
            .map_err(|_| E::InvalidReplica)?;
        tx.put(ROOT, "format", 1u64)
            .map_err(|_| E::InvalidReplica)?;
        let text = tx
            .put_object(ROOT, "text", ObjType::Text)
            .map_err(|_| E::InvalidReplica)?;
        tx.splice_text(&text, 0, 0, initial)
            .map_err(|_| E::InvalidReplica)?;
        tx.commit();
        let mut usage = Usage::default();
        usage.extend(&doc.get_changes(&[]), limits)?;
        Ok(Self(save(&doc, buffer, &usage, limits)?))
    }
    pub fn join(&self, actor: TextActorId, limits: TextLimits) -> Result<TextReplica, E> {
        TextReplica::load(&self.0, actor, limits)
    }
}
impl TextReplica {
    fn load(data: &Checkpoint, actor: TextActorId, limits: TextLimits) -> Result<Self, E> {
        check_usage(data.usage, limits)?;
        if data.bytes.len() > limits.max_checkpoint_bytes as usize {
            return Err(E::Limit);
        }
        if <[u8; 32]>::from(Sha256::digest(&data.bytes)) != data.digest {
            return Err(E::InvalidReplica);
        }
        // Data can only be produced by save above. An arbitrary-byte decoder
        // must not be added without native decompression/allocation admission.
        let mut doc = Automerge::load_with_options(
            &data.bytes,
            automerge::LoadOptions::new().text_encoding(TextEncoding::Utf8CodeUnit),
        )
        .map_err(|_| E::InvalidReplica)?;
        let object = schema(&doc, data.buffer)?;
        let text = doc.text(&object).map_err(|_| E::InvalidReplica)?;
        if text.len() > limits.max_visible_bytes as usize {
            return Err(E::Limit);
        }
        if version(&doc) != data.version {
            return Err(E::InvalidReplica);
        }
        let mut usage = Usage::default();
        usage.extend(&doc.get_changes(&[]), limits)?;
        if usage.summary() != data.usage {
            return Err(E::InvalidReplica);
        }
        doc.set_actor(ActorId::from(actor.as_bytes().to_vec()));
        Ok(Self {
            buffer: data.buffer,
            actor,
            doc,
            object,
            usage,
            limits,
        })
    }
    /// Branch validated history with an explicitly owned participant identity.
    /// This does not allocate a random actor or admit serialized external state.
    pub fn branch(&self, actor: TextActorId) -> Self {
        let mut doc = self.doc.clone();
        doc.set_actor(ActorId::from(actor.as_bytes().to_vec()));
        Self {
            buffer: self.buffer,
            actor,
            doc,
            object: self.object.clone(),
            usage: self.usage.clone(),
            limits: self.limits,
        }
    }
    pub fn actor(&self) -> TextActorId {
        self.actor
    }
    pub fn snapshot(&self) -> Result<TextSnapshot, E> {
        Ok(TextSnapshot {
            buffer: self.buffer,
            version: version(&self.doc),
            text: self.doc.text(&self.object).map_err(|_| E::InvalidReplica)?,
            history: self.usage.summary(),
        })
    }
    pub fn last_local_change(&self) -> Option<[u8; 32]> {
        self.doc.get_last_local_change().map(|c| c.hash().0)
    }
    pub fn edit(&mut self, edit: &TextEdit) -> Result<TextVersion, E> {
        let current = self.snapshot()?;
        let range = edit.range(&current.text, &current.version, self.limits)?;
        if current.text[range.clone()] == edit.insert {
            return Ok(current.version);
        }
        self.apply_splices(
            &current.text,
            std::iter::once((range, edit.insert.as_str())),
            None,
        )
    }

    /// Applies a splice made against an earlier version this replica still
    /// knows and merges it with the changes made since, so concurrent typing
    /// from one frontier converges. The splice is evaluated against the
    /// text at that version; an unknown version is stale. The same splice of
    /// one actor from one version is one change: repeating it changes nothing
    /// and names that change again.
    pub fn edit_from(&mut self, edit: &TextEdit) -> Result<(TextVersion, Option<[u8; 32]>), E> {
        if edit.expected == version(&self.doc) {
            let next = self.edit(edit)?;
            let change = (next != edit.expected)
                .then(|| self.last_local_change())
                .flatten();
            return Ok((next, change));
        }
        if !edit.expected.valid() {
            return Err(E::InvalidEdit);
        }
        let heads: Vec<_> = edit
            .expected
            .heads
            .iter()
            .map(|head| automerge::ChangeHash(*head))
            .collect();
        let mut doc = self.doc.fork_at(&heads).map_err(|_| E::Stale)?;
        doc.set_actor(self.doc.get_actor().clone());
        let mut fork = Self {
            buffer: self.buffer,
            actor: self.actor,
            doc,
            object: self.object.clone(),
            usage: self.usage.clone(),
            limits: self.limits,
        };
        let change = (fork.edit(edit)? != edit.expected)
            .then(|| fork.last_local_change())
            .flatten();
        // The fork's change reuses this actor; a sequence number this
        // replica already spent after that version cannot be merged.
        let version = self.merge(&fork).map_err(|error| match error {
            E::ActorCollision => E::Stale,
            error => error,
        })?;
        Ok((version, change))
    }

    pub fn replace(&mut self, replace: &TextReplace) -> Result<TextVersion, E> {
        let current = self.snapshot()?;
        if current.version != replace.expected {
            return Err(E::Stale);
        }
        if replace.query.is_empty() {
            return Err(E::InvalidEdit);
        }
        if replace.replacement.len() > self.limits.max_edit_bytes as usize {
            return Err(E::Limit);
        }
        let search = TextSearch::new(
            &replace.query,
            TextSearchOptions {
                whole_word: replace.whole_word,
                ignore_case: replace.ignore_case,
                regex: replace.regex,
            },
        )?;
        let mut matches = search.replacements(&current.text, &replace.replacement, replace.regex);
        let mut splices: Vec<_> = match replace.target {
            TextReplaceTarget::One { start } => vec![
                matches
                    .find(|(range, _)| range.start == start as usize)
                    .ok_or(E::InvalidEdit)?,
            ],
            TextReplaceTarget::All
                if !replace.regex
                    && !replace.ignore_case
                    && replace.query == replace.replacement =>
            {
                return Ok(current.version);
            }
            TextReplaceTarget::All => matches.by_ref().take(MAX_REPLACE_MATCHES + 1).collect(),
        };
        if splices.len() > MAX_REPLACE_MATCHES {
            return Err(E::Limit);
        }
        splices.retain(|(range, replacement)| current.text[range.clone()] != **replacement);
        if splices.is_empty() {
            return Ok(current.version);
        }
        self.apply_splices(
            &current.text,
            splices
                .iter()
                .map(|(range, replacement)| (range.clone(), replacement.as_ref())),
            None,
        )
    }

    fn apply_splices<'a>(
        &mut self,
        current: &str,
        edits: impl DoubleEndedIterator<Item = (Range<usize>, &'a str)> + Clone,
        message: Option<String>,
    ) -> Result<TextVersion, E> {
        let (mut inserted, mut removed, mut additional) = (0usize, 0usize, 0u64);
        for (range, replacement) in edits.clone() {
            inserted = inserted.checked_add(replacement.len()).ok_or(E::Limit)?;
            removed += range.len();
            additional += (current[range].chars().count() + replacement.chars().count()) as u64;
        }
        if inserted > self.limits.max_edit_bytes as usize
            || current.len() - removed + inserted > self.limits.max_visible_bytes as usize
        {
            return Err(E::Limit);
        }
        if self
            .usage
            .operations
            .checked_add(additional)
            .is_none_or(|n| n > u64::from(self.limits.max_operations))
        {
            return Err(E::Limit);
        }
        if self.usage.changes >= u64::from(self.limits.max_changes) {
            return Err(E::Limit);
        }
        let mut candidate = self.doc.clone();
        let mut tx = candidate.transaction();
        for (range, replacement) in edits.rev() {
            tx.splice_text(
                &self.object,
                range.start,
                range.len().try_into().map_err(|_| E::InvalidEdit)?,
                replacement,
            )
            .map_err(|_| E::InvalidReplica)?;
        }
        tx.commit_with(CommitOptions {
            message,
            ..CommitOptions::default()
        });
        let change = candidate.get_last_local_change().ok_or(E::InvalidReplica)?;
        let mut usage = self.usage.clone();
        usage.extend(&[change], self.limits)?;
        self.doc = candidate;
        self.usage = usage;
        Ok(version(&self.doc))
    }
    pub fn merge(&mut self, other: &Self) -> Result<TextVersion, E> {
        if self.buffer != other.buffer {
            return Err(E::DifferentBuffer);
        }
        if self.object != other.object {
            return Err(E::InvalidReplica);
        }
        let missing = self.doc.get_changes_added(&other.doc);
        if missing.is_empty() {
            return Ok(version(&self.doc));
        }
        let known: BTreeMap<_, _> = self
            .doc
            .get_changes(&[])
            .into_iter()
            .map(|c| ((c.actor_id().to_bytes().to_vec(), c.seq()), c.hash()))
            .collect();
        for change in &missing {
            if known
                .get(&(change.actor_id().to_bytes().to_vec(), change.seq()))
                .is_some_and(|h| *h != change.hash())
            {
                return Err(E::ActorCollision);
            }
        }
        let mut usage = self.usage.clone();
        usage.extend(&missing, self.limits)?;
        let mut candidate = self.doc.clone();
        candidate
            .apply_changes(missing)
            .map_err(|_| E::InvalidReplica)?;
        if candidate
            .text(&self.object)
            .map_err(|_| E::InvalidReplica)?
            .len()
            > self.limits.max_visible_bytes as usize
        {
            return Err(E::Limit);
        }
        self.doc = candidate;
        self.usage = usage;
        Ok(version(&self.doc))
    }
    pub fn checkpoint(&self) -> Result<TextCheckpoint, E> {
        Ok(TextCheckpoint {
            data: save(&self.doc, self.buffer, &self.usage, self.limits)?,
            actor: self.actor,
        })
    }
    pub fn recover(checkpoint: &TextCheckpoint, limits: TextLimits) -> Result<Self, E> {
        Self::load(&checkpoint.data, checkpoint.actor, limits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_limits() -> TextLimits {
        TextLimits {
            max_visible_bytes: 65536,
            max_edit_bytes: 65536,
            max_operations: 65536,
            max_changes: 64,
            max_actors: 8,
            max_history_bytes: 1024 * 1024,
            max_checkpoint_bytes: 1024 * 1024,
        }
    }

    fn append(replica: &TextReplica, expected: &TextVersion, insert: &str) -> TextEdit {
        let text = replica.snapshot().unwrap().text;
        TextEdit {
            expected: expected.clone(),
            start: text.len() as u32,
            delete_bytes: 0,
            insert: insert.into(),
        }
    }

    #[test]
    fn a_splice_from_an_earlier_known_version_merges_with_later_changes() {
        let buffer = TextBufferId::new([7; 16]).unwrap();
        let seed = TextSeed::new(buffer, "base\n", test_limits()).unwrap();
        let mut owner = seed
            .join(TextActorId::new([1; 16]).unwrap(), test_limits())
            .unwrap();
        let frontier = owner.snapshot().unwrap();
        let fast = append(&owner, &frontier.version, "fast");
        let mut fast_branch = owner.branch(TextActorId::new([2; 16]).unwrap());
        fast_branch.edit(&fast).unwrap();
        owner.merge(&fast_branch).unwrap();

        // The slow peer typed at the end of the same frontier.
        let mut slow_branch = owner.branch(TextActorId::new([3; 16]).unwrap());
        let slow = TextEdit {
            expected: frontier.version.clone(),
            start: frontier.text.len() as u32,
            delete_bytes: 0,
            insert: "slow".into(),
        };
        assert_eq!(slow_branch.edit(&slow), Err(E::Stale));
        let (_, change) = slow_branch.edit_from(&slow).unwrap();
        owner.merge(&slow_branch).unwrap();
        let text = owner.snapshot().unwrap().text;
        assert!(
            text == "base\nfastslow" || text == "base\nslowfast",
            "{text}"
        );

        // Sent again, also after later changes, the splice is recognized.
        let merged = owner.snapshot().unwrap().version;
        let mut again = owner.branch(TextActorId::new([3; 16]).unwrap());
        assert_eq!(again.edit_from(&slow).unwrap(), (merged.clone(), change));
        assert!(merged.heads.contains(&change.unwrap()));
        // Another splice of that actor from that version cannot follow it.
        let other = TextEdit {
            insert: "other".into(),
            ..slow.clone()
        };
        assert_eq!(again.edit_from(&other), Err(E::Stale));

        // A version this replica never saw stays stale.
        let unknown = append(
            &owner,
            &TextVersion {
                heads: vec![[9; 32]],
            },
            "y",
        );
        assert_eq!(owner.edit_from(&unknown), Err(E::Stale));
    }

    #[test]
    fn generated_compressed_history_roundtrips_and_decodes_the_pinned_reference() {
        let text = "Unicode 界e\u{301}🙂\n".repeat(128);
        let buffer = TextBufferId::new([42; 16]).unwrap();
        let limits = TextLimits {
            max_visible_bytes: 65536,
            max_edit_bytes: 65536,
            max_operations: 65536,
            max_changes: 32,
            max_actors: 8,
            max_history_bytes: 1024 * 1024,
            max_checkpoint_bytes: 1024 * 1024,
        };
        let seed = TextSeed::new(buffer, &text, limits).unwrap();
        let replica = seed
            .join(TextActorId::new([1; 16]).unwrap(), limits)
            .unwrap();
        let compressed = replica.doc.save();
        let decoded = Automerge::load(&compressed).unwrap();
        assert_eq!(
            decoded.text(schema(&decoded, buffer).unwrap()).unwrap(),
            text
        );
        if let Some(path) = std::env::var_os("CATE_TEXT_REFERENCE_EXPORT") {
            std::fs::write(path, &compressed).unwrap();
        }
        if let Some(path) = std::env::var_os("CATE_TEXT_REFERENCE_IMPORT") {
            let reference = std::fs::read(path).unwrap();
            assert!(reference.len() <= 65536);
            assert_eq!(
                crate::sha256_hex(&reference),
                std::env::var("CATE_TEXT_REFERENCE_SHA256").unwrap()
            );
            let decoded = Automerge::load(&reference).unwrap();
            assert_eq!(
                decoded.text(schema(&decoded, buffer).unwrap()).unwrap(),
                text
            );
        }
    }
}
