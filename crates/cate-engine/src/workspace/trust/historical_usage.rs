use super::{TrustError, TrustHandle};
use crate::{
    AgentLaunchProfile, DocumentHandle, HistoricalCodexUsage, HistoricalUsageIncrement,
    TerminalSessions, UsagePrices,
    agent_usage::{
        HistoricalClaudeUsage, HistoricalGrokUsage, HistoricalKiroUsage, HistoricalOpenCodeUsage,
        HistoricalPiUsage,
    },
};
use cate_foundation::ConfinedDirectory;
use cate_model::{AgentProvider, Document, WorktreeId, WorktreeStatus};
use cate_protocol::{
    RpcError, RpcErrorCode,
    repository_rpc::MAX_LINKED_WORKTREES,
    trust_rpc::{TrustCursor, TrustHealth},
};
use std::{
    collections::BTreeMap,
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

type DirectoryIdentity = ((u64, u64), SystemTime);

#[derive(PartialEq, Eq)]
struct LinkedScope {
    id: WorktreeId,
    identity: DirectoryIdentity,
    registration: String,
}

#[derive(PartialEq, Eq)]
struct Scope {
    workspace: PathBuf,
    identity: DirectoryIdentity,
    linked: BTreeMap<PathBuf, LinkedScope>,
}

/// Bounded historical usage for the trusted workspace and its verified linked
/// checkouts. Open a fresh reader to refresh discovery or recover a stale scan.
pub struct TrustedHistoricalUsage {
    trust: TrustHandle,
    document: DocumentHandle,
    authority: TrustCursor,
    scope: Arc<Scope>,
    reader: Option<Reader>,
    prices: UsagePrices,
}

pub type TrustedHistoricalCodexUsage = TrustedHistoricalUsage;

enum Reader {
    Codex(HistoricalCodexUsage),
    Claude(HistoricalClaudeUsage),
    OpenCode(HistoricalOpenCodeUsage),
    Grok(HistoricalGrokUsage),
    Pi(HistoricalPiUsage),
    Kiro(HistoricalKiroUsage),
}

impl TrustHandle {
    pub(crate) async fn open_configured_historical_codex_usage(
        &self,
        document: &DocumentHandle,
        terminals: Option<&TerminalSessions>,
    ) -> Result<TrustedHistoricalCodexUsage, RpcError> {
        self.open_configured_historical_usage(document, terminals, AgentProvider::Codex)
            .await
    }

    pub(crate) async fn open_configured_historical_usage(
        &self,
        document: &DocumentHandle,
        terminals: Option<&TerminalSessions>,
        provider: AgentProvider,
    ) -> Result<TrustedHistoricalUsage, RpcError> {
        let Some(profile) =
            terminals.and_then(|sessions| sessions.configured_usage_profile(provider))
        else {
            self.historical_usage_authority().await?;
            return Err(error(
                RpcErrorCode::Gone,
                "historical usage provider is not configured",
            ));
        };
        self.open_historical_usage(document, profile, provider)
            .await
    }

    async fn open_historical_usage(
        &self,
        document: &DocumentHandle,
        profile: AgentLaunchProfile,
        provider: AgentProvider,
    ) -> Result<TrustedHistoricalUsage, RpcError> {
        let permit = self
            .inner
            .conversation_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let reservation = Arc::new(self.worktree_binding_reservation(document).await?);
        let authority = self.historical_usage_authority().await?;
        let root = self.inner._endpoint.paths().workspace().to_owned();
        let storage = self.inner._endpoint.paths().directory().to_owned();
        let root_identity = self.inner.root_identity;
        let price_overrides = self.inner.settings.usage_price_overrides();
        let model_rates = match self.inner.model_rates.get() {
            Some(rates) => rates.current().await,
            None => None,
        };
        let held = Arc::clone(&reservation);
        let (scope, reader, prices) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let document = held.1.document();
            let scope = Scope::capture(&root, &storage, root_identity, document)?;
            let linked = scope.linked.keys().map(PathBuf::as_path);
            let reader = match provider {
                AgentProvider::Codex => {
                    HistoricalCodexUsage::discover_scoped(&profile, &root, linked)
                        .map(Reader::Codex)
                }
                AgentProvider::ClaudeCode => {
                    HistoricalClaudeUsage::discover_scoped(&profile, &root, linked)
                        .map(Reader::Claude)
                }
                AgentProvider::OpenCode => {
                    HistoricalOpenCodeUsage::discover_scoped(&profile, &root, linked)
                        .map(Reader::OpenCode)
                }
                AgentProvider::Grok => {
                    HistoricalGrokUsage::discover_scoped(&profile, &root, linked).map(Reader::Grok)
                }
                AgentProvider::Pi => {
                    HistoricalPiUsage::discover_scoped(&profile, &root, linked).map(Reader::Pi)
                }
                AgentProvider::Kiro => {
                    HistoricalKiroUsage::discover_scoped(&profile, &root, linked).map(Reader::Kiro)
                }
                _ => {
                    return Err(error(
                        RpcErrorCode::InvalidRequest,
                        "unsupported historical usage provider",
                    ));
                }
            }
            .map_err(usage_io)?;
            if scope != Scope::capture(&root, &storage, root_identity, document)? {
                return Err(stale());
            }
            let prices =
                UsagePrices::load_workspace(&storage, model_rates.as_deref(), &price_overrides)
                    .map_err(|_| {
                        error(
                            RpcErrorCode::InvalidRequest,
                            "invalid workspace usage price file",
                        )
                    })?;
            Ok((scope, reader, prices))
        })
        .await
        .map_err(|_| unavailable())??;
        if self.historical_usage_authority().await? != authority {
            return Err(denied());
        }
        drop(reservation);
        Ok(TrustedHistoricalUsage {
            trust: self.clone(),
            document: document.clone(),
            authority,
            scope: Arc::new(scope),
            reader: Some(reader),
            prices,
        })
    }

    async fn historical_usage_authority(&self) -> Result<TrustCursor, RpcError> {
        self.process_work_with_capacity(true, |inner, state| {
            let snapshot = inner.verify(state).map_err(|_| denied())?;
            if !snapshot.trusted || !snapshot.decided || snapshot.health != TrustHealth::Ready {
                return Err(denied());
            }
            inner.verify_process_root(state).map_err(|_| denied())?;
            Ok(snapshot.cursor)
        })
        .await
        .map_err(|error| match error {
            TrustError::Capacity => busy(),
            _ => unavailable(),
        })?
    }
}

