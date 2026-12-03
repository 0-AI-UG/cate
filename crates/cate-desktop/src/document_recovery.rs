use cate_client::{DocumentConnection, DocumentConnectionIssue, MAX_DOCUMENT_CHECKPOINT_BYTES};
use cate_foundation::{
    FileLockMode, JsonStore, PrivateFileLock, StoreError, prepare_private_directory,
};
use cate_model::ClientId;
use serde_json::value::RawValue;
use std::{error::Error, fmt, io, path::PathBuf};
use tokio::task::JoinHandle;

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
}
type Save = JoinHandle<(Owner, Result<(), StoreError>)>;

pub(crate) struct DocumentRecovery {
    scope: String,
    owner: Option<Owner>,
    saving: Option<Save>,
    dirty: bool,
    stopped: bool,
}
impl DocumentRecovery {
    pub(crate) async fn open(
        directory: PathBuf,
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
        let (owner, core) = tokio::task::spawn_blocking(move || {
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
            let core = match store.load_strict().map_err(DocumentRecoveryError::Store)? {
                None => DocumentConnection::new(client),
                Some(value) => {
                    DocumentConnection::restore(client, &saved_scope, value.get().as_bytes())
                        .map_err(DocumentRecoveryError::Checkpoint)?
                }
            };
            Ok::<_, DocumentRecoveryError>((
                Owner {
                    _lease: lease,
                    store,
                },
                core,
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
        if self.saving.is_none() && self.dirty && core.projection().is_some() {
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
