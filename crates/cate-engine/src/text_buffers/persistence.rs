use super::*;
use cate_foundation::{JsonStore, Load, SecretKeyDer, SigningKey, StoreError, verify_signature};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::{Component, Path},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    format: u32,
    secret: SecretKeyDer,
    /// The first registry of this key is not confirmed yet. Without a registry
    /// nothing was ever saved; without this mark one existed and is gone.
    #[serde(default, skip_serializing_if = "is_false")]
    first_publication: bool,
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
struct Stored<E = StoredEntry> {
    format: u32,
    entries: Vec<E>,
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

/// One replica's checkpoint, sealed and in hex. Saving the whole history of
/// every open file at each edit of one of them is what this avoids.
#[derive(Clone, Default)]
pub(super) struct Sealed(std::sync::Arc<std::sync::Mutex<Option<SealedText>>>);
struct SealedText {
    version: TextVersion,
    actor: TextActorId,
    public: Vec<u8>,
    text: std::sync::Arc<str>,
}
impl Sealed {
    /// The checkpoint of `replica`, which is at `version`.
    fn of(
        &self,
        replica: &TextReplica,
        version: &TextVersion,
        key: &SigningKey,
        context: [u8; 32],
    ) -> Result<std::sync::Arc<str>> {
        let mut kept = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(sealed) = kept.as_ref()
            && sealed.version == *version
            && sealed.actor == replica.actor()
            && sealed.public == key.public_key()
        {
            return Ok(std::sync::Arc::clone(&sealed.text));
        }
        let text: std::sync::Arc<str> = encode(&replica.checkpoint()?.seal(key, context)?).into();
        *kept = Some(SealedText {
            version: version.clone(),
            actor: replica.actor(),
            public: key.public_key().to_vec(),
            text: std::sync::Arc::clone(&text),
        });
        Ok(text)
    }
}

pub(super) struct Persistence {
    state: JsonStore<Envelope>,
    keys: JsonStore<Key>,
    key: Option<SigningKey>,
    /// The stored key still carries its first-publication mark.
    first_publication: bool,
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
/// The registry as a whole could not be read, so its drafts are gone from the
/// workspace. `kept` holds what there was, unchanged.
pub(crate) struct LostDrafts {
    pub kept: Option<PathBuf>,
}

/// A file whose content cannot be read, as against one that cannot be opened
/// or is larger than allowed.
fn unreadable(error: &StoreError) -> bool {
    matches!(error, StoreError::InvalidValue)
        || matches!(error, StoreError::Io(error) if error.kind() == io::ErrorKind::InvalidData)
}

/// The store's file, and where it was moved when its content cannot be read.
fn read_or_set_aside<T: Serialize + serde::de::DeserializeOwned>(
    store: &mut JsonStore<T>,
) -> Result<(Option<T>, Option<PathBuf>)> {
    match store.load_strict() {
        Ok(value) => Ok((value, None)),
        Err(error) if unreadable(&error) => match store.load().map_err(storage)? {
            Load::Value(value) => Ok((Some(value), None)),
            Load::Missing => Ok((None, None)),
            Load::Quarantined { path, .. } => Ok((None, Some(path))),
        },
        Err(error) => Err(storage(error)),
    }
}

/// A private copy of `path` beside it, before anything writes over it.
fn keep_copy(path: &Path) -> Result<PathBuf> {
    let mut nonce = [0; 8];
    cate_foundation::fill_random(&mut nonce).map_err(storage)?;
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".damaged-{}", encode(&nonce)));
    let kept = PathBuf::from(name);
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&kept)
        .map_err(storage)?;
    io::copy(&mut File::open(path).map_err(storage)?, &mut copy).map_err(storage)?;
    copy.sync_all().map_err(storage)?;
    path.parent()
        .map(|directory| File::open(directory).and_then(|directory| directory.sync_all()))
        .transpose()
        .map_err(storage)?;
    Ok(kept)
}

/// Why one stored draft is not taken up.
enum Refused {
    /// It cannot be read. The others still can.
    Damaged,
    /// It is larger than this runtime allows: nothing is given up for that.
    Limit,
}