impl TrustedHistoricalUsage {
    pub(crate) fn prices(&self) -> &UsagePrices {
        &self.prices
    }

    /// Session identifiers from the verified discovery snapshot.
    pub fn sessions(&self) -> impl Iterator<Item = &str> {
        let (codex, claude, opencode, grok, pi, kiro) = match &self.reader {
            Some(Reader::Codex(reader)) => (Some(reader.sessions()), None, None, None, None, None),
            Some(Reader::Claude(reader)) => (None, Some(reader.sessions()), None, None, None, None),
            Some(Reader::OpenCode(reader)) => {
                (None, None, Some(reader.sessions()), None, None, None)
            }
            Some(Reader::Grok(reader)) => (None, None, None, Some(reader.sessions()), None, None),
            Some(Reader::Pi(reader)) => (None, None, None, None, Some(reader.sessions()), None),
            Some(Reader::Kiro(reader)) => (None, None, None, None, None, Some(reader.sessions())),
            None => (None, None, None, None, None, None),
        };
        codex
            .into_iter()
            .flatten()
            .chain(claude.into_iter().flatten())
            .chain(opencode.into_iter().flatten())
            .chain(grok.into_iter().flatten())
            .chain(pi.into_iter().flatten())
            .chain(kiro.into_iter().flatten())
    }

