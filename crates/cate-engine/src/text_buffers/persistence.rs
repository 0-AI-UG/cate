use super::*;
use cate_foundation::{JsonStore, SecretKeyDer, SigningKey, StoreError, verify_signature};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    format: u32,
    secret: SecretKeyDer,
}
impl Key {
    fn valid(&self) -> bool {
        self.format == 1 && SigningKey::from_pkcs8(self.secret.as_bytes()).is_ok()
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: Box<RawValue>,
    signature: Vec<u8>,
}
impl Envelope {
    fn valid(&self) -> bool {
        self.signature.len() == 64 && self.payload.get().len() <= 32 * 1024 * 1024
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    entries: Vec<StoredEntry>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEntry {
    path: Vec<u8>,
    identity: (u64, u64),
    baseline: TextDiskVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bom: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline_text: Option<String>,
    external: Option<String>,
    checkpoint: String,
    #[serde(default)]
    save_counter: u64,
    #[serde(default)]
    save: Option<saves::Intent>,
    #[serde(default)]
    last_save: Option<saves::Receipt>,
}

fn is_false(value: &bool) -> bool {
    !value
}

pub(super) struct Persistence {
    state: JsonStore<Envelope>,
    keys: JsonStore<Key>,
    key: Option<SigningKey>,
    context: [u8; 32],
    limit: usize,
}
fn storage(_: impl fmt::Debug) -> TextBufferError {
    TextBufferError::Storage
}
fn message(context: [u8; 32], payload: &str) -> Vec<u8> {
    let mut bytes = b"cate-private-text-registry-v1\0".to_vec();
    bytes.extend(context);
    bytes.extend(payload.as_bytes());
    bytes
}
fn encode(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(HEX[(byte >> 4) as usize] as char);
        text.push(HEX[(byte & 15) as usize] as char);
    }
    text
}
fn decode(text: &str, limit: usize) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) || text.len() / 2 > limit {
        return Err(TextBufferError::Storage);
    }
    fn nibble(b: u8) -> Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            _ => Err(TextBufferError::Storage),
        }
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(nibble(pair[0])? * 16 + nibble(pair[1])?))
        .collect()
}
fn path(bytes: Vec<u8>) -> Result<PathBuf> {
    let path = PathBuf::from(OsString::from_vec(bytes));
    if path.as_os_str().is_empty()
        || path.as_os_str().len() > 64 * 1024
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(TextBufferError::Storage);
    }
    Ok(path)
}
impl Persistence {
    pub(super) fn open(
        directory: &Path,
        runtime_id: &str,
        options: TextBufferOptions,
    ) -> Result<(Self, BTreeMap<TextBufferId, Entry>)> {
        let mut state = JsonStore::new(
            &directory.join("text-buffers.json"),
            options.max_recovery_bytes,
            Envelope::valid,
        )
        .map_err(storage)?;
        let envelope = state.load_strict().map_err(storage)?;
        let mut keys = JsonStore::new(
            &directory.join("text-checkpoint-key.json"),
            4096,
            Key::valid,
        )
        .map_err(storage)?;
        let key = keys
            .load_strict()
            .map_err(storage)?
            .map(|k| SigningKey::from_pkcs8(k.secret.as_bytes()).map_err(storage))
            .transpose()?;
        if envelope.is_none() && key.is_some() {
            return Err(TextBufferError::Storage);
        }
        let mut hash = Sha256::new();
        hash.update(b"cate-text-registry-context-v1\0");
        hash.update(runtime_id.as_bytes());
        let context = hash.finalize().into();
        let persistence = Self {
            state,
            keys,
            key,
            context,
            limit: options.max_recovery_bytes,
        };
        let mut entries = BTreeMap::new();
        if let Some(envelope) = envelope {
            let key = persistence.key.as_ref().ok_or(TextBufferError::Storage)?;
            verify_signature(
                key.public_key(),
                &message(context, envelope.payload.get()),
                &envelope.signature,
            )
            .map_err(storage)?;
            let stored: Stored = serde_json::from_str(envelope.payload.get()).map_err(storage)?;
            if !matches!(stored.format, 1..=5) || stored.entries.len() > options.max_buffers {
                return Err(TextBufferError::Storage);
            }
            let mut visible = 0u64;
            let mut bases = 0u64;
            let mut history = 0u64;
            for saved in stored.entries {
                let path = path(saved.path)?;
                if (stored.format < 4 && saved.bom.is_some())
                    || (saved.read_only
                        && (stored.format < 5
                            || saved.bom.is_some()
                            || saved.baseline_text.is_some()
                            || saved.external.is_some()
                            || saved.baseline.bytes > wire::MAX_TEXT_BYTES
                            || saved.save_counter != 0
                            || saved.save.is_some()
                            || saved.last_save.is_some()))
                    || saved.baseline.bytes > options.text.max_visible_bytes
                    || saved
                        .external
                        .as_ref()
                        .is_some_and(|s| s.len() > options.text.max_visible_bytes as usize)
                {
                    return Err(TextBufferError::Storage);
                }
                let bytes = decode(
                    &saved.checkpoint,
                    options.text.max_checkpoint_bytes as usize + 16384,
                )?;
                let replica =
                    TextReplica::recover_sealed(&bytes, key.public_key(), context, options.text)
                        .map_err(storage)?;
                let snapshot = replica.snapshot().map_err(storage)?;
                if saved.read_only && snapshot.text.len() > wire::MAX_TEXT_BYTES as usize {
                    return Err(TextBufferError::Storage);
                }
                let draft_disk = encoded_disk(&snapshot.text, saved.bom.unwrap_or(false));
                if saved.save.is_some() && draft_disk.bytes > options.text.max_visible_bytes {
                    return Err(TextBufferError::Storage);
                }
                let id = snapshot.buffer;
                let baseline_text = match saved.baseline_text {
                    Some(base) => {
                        if stored.format < 3
                            || base.len() > options.text.max_visible_bytes as usize
                            || encoded_disk(&base, saved.bom.unwrap_or(false)) != saved.baseline
                            || base == snapshot.text
                        {
                            return Err(TextBufferError::Storage);
                        }
                        bases += base.len() as u64;
                        Some(base.into())
                    }
                    None => (!saved.read_only && draft_disk == saved.baseline)
                        .then(|| Arc::from(snapshot.text.as_str())),
                };
                if saved.bom.is_some() && baseline_text.is_none() {
                    return Err(TextBufferError::Storage);
                }
                visible = visible
                    .checked_add(snapshot.text.len() as u64)
                    .and_then(|n| {
                        n.checked_add(saved.external.as_ref().map_or(0, |s| s.len()) as u64)
                    })
                    .ok_or(TextBufferError::Storage)?;
                history = history
                    .checked_add(snapshot.history.raw_bytes)
                    .ok_or(TextBufferError::Storage)?;
                if visible > options.max_visible_bytes
                    || bases > options.max_visible_bytes
                    || history > options.max_history_bytes
                    || entries.contains_key(&id)
                    || entries
                        .values()
                        .any(|e: &Entry| e.path == path || e.identity == saved.identity)
                {
                    return Err(TextBufferError::Storage);
                }
                let entry = Entry {
                    path,
                    identity: saved.identity,
                    replica,
                    baseline: saved.baseline,
                    bom: saved.bom,
                    read_only: saved.read_only,
                    baseline_text,
                    external: saved.external,
                    disk_observation: wire::DiskObservation::Unchecked,
                    save_counter: saved.save_counter,
                    save: saved.save,
                    last_save: saved.last_save,
                };
                if !entry.valid_saves() || (stored.format == 1 && entry.save_counter != 0) {
                    return Err(TextBufferError::Storage);
                }
                entries.insert(id, entry);
            }
        }
        Ok((persistence, entries))
    }
    pub(super) fn publish<'a>(&mut self, entries: impl Iterator<Item = &'a Entry>) -> Result<()> {
        // Prepare a first key in memory. Quota/admission failures must not leave
        // a key without a registry and make a later empty startup ambiguous.
        let pending = self
            .key
            .is_none()
            .then(SigningKey::generate)
            .transpose()
            .map_err(storage)?;
        let key = self
            .key
            .as_ref()
            .or_else(|| pending.as_ref().map(|(key, _)| key))
            .ok_or(TextBufferError::Storage)?;
        if self.key.is_some() {
            let current = self
                .keys
                .read_only()
                .map_err(storage)?
                .ok_or(TextBufferError::Storage)?;
            let current = SigningKey::from_pkcs8(current.secret.as_bytes()).map_err(storage)?;
            if current.public_key() != key.public_key() {
                return Err(TextBufferError::Storage);
            }
        }
        let mut stored = Stored {
            format: 4,
            entries: Vec::new(),
        };
        let mut reserved = 4096usize;
        for entry in entries {
            if entry.read_only {
                stored.format = 5;
            }
            let checkpoint = entry.replica.checkpoint()?.seal(key, self.context)?;
            let draft = entry.replica.snapshot()?.text;
            let baseline_text = entry.stored_baseline(&draft);
            let save_bytes =
                serde_json::to_vec(&(entry.save_counter, &entry.save, &entry.last_save))
                    .map_err(storage)?
                    .len();
            // Bound retained encodings before building the full signed payload.
            reserved = reserved
                .checked_add(
                    checkpoint
                        .len()
                        .checked_mul(2)
                        .ok_or(TextBufferError::Capacity)?,
                )
                .and_then(|n| n.checked_add(entry.path.as_os_str().len() * 4))
                .and_then(|n| n.checked_add(entry.external.as_ref().map_or(0, |s| s.len()) * 6))
                .and_then(|n| n.checked_add(baseline_text.map_or(0, str::len) * 6))
                .and_then(|n| n.checked_add(2048))
                .and_then(|n| n.checked_add(save_bytes))
                .ok_or(TextBufferError::Capacity)?;
            if reserved > self.limit {
                return Err(TextBufferError::Capacity);
            }
            stored.entries.push(StoredEntry {
                path: entry.path.as_os_str().as_bytes().to_vec(),
                identity: entry.identity,
                baseline: entry.baseline,
                bom: entry.bom,
                read_only: entry.read_only,
                baseline_text: baseline_text.map(str::to_owned),
                external: entry.external.clone(),
                checkpoint: encode(&checkpoint),
                save_counter: entry.save_counter,
                save: entry.save.clone(),
                last_save: entry.last_save.clone(),
            });
        }
        let payload = serde_json::value::to_raw_value(&stored).map_err(storage)?;
        let signature = key
            .sign(&message(self.context, payload.get()))
            .map_err(storage)?
            .to_vec();
        if let Some((key, secret)) = pending {
            self.keys
                .save(&Key { format: 1, secret })
                .map_err(storage)?;
            self.key = Some(key);
        }
        self.state
            .save(&Envelope { payload, signature })
            .map_err(|e| match e {
                StoreError::TooLarge => TextBufferError::Capacity,
                _ => TextBufferError::Storage,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::fs;

    #[tokio::test]
    async fn format_three_recovers_literal_bom_offsets_and_pending_save() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let initial = "\u{feff}base";
        let path = root.join("file");
        fs::write(&path, initial).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let directory = Arc::new(ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let options = TextBufferOptions::default();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = TextBufferOwner::new(directory.clone(), &endpoint, options).unwrap();
        let handle = owner.handle();
        let id = handle
            .open_snapshot("file".into())
            .await
            .unwrap()
            .text
            .buffer;
        // Construct the old registry's literal-text draft and physical baseline.
        let draft = "\u{feff}base draft";
        let legacy = handle
            .work(move |_, state| {
                let mut entry = state.entry(id)?.copy();
                entry.bom = None;
                entry.baseline_text = Some(initial.into());
                entry.replace(draft)?;
                state.adopt(id, entry, options)
            })
            .await
            .unwrap();
        let prepared = handle
            .prepare_save(id, 1, legacy.text.version.clone(), legacy.baseline)
            .await
            .unwrap();
        assert_eq!(prepared.target, disk(draft));
        handle
            .work(|_, state| {
                let persistence = state.persistence.as_mut().unwrap();
                let envelope = persistence.state.read_only().unwrap().unwrap();
                let mut stored: Stored = serde_json::from_str(envelope.payload.get()).unwrap();
                assert_eq!(stored.format, 4);
                stored.format = 3;
                let payload = serde_json::value::to_raw_value(&stored).unwrap();
                let signature = persistence
                    .key
                    .as_ref()
                    .unwrap()
                    .sign(&message(persistence.context, payload.get()))
                    .unwrap()
                    .to_vec();
                persistence
                    .state
                    .save(&Envelope { payload, signature })
                    .unwrap();
                Ok(())
            })
            .await
            .unwrap();
        drop(owner);
        drop(endpoint);

        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let owner = TextBufferOwner::new(directory, &endpoint, options).unwrap();
        let handle = owner.handle();
        let restored = handle.snapshot(id).await.unwrap();
        assert_eq!(restored.text.text, draft);
        assert_eq!(restored.text.version, legacy.text.version);
        assert_eq!(restored.text.history, legacy.text.history);
        assert_eq!(restored.pending_save.unwrap(), prepared);
        let saved = handle.save(id, 1).await.unwrap();
        assert_eq!(saved.info.target, disk(draft));
        assert_eq!(fs::read(&path).unwrap(), draft.as_bytes());
        handle.close(id, saved.snapshot.text.version).await.unwrap();
        assert_eq!(
            handle.open_snapshot("file".into()).await.unwrap().text.text,
            "base draft"
        );
    }
}