fn stored_entry(
    saved: StoredEntry,
    format: u32,
    public: &[u8],
    context: [u8; 32],
    options: &TextBufferOptions,
) -> std::result::Result<(TextBufferId, Entry, TextSnapshot), Refused> {
    use Refused::{Damaged, Limit};
    let refused = |error: TextError| match error {
        TextError::Limit | TextError::InvalidLimits => Limit,
        _ => Damaged,
    };
    let path = path(saved.path).map_err(|_| Damaged)?;
    if (format < 4 && saved.bom.is_some())
        || (saved.read_only
            && (format < 5
                || saved.bom.is_some()
                || saved.baseline_text.is_some()
                || saved.external.is_some()
                || saved.baseline.bytes > wire::MAX_TEXT_BYTES
                || saved.save_counter != 0
                || saved.save.is_some()
                || saved.last_save.is_some()))
    {
        return Err(Damaged);
    }
    if saved.baseline.bytes > options.text.max_visible_bytes
        || saved
            .external
            .as_ref()
            .is_some_and(|s| s.len() > options.text.max_visible_bytes as usize)
    {
        return Err(Limit);
    }
    let bytes = decode(
        &saved.checkpoint,
        options.text.max_checkpoint_bytes as usize + 16384,
    )
    .map_err(|_| Damaged)?;
    let replica =
        TextReplica::recover_sealed(&bytes, public, context, options.text).map_err(refused)?;
    let snapshot = replica.snapshot().map_err(refused)?;
    if saved.read_only && snapshot.text.len() > wire::MAX_TEXT_BYTES as usize {
        return Err(Damaged);
    }
    let draft_disk = encoded_disk(&snapshot.text, saved.bom.unwrap_or(false));
    if saved.save.is_some() && draft_disk.bytes > options.text.max_visible_bytes {
        return Err(Limit);
    }
    let id = snapshot.buffer;
    let baseline_text = match saved.baseline_text {
        Some(base) => {
            if format < 3
                || base.len() > options.text.max_visible_bytes as usize
                || encoded_disk(&base, saved.bom.unwrap_or(false)) != saved.baseline
                || base == snapshot.text
            {
                return Err(Damaged);
            }
            Some(base.into())
        }
        None => (!saved.read_only && draft_disk == saved.baseline)
            .then(|| Arc::from(snapshot.text.as_str())),
    };
    if saved.bom.is_some() && baseline_text.is_none() {
        return Err(Damaged);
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
        sealed: Sealed::default(),
    };
    if !entry.valid_saves() || (format == 1 && entry.save_counter != 0) {
        return Err(Damaged);
    }
    Ok((id, entry, snapshot))
}