    /// The finished report may include previously read checkouts. Check the
    /// entire captured scope before publishing their combined totals.
    pub(crate) async fn verify_scope(&self) -> Result<(), RpcError> {
        if self.trust.historical_usage_authority().await? != self.authority {
            return Err(denied());
        }
        let permit = self
            .trust
            .inner
            .conversation_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let reservation = Arc::new(
            self.trust
                .worktree_binding_reservation(&self.document)
                .await?,
        );
        let held = Arc::clone(&reservation);
        let scope = Arc::clone(&self.scope);
        let storage = self.trust.inner._endpoint.paths().directory().to_owned();
        let opencode_image = match &self.reader {
            Some(Reader::OpenCode(reader)) => Some(reader.image()),
            _ => None,
        };
        let current = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let current = Scope::capture(
                &scope.workspace,
                &storage,
                scope.identity.0,
                held.1.document(),
            )?;
            if let Some(image) = opencode_image {
                image.verify().map_err(usage_io)?;
            }
            Ok::<_, RpcError>(current == *scope)
        })
        .await
        .map_err(|_| unavailable())??;
        if self.trust.historical_usage_authority().await? != self.authority {
            return Err(denied());
        }
        drop(reservation);
        if !current {
            return Err(stale());
        }
        Ok(())
    }

    /// Read an increment after checking the selected checkout and trust grant.
    /// A canceled or stale scan must be reopened before it can continue.
    pub async fn read(&mut self, session: &str) -> Result<HistoricalUsageIncrement, RpcError> {
        let permit = self
            .trust
            .inner
            .conversation_readers
            .clone()
            .try_acquire_owned()
            .map_err(|_| busy())?;
        let reservation = Arc::new(
            self.trust
                .worktree_binding_reservation(&self.document)
                .await?,
        );
        if self.trust.historical_usage_authority().await? != self.authority {
            return Err(denied());
        }
        let path = self
            .reader
            .as_ref()
            .and_then(|reader| match reader {
                Reader::Codex(reader) => reader.session_workspace(session),
                Reader::Claude(reader) => reader.session_workspace(session),
                Reader::OpenCode(reader) => reader.session_workspace(session),
                Reader::Grok(reader) => reader.session_workspace(session),
                Reader::Pi(reader) => reader.session_workspace(session),
                Reader::Kiro(reader) => reader.session_workspace(session),
            })
            .ok_or_else(unavailable)?
            .to_owned();
        let session = session.to_owned();
        let mut reader = self.reader.take().ok_or_else(unavailable)?;
        let storage = self.trust.inner._endpoint.paths().directory().to_owned();
        let scope = Arc::clone(&self.scope);
        let held = Arc::clone(&reservation);
        let (reader, batch) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let document = held.1.document();
            scope.verify(&storage, document, &path)?;
            let batch = match &mut reader {
                Reader::Codex(reader) => reader.read(&session),
                Reader::Claude(reader) => reader.read(&session),
                Reader::OpenCode(reader) => reader.read(&session),
                Reader::Grok(reader) => reader.read(&session),
                Reader::Pi(reader) => reader.read(&session),
                Reader::Kiro(reader) => reader.read(&session),
            }
            .map_err(usage_io)?;
            scope.verify(&storage, document, &path)?;
            Ok::<_, RpcError>((reader, batch))
        })
        .await
        .map_err(|_| unavailable())??;
        if self.trust.historical_usage_authority().await? != self.authority {
            return Err(denied());
        }
        drop(reservation);
        self.reader = Some(reader);
        Ok(batch)
    }
}

impl Scope {
    fn capture(
        root: &Path,
        storage: &Path,
        expected: (u64, u64),
        document: &Document,
    ) -> Result<Self, RpcError> {
        let identity = directory_identity(root)?;
        if identity.0 != expected {
            return Err(stale());
        }
        if document.worktrees.len() > MAX_LINKED_WORKTREES {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "historical usage worktree scope exceeds its bound",
            ));
        }
        let linked = document
            .worktrees
            .values()
            .filter_map(|tree| {
                let path = Path::new(&tree.path);
                if path == root || tree.status != WorktreeStatus::Ready {
                    return None;
                }
                linked_scope(root, storage, document, path)
                    .map(|checkout| (path.to_owned(), checkout))
            })
            .collect();
        Ok(Self {
            workspace: root.to_owned(),
            identity,
            linked,
        })
    }

    fn verify(&self, storage: &Path, document: &Document, path: &Path) -> Result<(), RpcError> {
        if directory_identity(&self.workspace)? != self.identity {
            return Err(stale());
        }
        if path != self.workspace.as_path()
            && !self.linked.get(path).is_some_and(|known| {
                linked_scope(&self.workspace, storage, document, path).as_ref() == Some(known)
            })
        {
            return Err(stale());
        }
        Ok(())
    }
}

fn linked_scope(
    root: &Path,
    storage: &Path,
    document: &Document,
    path: &Path,
) -> Option<LinkedScope> {
    let mut matches = document
        .worktrees
        .iter()
        .filter(|(_, tree)| Path::new(&tree.path) == path);
    let (id, tree) = matches.next()?;
    if tree.status != WorktreeStatus::Ready || matches.next().is_some() {
        return None;
    }
    let (directory, registration) =
        crate::repository::worktrees::open_terminal_checkout(root, storage, path)?;
    let metadata = directory.metadata().ok()?;
    Some(LinkedScope {
        id: id.clone(),
        identity: ((metadata.dev(), metadata.ino()), metadata.created().ok()?),
        registration,
    })
}

fn directory_identity(path: &Path) -> Result<DirectoryIdentity, RpcError> {
    ConfinedDirectory::open(path)
        .and_then(|directory| directory.durable_identity())
        .map_err(|_| stale())
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn denied() -> RpcError {
    error(
        RpcErrorCode::Unauthorized,
        "trusted workspace required for historical usage",
    )
}

fn stale() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "historical usage workspace scope changed",
    )
}

fn busy() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "transcript readers are busy",
    )
}

fn unavailable() -> RpcError {
    error(RpcErrorCode::Gone, "historical usage is unavailable")
}

fn usage_io(failure: io::Error) -> RpcError {
    match failure.kind() {
        io::ErrorKind::InvalidData => busy(),
        io::ErrorKind::FileTooLarge => error(
            RpcErrorCode::ResourceExhausted,
            "historical usage transcript exceeds its bound",
        ),
        io::ErrorKind::Interrupted => stale(),
        _ => unavailable(),
    }
}
