use cate_client::{
    DOCUMENT_CHECKPOINT_VERSION, DocumentConnection, DocumentConnectionIssue,
    MAX_DOCUMENT_CHECKPOINT_BYTES, WindowDocks,
};
use cate_foundation::{
    FileLockMode, JsonStore, Load, PrivateFileLock, StoreError, prepare_private_directory,
};
use cate_model::ClientId;
use serde_json::value::RawValue;
use std::{
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::task::JoinHandle;

/// Where a client keeps how it arranges the windows, beside its checkpoint.
const WINDOW_LAYOUTS: &str = "window-layouts.json";
const MAX_WINDOW_LAYOUTS_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub enum DocumentRecoveryError {
    Io(io::Error),
    Store(StoreError),
    Checkpoint(DocumentConnectionIssue),
    Worker,
    Stopped,
    NotConfigured,
}
impl fmt::Display for DocumentRecoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "recovery I/O: {error}"),
            Self::Store(error) => write!(f, "recovery storage: {error}"),
            Self::Checkpoint(error) => write!(f, "recovery checkpoint: {error}"),
            Self::Worker => f.write_str("recovery worker failed"),
            Self::Stopped => f.write_str("recovery writer stopped after a storage failure"),
            Self::NotConfigured => f.write_str("durable recovery storage is not configured"),
        }
    }
}
impl Error for DocumentRecoveryError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Store(error) => Some(error),
            Self::Checkpoint(error) => Some(error),
            Self::Worker | Self::Stopped | Self::NotConfigured => None,
        }
    }
}
struct Owner {
    // The actual blocking operation retains this lease even if its caller exits.
    _lease: PrivateFileLock,
    store: JsonStore<Box<RawValue>>,
    /// None when its file cannot be used: layouts are then not kept.
    layouts: Option<JsonStore<WindowDocks>>,
}
type Save = JoinHandle<(Owner, Result<(), StoreError>)>;

pub(crate) struct DocumentRecovery {
    scope: String,
    owner: Option<Owner>,
    saving: Option<Save>,
    dirty: bool,
    /// The window layouts as last saved.
    layouts: Arc<WindowDocks>,
    stopped: bool,
}
impl DocumentRecovery {
    /// `shared` names the directory whose window layouts a client that has none
    /// of its own starts from.
    pub(crate) async fn open(
        directory: PathBuf,
        shared: Option<PathBuf>,
        scope: String,
        client: ClientId,
    ) -> Result<(Self, DocumentConnection), DocumentRecoveryError> {
        if scope.is_empty() || scope.len() > 1024 || scope.chars().any(char::is_control) {
            return Err(DocumentRecoveryError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid recovery workspace scope",
            )));
        }
        let saved_scope = scope.clone();
        let (owner, core, layouts) = tokio::task::spawn_blocking(move || {
            prepare_private_directory(&directory).map_err(DocumentRecoveryError::Io)?;
            let lease = PrivateFileLock::try_acquire(
                &directory.join("document-recovery.lock"),
                FileLockMode::Exclusive,
            )
            .map_err(DocumentRecoveryError::Io)?;
            // Raw JSON keeps the exact bounded checkpoint format without a
            // second envelope or pretty-print expansion. JsonStore adds a newline.
            let mut store = JsonStore::<Box<RawValue>>::new(
                &directory.join("document-recovery.json"),
                MAX_DOCUMENT_CHECKPOINT_BYTES + 1,
                |_| true,
            )
            .map_err(DocumentRecoveryError::Store)?;
            // Edits another version of Cate had not sent yet are for a document
            // this one does not read. They are kept, and the workspace opens.
            store
                .set_aside_other_format("version", DOCUMENT_CHECKPOINT_VERSION)
                .map_err(DocumentRecoveryError::Store)?;
            let mut core = match store.load_strict().map_err(DocumentRecoveryError::Store)? {
                None => DocumentConnection::new(client),
                Some(value) => {
                    DocumentConnection::restore(client, &saved_scope, value.get().as_bytes())
                        .map_err(DocumentRecoveryError::Checkpoint)?
                }
            };
            let (layouts, saved) = window_layouts(&directory);
            let saved = saved
                .or_else(|| layout_store(&shared?)?.load_strict().ok()?)
                .unwrap_or_default();
            core.arrange_windows(saved.clone());
            Ok::<_, DocumentRecoveryError>((
                Owner {
                    _lease: lease,
                    store,
                    layouts,
                },
                core,
                Arc::new(saved),
            ))
        })
        .await
        .map_err(|_| DocumentRecoveryError::Worker)??;
        Ok((
            Self {
                scope,
                owner: Some(owner),
                saving: None,
                dirty: false,
                layouts,
                stopped: false,
            },
            core,
        ))
    }
    pub(crate) fn changed(&mut self) {
        self.dirty = true;
    }
    /// Retain the task in the owner rather than in the caller's step future.
    /// A cancelled waiter neither repeats publication nor releases the lease.
    pub(crate) async fn persist_once(
        &mut self,
        core: &DocumentConnection,
    ) -> Result<bool, DocumentRecoveryError> {
        if self.stopped {
            return Err(DocumentRecoveryError::Stopped);
        }
        if self.saving.is_none()
            && self.dirty
            && let Some(projection) = core.projection()
        {
            let docks = Arc::clone(projection.window_docks());
            let layouts = (!projection.needs_snapshot() && *docks != *self.layouts)
                .then(|| Arc::clone(&docks));
            if layouts.is_some() {
                self.layouts = docks;
            }
            let bytes = core
                .checkpoint(&self.scope)
                .map_err(DocumentRecoveryError::Checkpoint)?;
            let mut owner = self.owner.take().expect("idle recovery owner");
            self.saving = Some(tokio::task::spawn_blocking(move || {
                let result = String::from_utf8(bytes)
                    .map_err(|_| StoreError::InvalidValue)
                    .and_then(|json| {
                        RawValue::from_string(json).map_err(|_| StoreError::InvalidValue)
                    })
                    .and_then(|value| owner.store.save(&value));
                // Losing how windows were split is no reason to stop.
                if let Some(layouts) = layouts
                    && let Some(store) = &mut owner.layouts
                    && let Err(error) = store.save(&layouts)
                {
                    eprintln!("cate-desktop: window layouts were not saved: {error}");
                }
                (owner, result)
            }));
            self.dirty = false;
        }
        let Some(task) = &mut self.saving else {
            return Ok(false);
        };
        let result = task.await;
        self.saving = None;
        match result {
            Ok((owner, result)) => {
                self.owner = Some(owner);
                if let Err(error) = result {
                    self.stopped = true;
                    return Err(DocumentRecoveryError::Store(error));
                }
            }
            Err(_) => {
                self.stopped = true;
                return Err(DocumentRecoveryError::Worker);
            }
        }
        Ok(true)
    }
}

fn layout_store(directory: &Path) -> Option<JsonStore<WindowDocks>> {
    let path = directory.join(WINDOW_LAYOUTS);
    JsonStore::new(&path, MAX_WINDOW_LAYOUTS_BYTES, |_| true).ok()
}

/// The window layouts kept in `directory`. An unreadable file is set aside and
/// counts as none.
fn window_layouts(directory: &Path) -> (Option<JsonStore<WindowDocks>>, Option<WindowDocks>) {
    let Some(mut store) = layout_store(directory) else {
        return (None, None);
    };
    match store.load() {
        Ok(Load::Value(saved)) => (Some(store), Some(saved)),
        Ok(_) => (Some(store), None),
        Err(_) => (None, None),
    }
}