impl Persistence {
    /// Every draft that can still be read. A damaged one is left out, and a
    /// copy of the registry as it was is kept beside it first.
    pub(super) fn open(
        directory: &Path,
        runtime_id: &str,
        options: TextBufferOptions,
    ) -> Result<(Self, BTreeMap<TextBufferId, Entry>, Option<LostDrafts>)> {
        let registry = directory.join("text-buffers.json");
        let mut state = JsonStore::new(&registry, options.max_recovery_bytes, Envelope::valid)
            .map_err(storage)?;
        let (mut envelope, mut kept) = read_or_set_aside(&mut state)?;
        let mut keys = JsonStore::new(
            &directory.join("text-checkpoint-key.json"),
            4096,
            Key::valid,
        )
        .map_err(storage)?;
        let (stored_key, _) = read_or_set_aside(&mut keys)?;
        let first_publication = stored_key.as_ref().is_some_and(|key| key.first_publication);
        let key = stored_key
            .map(|k| SigningKey::from_pkcs8(k.secret.as_bytes()).map_err(storage))
            .transpose()?;
        let mut lost = kept.is_some();
        // A registry without its key cannot be checked, and a key that was
        // confirmed without its registry had one.
        if envelope.is_some() && key.is_none() {
            kept = Some(keep_copy(&registry)?);
            envelope = None;
            lost = true;
        }
        lost |= envelope.is_none() && key.is_some() && !first_publication;
        let mut hash = Sha256::new();
        hash.update(b"cate-text-registry-context-v1\0");
        hash.update(runtime_id.as_bytes());
        let context = hash.finalize().into();
        let published = envelope.is_some();
        let mut persistence = Self {
            state,
            keys,
            key,
            first_publication,
            context,
            limit: options.max_recovery_bytes,
        };
        let mut entries = BTreeMap::new();
        let mut damaged = 0usize;
        if let Some(envelope) = envelope {
            let public = persistence
                .key
                .as_ref()
                .ok_or(TextBufferError::Storage)?
                .public_key()
                .to_vec();
            let signed = verify_signature(
                &public,
                &message(context, envelope.payload.get()),
                &envelope.signature,
            )
            .is_ok();
            let stored = serde_json::from_str::<Stored<serde_json::Value>>(envelope.payload.get())
                .ok()
                .filter(|stored| matches!(stored.format, 1..=5));
            let Some(stored) = stored else {
                let kept = keep_copy(&registry)?;
                persistence.publish(std::iter::empty())?;
                return Ok((persistence, entries, Some(LostDrafts { kept: Some(kept) })));
            };
            if stored.entries.len() > options.max_buffers {
                return Err(TextBufferError::Storage);
            }
            let mut visible = 0u64;
            let mut bases = 0u64;
            let mut history = 0u64;
            let total = stored.entries.len();
            for saved in stored.entries {
                let read = serde_json::from_value(saved)
                    .map_err(|_| Refused::Damaged)
                    .and_then(|saved| {
                        stored_entry(saved, stored.format, &public, context, &options)
                    });
                let (id, entry, snapshot) = match read {
                    Ok((_, entry, _))
                        if entries.values().any(|e: &Entry| {
                            e.path == entry.path || e.identity == entry.identity
                        }) =>
                    {
                        damaged += 1;
                        continue;
                    }
                    Ok((id, _, _)) if entries.contains_key(&id) => {
                        damaged += 1;
                        continue;
                    }
                    Ok(read) => read,
                    Err(Refused::Damaged) => {
                        damaged += 1;
                        continue;
                    }
                    Err(Refused::Limit) => return Err(TextBufferError::Storage),
                };
                // The draft already is the baseline text when both are one.
                bases += entry
                    .stored_baseline(&snapshot.text)
                    .map_or(0, |base| base.len() as u64);
                visible += snapshot.text.len() as u64
                    + entry.external.as_ref().map_or(0, |s| s.len()) as u64;
                history += snapshot.history.raw_bytes;
                if visible > options.max_visible_bytes
                    || bases > options.max_visible_bytes
                    || history > options.max_history_bytes
                {
                    return Err(TextBufferError::Storage);
                }
                entries.insert(id, entry);
            }
            if damaged > 0 || !signed {
                let copy = keep_copy(&registry)?;
                eprintln!(
                    "cate: {damaged} of {total} unsaved files could not be read; the registry as it was is in {}",
                    copy.display()
                );
                lost = entries.is_empty() && total > 0;
                kept = Some(copy);
            }
        }
        if lost || damaged > 0 || (published && kept.is_some()) {
            persistence.publish(entries.values())?;
        } else if published {
            persistence.confirm_first_publication()?;
        }
        let lost = lost.then_some(LostDrafts { kept });
        Ok((persistence, entries, lost))
    }
    /// From here on a missing registry is never an unfinished first one.
    fn confirm_first_publication(&mut self) -> Result<()> {
        if self.first_publication {
            let mut key = self
                .keys
                .read_only()
                .map_err(storage)?
                .ok_or(TextBufferError::Storage)?;
            key.first_publication = false;
            self.keys.save(&key).map_err(storage)?;
            self.first_publication = false;
        }
        Ok(())
    }
    pub(super) fn publish<'a>(&mut self, entries: impl Iterator<Item = &'a Entry>) -> Result<()> {
        // Prepare a first key in memory. Quota/admission failures must not leave
        // a key without a registry. A process that ends between the two leaves
        // the key's first-publication mark.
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
            let snapshot = entry.replica.snapshot()?;
            let checkpoint =
                entry
                    .sealed
                    .of(&entry.replica, &snapshot.version, key, self.context)?;
            let draft = snapshot.text;
            let baseline_text = entry.stored_baseline(&draft);
            let save_bytes =
                serde_json::to_vec(&(entry.save_counter, &entry.save, &entry.last_save))
                    .map_err(storage)?
                    .len();
            // Bound retained encodings before building the full signed payload.
            reserved = reserved
                .checked_add(checkpoint.len())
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
                checkpoint: checkpoint.to_string(),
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
                .save(&Key {
                    format: 1,
                    secret,
                    first_publication: true,
                })
                .map_err(storage)?;
            self.key = Some(key);
            self.first_publication = true;
        }
        #[cfg(test)]
        tests::publication_boundary("key-written");
        self.state
            .save(&Envelope { payload, signature })
            .map_err(|e| match e {
                StoreError::TooLarge => TextBufferError::Capacity,
                _ => TextBufferError::Storage,
            })?;
        #[cfg(test)]
        tests::publication_boundary("registry-written");
        self.confirm_first_publication()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::{env, fs, os::unix::process::ExitStatusExt, process::Command};

    const CRASH_BOUNDARY: &str = "CATE_TEST_TEXT_CRASH_BOUNDARY";
    const CRASH_ROOT: &str = "CATE_TEST_TEXT_CRASH_ROOT";

    /// End this process as a real kill would, at the step a crash test names.
    pub(super) fn publication_boundary(boundary: &str) {
        if env::var(CRASH_BOUNDARY).as_deref() == Ok(boundary) {
            let _ = rustix::process::kill_process(
                rustix::process::getpid(),
                rustix::process::Signal::KILL,
            );
            // Unwinding would clean up what a killed runtime leaves behind.
            loop {
                std::thread::park();
            }
        }
    }

    fn crash_config(root: &Path) -> crate::EngineConfig {
        crate::EngineConfig::new(&root.join("p"), &root.join("d")).unwrap()
    }

    async fn start(config: &crate::EngineConfig) -> std::io::Result<crate::LocalRuntime> {
        config
            .start_local(Arc::new(crate::PanelDocumentGuard::stateless().unwrap()))
            .await
    }

    /// A runtime whose first saved draft is killed at `boundary`.
    fn killed_first_publication(boundary: &str) -> (TestRun, PathBuf, PathBuf) {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        fs::create_dir(fixture.root().join("p")).unwrap();
        fs::write(fixture.root().join("p/file"), "base").unwrap();
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "text_buffers::persistence::tests::first_publication_crash_child",
            ])
            .env(CRASH_ROOT, fixture.root())
            .env(CRASH_BOUNDARY, boundary)
            .output()
            .unwrap();
        assert_eq!(
            output.status.signal(),
            Some(rustix::process::Signal::KILL.as_raw()),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let directory = crash_config(fixture.root()).runtime.directory().to_owned();
        let registry = directory.join("text-buffers.json");
        let key = directory.join("text-checkpoint-key.json");
        (fixture, registry, key)
    }

    #[test]
    fn a_checkpoint_is_sealed_again_only_after_the_text_changed_or_for_another_key() {
        let limits = TextBufferOptions::default().text;
        let actor = TextActorId::new([2; 16]).unwrap();
        let mut replica = TextSeed::new(TextBufferId::new([1; 16]).unwrap(), "abc", limits)
            .and_then(|seed| seed.join(actor, limits))
            .unwrap();
        let (key, _) = SigningKey::generate().unwrap();
        let sealed = Sealed::default();
        let of = |replica: &TextReplica, key: &SigningKey| {
            let version = replica.snapshot().unwrap().version;
            sealed.of(replica, &version, key, [0; 32]).unwrap()
        };
        let first = of(&replica, &key);
        assert!(Arc::ptr_eq(&first, &of(&replica, &key)));
        replica
            .edit(&TextEdit {
                expected: replica.snapshot().unwrap().version,
                start: 0,
                delete_bytes: 0,
                insert: "x".into(),
            })
            .unwrap();
        let edited = of(&replica, &key);
        assert_ne!(first, edited);
        assert!(Arc::ptr_eq(&edited, &of(&replica, &key)));
        let (other, _) = SigningKey::generate().unwrap();
        assert!(!Arc::ptr_eq(&edited, &of(&replica, &other)));
    }

    #[tokio::test]
    #[ignore = "owned process fixture; invoked only by the first-publication crash tests"]
    async fn first_publication_crash_child() {
        let root = PathBuf::from(env::var_os(CRASH_ROOT).expect("explicit fixture root"));
        let runtime = start(&crash_config(&root)).await.unwrap();
        runtime
            .text_buffers()
            .open_snapshot("file".into())
            .await
            .unwrap();
        panic!("the first publication must not finish");
    }

    async fn serve(
        config: &crate::EngineConfig,
    ) -> (
        TextBuffers,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let runtime = start(config).await.unwrap();
        let files = runtime.text_buffers();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        (files, stop, task)
    }

    #[tokio::test]
    async fn a_first_publication_that_was_killed_starts_again_and_then_guards_its_registry() {
        for boundary in ["key-written", "registry-written"] {
            let (fixture, registry, key) = killed_first_publication(boundary);
            assert!(key.exists(), "{boundary}");
            assert_eq!(registry.exists(), boundary == "registry-written");
            let secret = |bytes: Vec<u8>| {
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["secret"].clone()
            };
            let first = secret(fs::read(&key).unwrap());
            let config = crash_config(fixture.root());

            let (files, stop, task) = serve(&config).await;
            let opened = files.open_snapshot("file".into()).await.unwrap();
            assert_eq!(opened.text.text, "base", "{boundary}");
            stop.send(()).unwrap();
            task.await.unwrap();
            assert_eq!(
                secret(fs::read(&key).unwrap()),
                first,
                "the key is never replaced"
            );

            // The registry is confirmed now. Losing it stops nothing and
            // keeps the key.
            let published = fs::read(&registry).unwrap();
            let sealed = fs::read(&key).unwrap();
            fs::remove_file(&registry).unwrap();
            start_and_stop(&config).await;
            assert!(registry.exists(), "{boundary}");
            assert_eq!(fs::read(&key).unwrap(), sealed);

            // A registry of another key is kept as it was.
            let mut foreign: serde_json::Value = serde_json::from_slice(&published).unwrap();
            foreign["signature"][0] = (foreign["signature"][0].as_u64().unwrap() ^ 1).into();
            let foreign = serde_json::to_vec(&foreign).unwrap();
            fs::remove_file(&registry).unwrap();
            write_private(&registry, &foreign);
            start_and_stop(&config).await;
            assert!(kept_beside(&registry, &foreign), "{boundary}");
        }
    }

    async fn start_and_stop(config: &crate::EngineConfig) {
        let (_, stop, task) = serve(config).await;
        stop.send(()).unwrap();
        task.await.unwrap();
    }

    /// Whether a copy beside `registry` holds these bytes.
    fn kept_beside(registry: &Path, bytes: &[u8]) -> bool {
        fs::read_dir(registry.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| {
                entry.path() != registry && fs::read(entry.path()).is_ok_and(|kept| kept == bytes)
            })
    }

    #[tokio::test]
    async fn a_replaced_registry_is_kept_aside_during_an_unfinished_first_publication() {
        let (fixture, registry, _) = killed_first_publication("registry-written");
        let mut replaced: serde_json::Value =
            serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
        replaced["signature"][0] = (replaced["signature"][0].as_u64().unwrap() ^ 1).into();
        let replaced = serde_json::to_vec(&replaced).unwrap();
        fs::write(&registry, &replaced).unwrap();
        start_and_stop(&crash_config(fixture.root())).await;
        assert!(kept_beside(&registry, &replaced));
    }

    fn write_private(path: &Path, bytes: &[u8]) {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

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
