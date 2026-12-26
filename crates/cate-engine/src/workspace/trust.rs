use crate::RuntimeEndpoint;
use crate::repository::GrantEnd;
use crate::workspace::ReservedWorktrees;
mod agent_activity;
mod agent_edits;
mod agent_policy;
mod historical_usage;
mod hook_peer;
mod processes;
use cate_foundation::{ConfinedDirectory, ConfinedFileWriter, JsonStore, StoreError};
use cate_protocol::trust_rpc::{TrustChange, TrustCursor, TrustHealth, TrustSnapshot};
pub use historical_usage::TrustedHistoricalCodexUsage;
pub(crate) use historical_usage::TrustedHistoricalUsage;
pub(crate) use hook_peer::HookPeer;
pub(crate) use processes::CallerScope;
pub(crate) use processes::CallerTargetError;
pub(crate) use processes::ConversationFeeds;
pub(crate) use processes::TerminalLaunchScope;
pub(crate) use processes::TerminalWork;
pub(crate) use processes::{
    CaptureFailure, CaptureOptions, CaptureOutput, MAX_CAPTURE_BYTES, MAX_CAPTURE_TIME,
};
pub(crate) use processes::{KEPT_AGENT, ReturnedAgent};
pub use processes::{
    MAX_PTY_IO_BYTES, MAX_TRUSTED_PROCESSES, TrustedProcess, TrustedProcessError, TrustedProcessId,
    TrustedProcessSpec, TrustedProcessStatus,
};
pub(crate) use processes::{ProcessLifetime, TerminalProcessLaunch};
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    fmt, io,
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Semaphore, watch};

const MAX_TRUST_WORKER_WAITERS: usize = 16;
const MAX_REPOSITORY_WORK: usize = 8;
/// How long a change waits for the one that runs. Shorter than the shortest
/// call that can wait, so that its refusal still arrives.
const REPOSITORY_CHANGE_WAIT: std::time::Duration = std::time::Duration::from_secs(8);
/// How long a worktree operation waits for a terminal that is starting.
const WORKTREE_RESERVATION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Keeps other changes to the repository out while any copy of it lives.
type RepositoryLane = Arc<tokio::sync::OwnedMutexGuard<()>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustError {
    AlreadyStarted,
    Capacity,
    Conflict,
    Storage,
    Stopped,
    Exhausted,
    Work,
}
impl fmt::Display for TrustError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AlreadyStarted => "trust authority already started",
            Self::Capacity => "trust worker busy",
            Self::Conflict => "trust decision changed",
            Self::Storage => "trust storage blocked",
            Self::Stopped => "trust authority stopped",
            Self::Exhausted => "trust revisions exhausted",
            Self::Work => "trusted process cleanup failed",
        })
    }
}
impl Error for TrustError {}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    trusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant: Option<[u8; 16]>,
}
impl Stored {
    fn valid(&self) -> bool {
        self.format == 1
    }
}
struct State {
    store: JsonStore<Stored>,
    stored: Option<Stored>,
    revision: u64,
    last: Option<(TrustChange, TrustSnapshot)>,
    processes: processes::Processes,
    agent_hooks: agent_policy::Preferences,
}
struct Inner {
    state: Mutex<State>,
    changed: watch::Sender<TrustSnapshot>,
    workers: Arc<Semaphore>,
    worker_waiters: Arc<Semaphore>,
    skill_observer: Arc<Semaphore>,
    worktree_binding_operations: Arc<tokio::sync::Mutex<()>>,
    /// Held by the one change to the repository that runs.
    repository_changes: Arc<tokio::sync::Mutex<()>>,
    /// Repository work that runs outside the trust worker. Stopping waits for it.
    repository_work: Arc<Semaphore>,
    repository_waiters: Arc<Semaphore>,
    /// The current grant, for Git with the user's setup.
    git_grant: Mutex<crate::repository::GitGrant>,
    conversation_readers: Arc<Semaphore>,
    accepting: AtomicBool,
    /// Set when this owner stops, which also ends Git that runs hooks.
    /// Set where Git may stay silent for another time than usual.
    git_silence: std::sync::OnceLock<std::time::Duration>,
    process_admission: AtomicBool,
    process_activity: watch::Sender<usize>,
    process_lifetime: watch::Sender<ProcessLifetime>,
    /// Changes when a process ended and its output is complete.
    process_exits: watch::Sender<(usize, u64)>,
    agent_activity: watch::Sender<Option<cate_protocol::agent_rpc::ActivitySnapshot>>,
    agent_changes: watch::Sender<()>,
    agent_edit_changes: watch::Sender<()>,
    /// Taken only while `state` is held.
    agent_edits: Mutex<agent_edits::EditStore>,
    edit_captures: agent_edits::Captures,
    patch_history: crate::repository::patch_history::PatchHistory,
    cleanup_requested: Arc<AtomicBool>,
    /// A prompt longer than a terminal takes at once is being typed.
    typing_long_prompt: AtomicBool,
    root_identity: (u64, u64),
    /// The workspace settings: the `cli*` caller policy and the terminal
    /// scrollback.
    settings: crate::workspace::SettingsView,
    /// Set where the runtime may download public model rates.
    model_rates: std::sync::OnceLock<Arc<crate::agent_usage::ModelRates>>,
    /// True once this owner stops. Detached work ends on it.
    stopping: watch::Sender<bool>,
    _endpoint: Arc<RuntimeEndpoint>,
}

impl TrustHandle {
    pub(crate) fn subscribe(&self) -> watch::Receiver<TrustSnapshot> {
        self.inner.changed.subscribe()
    }

    /// Live terminal screens adopt a changed workspace scrollback.
    pub(crate) async fn apply_workspace_scrollback(&self, lines: u16) {
        let _ = self
            .process_work_with_capacity(true, move |_, state| {
                state.processes.apply_workspace_scrollback(Some(lines));
            })
            .await;
    }

    /// The workspace default shell a new terminal launch prefers.
    pub(crate) fn default_shell_path(&self) -> Option<std::path::PathBuf> {
        self.inner.settings.default_shell_path()
    }

    /// The Cate API policy callers are admitted under now.
    pub(crate) fn cli_policy(&self) -> cate_protocol::cli_rpc::CliPolicy {
        self.inner.settings.cli_policy()
    }

    /// Run `work` beside the caller, and drop it when the workspace stops: the
    /// process may live on, so nothing may rely on its exit.
    pub(crate) fn spawn_until_stopped(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut stopping = self.inner.stopping.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = stopping.wait_for(|stopping| *stopping) => {}
                () = work => {}
            }
        });
    }

    /// Prices usage with public model rates, downloaded once a day.
    pub(crate) fn enable_model_rates(&self) {
        let directory = self.inner._endpoint.paths().directory();
        let _ = self
            .inner
            .model_rates
            .set(crate::agent_usage::ModelRates::new(directory));
    }

    /// Agents observe the Cate API policy; tell them it moved.
    pub(crate) fn cli_policy_changed(&self) {
        self.inner.agent_changes.send_replace(());
    }

    /// The workspace checkout a workspace-wide agent CLI read runs in.
    pub(crate) fn workspace_root(&self) -> &std::path::Path {
        self.inner._endpoint.paths().workspace()
    }

    pub(crate) fn skill_state_directory(&self) -> &std::path::Path {
        self.inner._endpoint.paths().directory()
    }

    pub(crate) async fn registered_skill_source(
        &self,
        id: String,
    ) -> Result<cate_protocol::skill_rpc::SkillSource, cate_protocol::RpcError> {
        use cate_protocol::{RpcError, RpcErrorCode};
        self.process_work(move |inner, _| {
            crate::skill_catalog::sources::list(inner._endpoint.paths().directory())?
                .sources
                .into_iter()
                .find(|source| source.id.eq_ignore_ascii_case(&id))
                .ok_or_else(|| RpcError {
                    code: RpcErrorCode::Gone,
                    message: "skill source is no longer registered".into(),
                })
        })
        .await
        .map_err(|cause| RpcError {
            code: if cause == TrustError::Capacity {
                RpcErrorCode::ResourceExhausted
            } else {
                RpcErrorCode::Gone
            },
            message: "workspace skill source worker unavailable".into(),
        })?
    }

    pub(crate) async fn skill_sources(
        &self,
        call: cate_protocol::skill_rpc::Call,
        completed: impl FnOnce(&cate_protocol::Reply) + Send + 'static,
    ) -> cate_protocol::Reply {
        use cate_protocol::{Reply, RpcError, RpcErrorCode};
        match self
            .process_work(move |inner, _| {
                let reply =
                    crate::skill_catalog::sources::call(inner._endpoint.paths().directory(), call);
                completed(&reply);
                reply
            })
            .await
        {
            Ok(reply) => reply,
            Err(cause) => Reply::Error(RpcError {
                code: if cause == TrustError::Capacity {
                    RpcErrorCode::ResourceExhausted
                } else {
                    RpcErrorCode::Gone
                },
                message: "workspace skill source worker unavailable".into(),
            }),
        }
    }

    pub(crate) async fn repository_worktrees(
        &self,
    ) -> Result<cate_protocol::repository_rpc::WorktreeInventory, cate_protocol::RpcError> {
        self.read_repository_records(crate::repository::worktrees::list)
            .await
    }

    pub(crate) async fn recover_worktree_document(&self, document: &crate::DocumentHandle) {
        use cate_protocol::DocumentCommandError;

        if !self.current().trusted {
            return;
        }
        let outcome = async {
            let lane = self.repository_lane(None).await?;
            let (_operation, reservation) = self
                .worktree_binding_reservation(document, ReservedWorktrees::Every)
                .await?;
            let observed = reservation.clone();
            let publications = self
                .worktree_operation(&lane, move |root, storage, identity| {
                    crate::repository::worktrees::recover_document_publications(
                        root,
                        storage,
                        identity,
                        observed.document(),
                    )
                })
                .await?;
            for publication in publications {
                match publication {
                    Ok(publication) => {
                        if let Err(error) = document
                            .publish_worktree(reservation.clone(), publication)
                            .await
                        {
                            eprintln!("Worktree document replay reported: {error:?}");
                            if matches!(
                                error,
                                DocumentCommandError::PersistenceFailure
                                    | DocumentCommandError::PersistenceBlocked
                                    | DocumentCommandError::Stopped
                            ) {
                                break;
                            }
                        }
                    }
                    Err(error) => eprintln!("Worktree verification reported: {}", error.message),
                }
            }
            Ok::<_, cate_protocol::RpcError>(())
        }
        .await;
        if let Err(error) = outcome {
            eprintln!("Worktree document recovery reported: {}", error.message);
        }
    }

    pub(crate) async fn adopt_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::AdoptWorktreeRequest,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, cate_protocol::RpcError> {
        let named = Some(request.registration.clone());
        self.with_worktree_publication(
            document,
            named,
            move |root, storage, reservation, identity| {
                let worktree = crate::repository::worktrees::adopt(root, storage, request)?;
                crate::skill_catalog::reconcile_linked_catalog_skills(
                    root, storage, identity, &worktree,
                );
                let publication = crate::repository::worktrees::adoption_record(
                    storage,
                    &worktree,
                    reservation.document(),
                )?;
                Ok((worktree, publication))
            },
        )
        .await
    }

    pub(crate) async fn create_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::CreateWorktreeRequest,
        cancelled: Arc<AtomicBool>,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, cate_protocol::RpcError> {
        self.with_worktree_publication(document, None, move |root, storage, _, identity| {
            let (worktree, publication) =
                crate::repository::worktrees::create_with_document_record(
                    root,
                    storage,
                    &request.name,
                    &request.commit,
                    &cancelled,
                    identity,
                )?;
            crate::skill_catalog::reconcile_linked_catalog_skills(
                root, storage, identity, &worktree,
            );
            Ok((worktree, publication))
        })
        .await
    }

    pub(crate) async fn start_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::StartWorktreeRequest,
        git: crate::repository::HostedGit,
        github: Option<crate::repository::github::GitHubCli>,
    ) -> Result<cate_protocol::repository_rpc::StartedWorktree, cate_protocol::RpcError> {
        let (trust, document) = (self.clone(), document.clone());
        // Once Git has started, the record follows even if the RPC is canceled.
        tokio::spawn(async move {
            let lane = trust.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
            // Hooks can take long here, and other holders wait for the records.
            let (_, observed) = trust
                .worktree_binding_reservation(&document, ReservedWorktrees::None)
                .await?;
            let known = observed.document().clone();
            drop(observed);
            let storage = trust.storage().to_owned();
            let identity = trust.inner.root_identity;
            let (started, publication) = trust
                .repository_operation(Some(lane.clone()), move |root, _| {
                    let running = AtomicBool::new(false);
                    let (started, publication) = crate::repository::worktrees::start::start(
                        root,
                        &storage,
                        &git,
                        github.as_ref(),
                        &request,
                        &known,
                        &running,
                    )?;
                    if !git
                        .as_ref()
                        .is_some_and(|git| git.limits.grant.ended().is_some())
                    {
                        crate::skill_catalog::reconcile_linked_catalog_skills(
                            root,
                            &storage,
                            identity,
                            &started.worktree,
                        );
                    }
                    Ok((started, publication))
                })
                .await?;
            if let Some(publication) = publication {
                trust.record_worktree(&document, publication).await?;
            }
            drop(lane);
            Ok(started)
        })
        .await
        .map_err(|_| cate_protocol::RpcError {
            code: cate_protocol::RpcErrorCode::Gone,
            message: "Git worktree publication worker stopped".into(),
        })?
    }

    /// Records a worktree whose Git ran without the document's reservation.
    async fn record_worktree(
        &self,
        document: &crate::DocumentHandle,
        publication: crate::repository::worktrees::PublishedWorktree,
    ) -> Result<(), cate_protocol::RpcError> {
        let reserved = match self
            .worktree_binding_reservation(document, ReservedWorktrees::None)
            .await
        {
            Ok((_operation, reservation)) => document
                .publish_worktree(reservation, publication)
                .await
                .is_ok(),
            Err(_) => false,
        };
        if reserved {
            return Ok(());
        }
        Err(cate_protocol::RpcError {
            code: cate_protocol::RpcErrorCode::Conflict,
            message: "The worktree was created, but its entry could not be saved. Open the workspace again to see it.".into(),
        })
    }

    pub(crate) async fn checkout_pull_request(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::CheckoutPullRequestRequest,
        cancelled: Arc<AtomicBool>,
        credential: Option<Arc<crate::repository::pull_request::GitHubCredential>>,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, cate_protocol::RpcError> {
        use crate::repository::{pull_request, worktrees};
        let authority = self.current().cursor;
        let origin = self.read_repository(pull_request::workspace_origin).await?;
        let credential = credential.filter(|credential| credential.applies_to(&origin));
        let proof = pull_request::verify(
            origin,
            &request.repository,
            request.number,
            &request.expected_head,
            credential.as_deref(),
        )
        .await?;
        let trust = self.clone();
        self.with_worktree_publication(document, None, move |root, storage, _, identity| {
            if credential.is_some() && trust.current().cursor != authority {
                return Err(cate_protocol::RpcError {
                    code: cate_protocol::RpcErrorCode::Unauthorized,
                    message: "Workspace authorization changed during pull request checkout".into(),
                });
            }
            let (worktree, publication) = worktrees::create_pull_request_with_credential(
                root,
                storage,
                &request.name,
                proof,
                &cancelled,
                identity,
                credential,
            )?;
            crate::skill_catalog::reconcile_linked_catalog_skills(
                root, storage, identity, &worktree,
            );
            Ok((worktree, publication))
        })
        .await
    }

    pub(crate) async fn forget_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::ForgetWorktreeRequest,
    ) -> Result<(), cate_protocol::RpcError> {
        use crate::repository::worktrees;
        use cate_protocol::{RpcError, RpcErrorCode};
        let trust = self.clone();
        let document = document.clone();
        // Retire the document record first: a failed forget can be retried,
        // and the adoption it leaves can publish its record again.
        tokio::spawn(async move {
            let lane = trust.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
            let reserved = trust
                .registered_worktree(&lane, request.registration.clone())
                .await?;
            let (_operation, reservation) = trust
                .worktree_binding_reservation(&document, reserved)
                .await?;
            let observed = reservation.clone();
            let checked = request.clone();
            let retirement = trust
                .worktree_operation(&lane, move |root, storage, _| {
                    worktrees::forget_retirement(root, storage, &checked, observed.document())
                })
                .await?;
            if let Some(retirement) = retirement {
                document
                    .publish_worktree(reservation, retirement)
                    .await
                    .map_err(|_| RpcError {
                        code: RpcErrorCode::Conflict,
                        message: "Git worktree document record could not be retired".into(),
                    })?;
            }
            trust
                .worktree_operation(&lane, move |root, storage, _| {
                    worktrees::forget(root, storage, request)
                })
                .await
        })
        .await
        .map_err(|_| RpcError {
            code: RpcErrorCode::Gone,
            message: "Git worktree publication worker stopped".into(),
        })?
    }

    pub(crate) async fn remove_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::RemoveWorktreeRequest,
        cancelled: Arc<AtomicBool>,
    ) -> Result<cate_protocol::repository_rpc::WorktreeArchive, cate_protocol::RpcError> {
        let named = Some(request.registration.clone());
        self.with_worktree_publication(
            document,
            named,
            move |root, storage, reservation, identity| {
                crate::repository::worktrees::remove(
                    root,
                    storage,
                    request,
                    reservation,
                    &cancelled,
                    identity,
                )
            },
        )
        .await
    }

    /// Delete a worktree's checkout and branch, then its panels and records.
    pub(crate) async fn discard_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::DiscardWorktreeRequest,
        git: crate::repository::HostedGit,
    ) -> Result<cate_protocol::repository_rpc::DiscardedWorktree, cate_protocol::RpcError> {
        use crate::repository::worktrees::discard;
        use cate_protocol::{RpcError, RpcErrorCode};
        let conflict = |message: &str| RpcError {
            code: RpcErrorCode::Conflict,
            message: message.into(),
        };
        let trust = self.clone();
        let document = document.clone();
        discard::answers_only(&request.discard)?;
        // Once Git has started, the records follow even if the RPC is canceled.
        tokio::spawn(async move {
            let lane = trust.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
            let reserved = ReservedWorktrees::One(request.worktree.clone());
            let (_operation, reservation) =
                trust.worktree_binding_reservation(&document, reserved).await?;
            let newer = document
                .check_worktree_panels(&request.worktree, &request.discard)
                .await
                .map_err(|_| {
                    conflict("The worktree's panels could not be checked. Nothing was removed.")
                })?;
            if !newer.is_empty() {
                return Err(conflict(
                    "A program or unsaved edit in this worktree was not part of your answer. Nothing was removed.",
                ));
            }
            let observed = reservation.clone();
            let (worktree, agreed) = (request.worktree.clone(), request.discard.clone());
            // Clients stop offering it until Git is done. A removal without
            // this mark is still right, so a failure does not stop it.
            let _ = document
                .set_worktree_status(&worktree, cate_model::WorktreeStatus::Removing)
                .await;
            let removed = async {
            let (mut receipt, retirement) = trust
                .worktree_operation(&lane, move |root, storage, _| {
                    let running = AtomicBool::new(false);
                    let receipt = discard::discard(
                        root,
                        &git,
                        &request,
                        observed.document(),
                        &running,
                    )?;
                    let retirement = discard::retire(
                        root,
                        storage,
                        &git,
                        &request.worktree,
                        observed.document(),
                        &running,
                    )?;
                    Ok((receipt, retirement))
                })
                .await?;
            let kept = "The worktree was removed, but its panels and entry are still there. Discard it again.";
            let stay = document
                .release_worktree_panels(&worktree, &agreed)
                .await
                .map_err(|_| conflict(kept))?;
            receipt.panels_kept = stay.len() as u32;
            if let Some(retirement) = retirement
                && stay.is_empty()
            {
                document
                    .publish_worktree(reservation, retirement)
                    .await
                    .map_err(|_| conflict(kept))?;
            }
            Ok(receipt)
            }
            .await;
            // Its record is gone, unless something kept it.
            let _ = document
                .set_worktree_status(&worktree, cate_model::WorktreeStatus::Ready)
                .await;
            removed
        })
        .await
        .map_err(|_| RpcError {
            code: RpcErrorCode::Gone,
            message: "Git worktree worker stopped".into(),
        })?
    }

    /// Let Git forget the checkouts that are gone, then retire every record it
    /// lists none for, or only the one asked for, with its panels.
    pub(crate) async fn forget_missing_worktrees(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::ForgetMissingWorktreesRequest,
        git: crate::repository::HostedGit,
    ) -> Result<(), cate_protocol::RpcError> {
        use crate::repository::worktrees::{discard, overview};
        use cate_protocol::{RpcError, RpcErrorCode};
        let conflict = |message: &str| RpcError {
            code: RpcErrorCode::Conflict,
            message: message.into(),
        };
        let trust = self.clone();
        let document = document.clone();
        discard::answers_only(&request.discard)?;
        tokio::spawn(async move {
            let lane = trust.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
            let (operation, reservation) = trust
                .worktree_binding_reservation(&document, ReservedWorktrees::None)
                .await?;
            let user_git = git.clone();
            let mut missing = trust
                .worktree_operation(&lane, move |root, _, _| {
                    overview::prune(root, &user_git)?;
                    overview::missing(root, reservation.document())
                })
                .await?;
            drop(operation);
            if let Some(only) = request.worktree {
                if !missing.contains(&only) {
                    return Err(conflict(
                        "Git lists this worktree, or could not say. Its entry was kept.",
                    ));
                }
                missing = [only].into();
            }
            // One refusal keeps them all.
            for worktree in &missing {
                let newer = document
                    .check_worktree_panels(worktree, &request.discard)
                    .await
                    .map_err(|_| conflict("The panels in one of them could not be checked."))?;
                if !newer.is_empty() {
                    return Err(conflict(
                        "A program or unsaved edit in one of them was not part of your answer.",
                    ));
                }
            }
            let mut stayed = false;
            for worktree in missing {
                let reserved = ReservedWorktrees::One(worktree.clone());
                let (_operation, reservation) = trust
                    .worktree_binding_reservation(&document, reserved)
                    .await?;
                let observed = reservation.clone();
                let (git, id) = (git.clone(), worktree.clone());
                let retirement = trust
                    .worktree_operation(&lane, move |root, storage, _| {
                        // It can have come back since.
                        if !overview::missing(root, observed.document())?.contains(&id) {
                            return Ok(None);
                        }
                        let running = AtomicBool::new(false);
                        discard::retire(root, storage, &git, &id, observed.document(), &running)
                    })
                    .await?;
                let Some(retirement) = retirement else {
                    continue;
                };
                let kept = |_| conflict("An entry could not be removed. Clean up again.");
                let stay = document
                    .release_worktree_panels(&worktree, &request.discard)
                    .await
                    .map_err(kept)?;
                if !stay.is_empty() {
                    stayed = true;
                    continue;
                }
                document
                    .publish_worktree(reservation, retirement)
                    .await
                    .map_err(kept)?;
            }
            if stayed {
                return Err(conflict(
                    "A panel with newer work stays open, and so does its entry. Clean up again.",
                ));
            }
            Ok(())
        })
        .await
        .map_err(|_| RpcError {
            code: RpcErrorCode::Gone,
            message: "Git worktree worker stopped".into(),
        })?
    }

    pub(crate) async fn verify_worktree_archive(
        &self,
        request: cate_protocol::repository_rpc::VerifyWorktreeArchiveRequest,
        cancelled: Arc<AtomicBool>,
    ) -> Result<cate_protocol::repository_rpc::WorktreeArchive, cate_protocol::RpcError> {
        let lane = self.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
        self.worktree_operation(&lane, move |root, storage, identity| {
            crate::repository::worktrees::verify_archive(
                root, storage, request, &cancelled, identity,
            )
        })
        .await
    }

    pub(crate) async fn restore_worktree(
        &self,
        document: &crate::DocumentHandle,
        request: cate_protocol::repository_rpc::RestoreWorktreeRequest,
        cancelled: Arc<AtomicBool>,
    ) -> Result<cate_protocol::repository_rpc::LinkedWorktree, cate_protocol::RpcError> {
        let named = Some(request.registration.clone());
        self.with_worktree_publication(
            document,
            named,
            move |root, storage, reservation, identity| {
                let (worktree, publication) = crate::repository::worktrees::restore(
                    root,
                    storage,
                    request,
                    reservation,
                    &cancelled,
                    identity,
                )?;
                crate::skill_catalog::reconcile_linked_catalog_skills(
                    root, storage, identity, &worktree,
                );
                Ok((worktree, publication))
            },
        )
        .await
    }

    async fn with_worktree_publication<T: Send + 'static>(
        &self,
        document: &crate::DocumentHandle,
        registration: Option<cate_protocol::file_rpc::FilePath>,
        mutate: impl FnOnce(
            &std::path::Path,
            &std::path::Path,
            &crate::WorktreeBindingReservation,
            (u64, u64),
        ) -> Result<
            (T, Option<crate::repository::worktrees::PublishedWorktree>),
            cate_protocol::RpcError,
        > + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        use cate_protocol::{RpcError, RpcErrorCode};
        let trust = self.clone();
        let document = document.clone();
        // Keep the repository operation and its reservation alive through the
        // native work and durable metadata receipt, even if the RPC is canceled.
        tokio::spawn(async move {
            let lane = trust.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
            let reserved = match registration {
                Some(registration) => trust.registered_worktree(&lane, registration).await?,
                None => ReservedWorktrees::None,
            };
            let (_operation, reservation) =
                trust.worktree_binding_reservation(&document, reserved).await?;
            let (result, publication, reservation) = trust.worktree_operation(&lane, move |root, storage, identity| {
                let (result, publication) = mutate(root, storage, &reservation, identity)?;
                Ok((result, publication, reservation))
            }).await?;
            if let Some(publication) = publication {
                document.publish_worktree(reservation, publication).await.map_err(|_| RpcError {
                    code: RpcErrorCode::Conflict,
                    message: "Git worktree operation is recorded but its document record could not be saved. Retry the same operation.".into(),
                })?;
            }
            Ok(result)
        }).await.map_err(|_| RpcError {
            code: RpcErrorCode::Gone,
            message: "Git worktree publication worker stopped".into(),
        })?
    }

    /// The worktree a change to the checkout of `registration` reserves. Its
    /// record keeps naming that checkout while the caller holds `lane`.
    async fn registered_worktree(
        &self,
        lane: &RepositoryLane,
        registration: cate_protocol::file_rpc::FilePath,
    ) -> Result<ReservedWorktrees, cate_protocol::RpcError> {
        let recorded = self
            .worktree_operation(lane, move |_, storage, _| {
                crate::repository::worktrees::recorded(storage, &registration)
            })
            .await?;
        Ok(recorded.map_or(ReservedWorktrees::None, ReservedWorktrees::One))
    }

    async fn worktree_binding_reservation(
        &self,
        document: &crate::DocumentHandle,
        worktrees: ReservedWorktrees,
    ) -> Result<
        (
            tokio::sync::OwnedMutexGuard<()>,
            crate::WorktreeBindingReservation,
        ),
        cate_protocol::RpcError,
    > {
        use cate_protocol::{DocumentCommandError, RpcError, RpcErrorCode};

        let operation = self
            .inner
            .worktree_binding_operations
            .clone()
            .lock_owned()
            .await;
        let trust = self.current();
        if !trust.trusted || !trust.decided || trust.health != TrustHealth::Ready {
            return Err(RpcError {
                code: RpcErrorCode::Unauthorized,
                message: "trusted workspace required for Git repository operations".into(),
            });
        }
        let waiting = tokio::time::Instant::now();
        let reservation = loop {
            match document.reserve_worktrees(worktrees.clone()).await {
                Err(DocumentCommandError::LimitExceeded)
                    if waiting.elapsed() < WORKTREE_RESERVATION_WAIT =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                result => break result,
            }
        }
        .map_err(|cause| RpcError {
            code: match cause {
                DocumentCommandError::LimitExceeded => RpcErrorCode::ResourceExhausted,
                DocumentCommandError::Stopped => RpcErrorCode::Gone,
                _ => RpcErrorCode::Conflict,
            },
            message: "could not reserve durable worktree bindings".into(),
        })?;
        Ok((operation, reservation))
    }

    /// The caller took `lane` before any worktree binding reservation. Taken
    /// the other way round, two changes would wait for each other.
    async fn worktree_operation<T: Send + 'static>(
        &self,
        lane: &RepositoryLane,
        operation: impl FnOnce(
            &std::path::Path,
            &std::path::Path,
            (u64, u64),
        ) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        let storage = self.inner._endpoint.paths().directory().to_owned();
        let workspace_identity = self.inner.root_identity;
        self.repository_operation(Some(lane.clone()), move |root, _| {
            operation(root, &storage, workspace_identity)
        })
        .await
    }

    /// The runtime's private folder.
    pub(crate) fn git_limits(&self) -> crate::repository::GitLimits {
        crate::repository::GitLimits {
            silence: (self.inner.git_silence.get().copied())
                .unwrap_or(crate::repository::GIT_SILENCE),
            grant: self.inner.git_grant().clone(),
        }
    }

    pub(crate) fn set_git_silence(&self, silence: std::time::Duration) {
        let _ = self.inner.git_silence.set(silence);
    }

    pub(crate) fn storage(&self) -> &std::path::Path {
        self.inner._endpoint.paths().directory()
    }

    pub(crate) async fn read_repository<T: Send + 'static>(
        &self,
        read: impl FnOnce(&std::path::Path) -> Result<T, cate_protocol::RpcError> + Send + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        self.repository_operation(None, move |root, _| read(root))
            .await
    }

    /// A change to the repository or to what the runtime prepared for one.
    pub(crate) async fn repository_index_operation<T: Send + 'static>(
        &self,
        operation: impl FnOnce(
            &std::path::Path,
            &std::path::Path,
            &TrustCursor,
        ) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        let lane = self.repository_lane(Some(REPOSITORY_CHANGE_WAIT)).await?;
        let storage = self.storage().to_owned();
        self.repository_operation(Some(lane), move |root, cursor| {
            operation(root, &storage, cursor)
        })
        .await
    }

    /// `read_repository` that also needs the runtime's private folder.
    pub(crate) async fn read_repository_records<T: Send + 'static>(
        &self,
        read: impl FnOnce(&std::path::Path, &std::path::Path) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        let storage = self.storage().to_owned();
        self.repository_operation(None, move |root, _| read(root, &storage))
            .await
    }

    /// Reads the trusted workspace folder and its records for the runtime
    /// itself. It keeps no person's request waiting.
    pub(crate) async fn observe_repository<T: Send + 'static>(
        &self,
        read: impl FnOnce(&std::path::Path, &std::path::Path) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        use std::os::unix::fs::MetadataExt;
        let inner = self.inner.clone();
        let unavailable = || cate_protocol::RpcError {
            code: cate_protocol::RpcErrorCode::Gone,
            message: "The workspace folder is unavailable".into(),
        };
        tokio::task::spawn_blocking(move || {
            let check = || {
                let trusted = {
                    let current = inner.changed.borrow();
                    current.trusted && current.decided && current.health == TrustHealth::Ready
                };
                let same_root = std::fs::symlink_metadata(inner._endpoint.paths().workspace())
                    .is_ok_and(|root| (root.dev(), root.ino()) == inner.root_identity);
                (trusted && same_root).then_some(()).ok_or_else(unavailable)
            };
            check()?;
            let paths = inner._endpoint.paths();
            let result = read(paths.workspace(), paths.directory())?;
            check()?;
            Ok(result)
        })
        .await
        .map_err(|_| unavailable())?
    }

    pub(crate) async fn read_worktree_repository<T: Send + 'static>(
        &self,
        selection: cate_protocol::repository_rpc::WorktreeRepositorySelection,
        read: impl FnOnce(
            &mut crate::repository::RepositoryRead<'_>,
            &ConfinedDirectory,
        ) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        let storage = self.inner._endpoint.paths().directory().to_owned();
        self.read_repository(move |root| {
            crate::repository::worktrees::read_selected(root, &storage, &selection, read)
        })
        .await
    }

    /// Waits for the repository change that runs, for at most `limit`.
    async fn repository_lane(
        &self,
        limit: Option<std::time::Duration>,
    ) -> Result<RepositoryLane, cate_protocol::RpcError> {
        let lane = self.inner.repository_changes.clone().lock_owned();
        let Some(limit) = limit else {
            return Ok(Arc::new(lane.await));
        };
        tokio::time::timeout(limit, lane)
            .await
            .map(Arc::new)
            .map_err(|_| cate_protocol::RpcError {
                code: cate_protocol::RpcErrorCode::Conflict,
                message: "Another Git operation is still running in this workspace. Try again when it has finished.".into(),
            })
    }

    /// Runs `work` outside the trust worker, between a check of trust and the
    /// workspace folder and another check of the folder. Reads pass no `lane`.
    async fn repository_operation<T: Send + 'static>(
        &self,
        lane: Option<RepositoryLane>,
        work: impl FnOnce(&std::path::Path, &TrustCursor) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        use cate_protocol::{RpcError, RpcErrorCode};
        let denied = || RpcError {
            code: RpcErrorCode::Unauthorized,
            message: "trusted workspace required for Git repository operations".into(),
        };
        let unavailable = |cause: TrustError| RpcError {
            code: if cause == TrustError::Capacity {
                RpcErrorCode::ResourceExhausted
            } else {
                RpcErrorCode::Gone
            },
            message: "workspace trust worker unavailable".into(),
        };
        let permit = {
            let _waiter = self
                .inner
                .repository_waiters
                .try_acquire()
                .map_err(|_| unavailable(TrustError::Capacity))?;
            self.inner
                .repository_work
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| unavailable(TrustError::Stopped))?
        };
        let cursor = self
            .process_work_with_capacity(true, move |inner, state| {
                let current = inner.verify(state).map_err(|_| denied())?;
                if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
                    return Err(denied());
                }
                inner.verify_process_root(state).map_err(|_| denied())?;
                Ok(current.cursor)
            })
            .await
            .map_err(unavailable)??;
        let inner = self.inner.clone();
        // These stay with the work, which goes on when its caller is gone.
        let (result, _held) = tokio::task::spawn_blocking(move || {
            let result = work(inner._endpoint.paths().workspace(), &cursor);
            (result, (lane, permit))
        })
        .await
        .map_err(|_| {
            self.inner.block();
            unavailable(TrustError::Work)
        })?;
        let checked = self
            .process_work_with_capacity(true, |inner, state| inner.verify_process_root(state))
            .await;
        match checked {
            Ok(Ok(_)) => result,
            // What finished while the runtime stops still counts.
            Err(TrustError::Stopped) => result,
            Ok(Err(_)) => Err(denied()),
            Err(cause) => Err(unavailable(cause)),
        }
    }

    /// Keep project skill writes ordered with trust changes and root checks.
    pub(crate) async fn write_project_skill<T: Send + 'static>(
        &self,
        automatic: bool,
        write: impl FnOnce(&std::path::Path, ConfinedFileWriter) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        self.process_work_with_capacity(true, move |inner, state| {
            inner.project_skill(state, automatic, write)
        })
        .await
        .map_err(skill_worker_unavailable)?
    }

    /// The single runtime observer uses the same state and trust checks and
    /// yields to in-flight foreground work without taking its admission slot.
    pub(crate) async fn observe_project_skills<T: Send + 'static>(
        &self,
        reconcile: impl FnOnce(
            &std::path::Path,
            ConfinedFileWriter,
        ) -> Result<T, cate_protocol::RpcError>
        + Send
        + 'static,
    ) -> Result<T, cate_protocol::RpcError> {
        let permit = self
            .inner
            .skill_observer
            .clone()
            .try_acquire_owned()
            .map_err(|_| skill_worker_unavailable(TrustError::Capacity))?;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut state = match inner.state.try_lock() {
                Ok(state) => state,
                Err(TryLockError::WouldBlock) => return Err(TrustError::Capacity),
                Err(TryLockError::Poisoned(_)) => {
                    inner.block();
                    return Err(TrustError::Storage);
                }
            };
            if !inner.accepting.load(Ordering::Acquire) {
                return Err(TrustError::Stopped);
            }
            Ok(inner.project_skill(&mut state, false, reconcile))
        })
        .await
        .map_err(|_| {
            self.inner.block();
            skill_worker_unavailable(TrustError::Work)
        })?
        .map_err(skill_worker_unavailable)?
    }

    /// Install or remove the selected provider's workspace hook entries.
    /// The bridge executable is supplied by the native host.
    pub async fn configure_agent_hooks(
        &self,
        provider: cate_model::AgentProvider,
        bridge: Option<std::path::PathBuf>,
    ) -> Result<bool, TrustedProcessError> {
        self.process_work(move |inner, state| {
            let current = inner.verify(state).map_err(TrustedProcessError::Trust)?;
            if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
                return Err(TrustedProcessError::Untrusted);
            }
            inner.verify_process_root(state)?;
            crate::agent_hooks::configure(
                inner._endpoint.paths().workspace(),
                provider,
                bridge.as_deref(),
            )
            .map_err(TrustedProcessError::Io)
        })
        .await
        .map_err(TrustedProcessError::Trust)?
    }
}
/// Sole decision owner. Current services may observe decisions; concrete trusted
/// resource starts and joined revocation still need their own owner integration.
pub struct TrustOwner {
    inner: Arc<Inner>,
}
#[derive(Clone)]
pub struct TrustHandle {
    inner: Arc<Inner>,
}
impl RuntimeEndpoint {
    pub async fn open_trust(
        self: Arc<Self>,
        settings: crate::workspace::SettingsView,
    ) -> io::Result<TrustOwner> {
        self.trust_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                io::Error::new(io::ErrorKind::AlreadyExists, TrustError::AlreadyStarted)
            })?;
        let loading = self.clone();
        let (state, root_identity) = tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::MetadataExt;
            let metadata = std::fs::metadata(loading.paths().workspace())?;
            let identity = (metadata.dev(), metadata.ino());
            let mut store = JsonStore::new(
                &loading.paths().directory().join("trust.json"),
                4096,
                Stored::valid,
            )?;
            let stored = store.load_strict()?;
            if stored.as_ref().is_some_and(|stored| stored.trusted)
                && let Err(error) = crate::repository::worktrees::recover(
                    loading.paths().workspace(),
                    loading.paths().directory(),
                    identity,
                )
            {
                eprintln!("Worktree recovery reported: {}", error.message);
            }
            Ok::<_, StoreError>((
                State {
                    agent_hooks: agent_policy::Preferences::load(
                        &loading.paths().directory().join("agent-hook-policy.json"),
                    )?,
                    store,
                    stored,
                    revision: 0,
                    last: None,
                    processes: processes::Processes::default(),
                },
                identity,
            ))
        })
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
        let initial = TrustSnapshot {
            cursor: TrustCursor {
                epoch: self.epoch().clone(),
                revision: 0,
            },
            trusted: state.stored.as_ref().is_some_and(|stored| stored.trusted),
            decided: state.stored.is_some(),
            health: TrustHealth::Ready,
        };
        Ok(TrustOwner {
            inner: Arc::new(Inner {
                state: Mutex::new(state),
                changed: watch::channel(initial).0,
                workers: Arc::new(Semaphore::new(1)),
                worker_waiters: Arc::new(Semaphore::new(MAX_TRUST_WORKER_WAITERS)),
                skill_observer: Arc::new(Semaphore::new(1)),
                worktree_binding_operations: Arc::new(tokio::sync::Mutex::new(())),
                repository_changes: Arc::default(),
                repository_work: Arc::new(Semaphore::new(MAX_REPOSITORY_WORK)),
                repository_waiters: Arc::new(Semaphore::new(MAX_TRUST_WORKER_WAITERS)),
                git_grant: Mutex::default(),
                conversation_readers: Arc::new(Semaphore::new(2)),
                accepting: AtomicBool::new(true),
                git_silence: std::sync::OnceLock::new(),
                process_admission: AtomicBool::new(true),
                process_activity: watch::channel(0).0,
                process_lifetime: watch::channel(ProcessLifetime::default()).0,
                agent_activity: watch::channel(Some(cate_protocol::agent_rpc::ActivitySnapshot {
                    cursor: cate_protocol::agent_rpc::ActivityCursor {
                        epoch: self.epoch().clone(),
                        revision: 0,
                    },
                    entries: Vec::new(),
                    turn_completions: Vec::new(),
                    hooks_issues: Vec::new(),
                    permissions: Vec::new(),
                }))
                .0,
                process_exits: watch::channel((0, 0)).0,
                agent_changes: watch::channel(()).0,
                agent_edit_changes: watch::channel(()).0,
                agent_edits: Mutex::default(),
                edit_captures: Default::default(),
                patch_history: Default::default(),
                cleanup_requested: Arc::new(AtomicBool::new(false)),
                typing_long_prompt: AtomicBool::new(false),
                root_identity,
                settings,
                model_rates: std::sync::OnceLock::new(),
                stopping: watch::channel(false).0,
                _endpoint: self,
            }),
        })
    }
}
impl TrustOwner {
    pub fn handle(&self) -> TrustHandle {
        TrustHandle {
            inner: self.inner.clone(),
        }
    }
    pub async fn shutdown(&self) -> Result<(), TrustError> {
        self.inner.stop();
        let _skill_observer = self
            .inner
            .skill_observer
            .acquire()
            .await
            .map_err(|_| TrustError::Stopped)?;
        // Git ends with its grant. What ran it must be gone first.
        let _repository_work = self
            .inner
            .repository_work
            .acquire_many(MAX_REPOSITORY_WORK as u32)
            .await
            .map_err(|_| TrustError::Stopped)?;
        let permit = self
            .inner
            .workers
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| TrustError::Stopped)?;
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut state = inner.state.lock().map_err(|_| TrustError::Storage)?;
            inner.stop_processes(&mut state)
        })
        .await
        .map_err(|_| TrustError::Work)??;
        Ok(())
    }
}
impl Drop for TrustOwner {
    fn drop(&mut self) {
        self.inner.stop();
        self.inner.emergency_stop_processes();
    }
}
impl Inner {
    fn git_grant(&self) -> std::sync::MutexGuard<'_, crate::repository::GitGrant> {
        self.git_grant
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Ends the current grant for Git. The next one starts with a new grant.
    fn end_git_grant(&self) -> crate::repository::GitGrant {
        let ended = std::mem::take(&mut *self.git_grant());
        ended.end(GrantEnd::Withdrawn);
        ended
    }

    fn project_skill<T>(
        &self,
        state: &mut State,
        automatic: bool,
        write: impl FnOnce(&std::path::Path, ConfinedFileWriter) -> Result<T, cate_protocol::RpcError>,
    ) -> Result<T, cate_protocol::RpcError> {
        use cate_protocol::{RpcError, RpcErrorCode};
        let denied = || RpcError {
            code: RpcErrorCode::Unauthorized,
            message: "trusted workspace required to install skills".into(),
        };
        let current = self.verify(state).map_err(|_| denied())?;
        if !current.trusted || !current.decided || current.health != TrustHealth::Ready {
            return Err(denied());
        }
        if automatic && !self.settings.cli_policy().skills {
            return Err(denied());
        }
        self.verify_process_root(state).map_err(|_| denied())?;
        let root = self._endpoint.paths().workspace();
        let writer =
            ConfinedFileWriter::open_matching(root, self.root_identity).map_err(|_| denied())?;
        write(root, writer)
    }

    fn publish(&self, mut value: TrustSnapshot) {
        self.changed.send_modify(|current| {
            if !self.accepting.load(Ordering::Acquire) {
                value.trusted = false;
                value.health = TrustHealth::Stopped;
            }
            value.cursor.revision = value.cursor.revision.max(current.cursor.revision);
            *current = value;
        });
        self.agent_changes.send_replace(());
    }
    fn verify(&self, state: &mut State) -> Result<TrustSnapshot, TrustError> {
        let mut current = self.changed.borrow().clone();
        if current.health == TrustHealth::Blocked {
            self.stop_processes(state)?;
            return Err(TrustError::Storage);
        }
        if match state.store.read_only() {
            Ok(value) => value != state.stored,
            Err(_) => true,
        } {
            current.trusted = false;
            current.health = TrustHealth::Blocked;
            state.revision = state.revision.saturating_add(1);
            current.cursor.revision = state.revision;
            self.publish(current);
            self.stop_processes(state)?;
            return Err(TrustError::Storage);
        }
        Ok(current)
    }
    fn block(&self) {
        let mut blocked = self.changed.borrow().clone();
        blocked.trusted = false;
        blocked.health = TrustHealth::Blocked;
        blocked.cursor.revision = blocked.cursor.revision.saturating_add(1);
        self.publish(blocked);
    }
    fn stop(&self) {
        if !self.accepting.swap(false, Ordering::AcqRel) {
            return;
        }
        self.process_admission.store(false, Ordering::Release);
        self.stopping.send_replace(true);
        if let Some(rates) = self.model_rates.get() {
            rates.close();
        }
        self.git_grant().end(GrantEnd::Stopping);
        self.agent_activity.send_modify(|_| {});
        let mut stopped = self.changed.borrow().clone();
        stopped.trusted = false;
        stopped.health = TrustHealth::Stopped;
        stopped.cursor.revision = stopped.cursor.revision.saturating_add(1);
        self.publish(stopped);
    }
}

fn skill_worker_unavailable(cause: TrustError) -> cate_protocol::RpcError {
    use cate_protocol::{RpcError, RpcErrorCode};
    RpcError {
        code: if cause == TrustError::Capacity {
            RpcErrorCode::ResourceExhausted
        } else {
            RpcErrorCode::Gone
        },
        message: "workspace trust worker unavailable".into(),
    }
}
impl TrustHandle {
    /// Observed state only, not a permit to start executable work.
    pub fn current(&self) -> TrustSnapshot {
        self.inner.changed.borrow().clone()
    }
    pub async fn snapshot(&self) -> Result<TrustSnapshot, TrustError> {
        match self.work(None).await {
            Err(TrustError::Storage) if self.current().health == TrustHealth::Blocked => {
                Ok(self.current())
            }
            result => result,
        }
    }
    /// Verify durable trust after bounded foreground admission.
    pub(crate) async fn verified_snapshot(&self) -> Result<TrustSnapshot, TrustError> {
        self.process_work_with_capacity(true, |inner, state| inner.verify(state))
            .await?
    }
    pub async fn change(&self, request: TrustChange) -> Result<TrustSnapshot, TrustError> {
        self.work(Some(request)).await
    }
    /// The worker, once everything before this in the bounded line is done.
    async fn worker(&self) -> Result<tokio::sync::OwnedSemaphorePermit, TrustError> {
        let _waiter = self
            .inner
            .worker_waiters
            .try_acquire()
            .map_err(|_| TrustError::Capacity)?;
        let workers = self.inner.workers.clone();
        workers
            .acquire_owned()
            .await
            .map_err(|_| TrustError::Stopped)
    }
    /// Fills the line before the worker until the permit goes.
    #[cfg(test)]
    pub(crate) fn fill_worker_line(&self) -> tokio::sync::OwnedSemaphorePermit {
        let places = u32::try_from(MAX_TRUST_WORKER_WAITERS).unwrap();
        let line = self.inner.worker_waiters.clone();
        line.try_acquire_many_owned(places).unwrap()
    }
    async fn work(&self, request: Option<TrustChange>) -> Result<TrustSnapshot, TrustError> {
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TrustError::Stopped);
        }
        let permit = self.worker().await?;
        if !self.inner.accepting.load(Ordering::Acquire) {
            return Err(TrustError::Stopped);
        }
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if !inner.accepting.load(Ordering::Acquire) {
                return Err(TrustError::Stopped);
            }
            let mut state = inner.state.lock().map_err(|_| {
                inner.block();
                TrustError::Storage
            })?;
            let mut current = inner.verify(&mut state)?;
            if !inner.accepting.load(Ordering::Acquire) {
                return Err(TrustError::Stopped);
            }
            let Some(request) = request else {
                return Ok(current);
            };
            if let Some((previous, reply)) = &state.last
                && previous == &request
            {
                return Ok(reply.clone());
            }
            if request.expected != current.cursor {
                return Err(TrustError::Conflict);
            }
            if request.trusted == current.trusted && current.decided {
                return Ok(current);
            }
            let final_revision = match state.revision.checked_add(2) {
                Some(revision) => revision,
                None => {
                    inner.block();
                    inner.stop_processes(&mut state)?;
                    return Err(TrustError::Exhausted);
                }
            };
            current.trusted = false;
            current.health = TrustHealth::Changing;
            current.cursor.revision = final_revision - 1;
            inner.publish(current.clone());
            inner.stop_processes(&mut state)?;
            let mut grant = [0; 16];
            if request.trusted {
                cate_foundation::fill_random(&mut grant).map_err(|_| {
                    inner.block();
                    TrustError::Storage
                })?;
            }
            let stored = Stored {
                format: 1,
                trusted: request.trusted,
                grant: request.trusted.then_some(grant),
            };
            let saved = state.store.save(&stored);
            state.revision = final_revision;
            current.cursor.revision = final_revision;
            match saved {
                Ok(()) => {
                    state.stored = Some(stored);
                    current.trusted = request.trusted;
                    current.decided = true;
                    current.health = TrustHealth::Ready;
                    inner.publish(current.clone());
                    if !inner.accepting.load(Ordering::Acquire) {
                        return Err(TrustError::Stopped);
                    }
                    state.last = Some((request, current.clone()));
                    Ok(current)
                }
                Err(_) => {
                    current.trusted = false;
                    current.health = TrustHealth::Blocked;
                    inner.publish(current);
                    Err(TrustError::Storage)
                }
            }
        })
        .await
        .map_err(|_| {
            self.inner.block();
            TrustError::Storage
        })?
    }
    pub async fn poll(&self, after: Option<TrustCursor>) -> TrustSnapshot {
        let mut changes = self.inner.changed.subscribe();
        loop {
            let snapshot = changes.borrow_and_update().clone();
            if after.as_ref() != Some(&snapshot.cursor)
                || matches!(snapshot.health, TrustHealth::Stopped | TrustHealth::Blocked)
            {
                return snapshot;
            }
            if tokio::time::timeout(std::time::Duration::from_secs(25), changes.changed())
                .await
                .is_err()
            {
                return changes.borrow().clone();
            }
        }
    }
}

#[cfg(test)]
#[path = "trust/phase2_daemon_shutdown.rs"]
mod phase2_daemon_shutdown;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_ends_work_that_runs_beside_the_workspace() {
        let fixture = cate_test_support::TestRun::new_in(std::path::Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        std::fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = Arc::new(config.acquire_local_endpoint().unwrap())
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let (held, ended) = tokio::sync::oneshot::channel::<()>();
        owner.handle().spawn_until_stopped(async move {
            let _held = held;
            std::future::pending::<()>().await;
        });
        owner.shutdown().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), ended)
            .await
            .expect("the work must end with the workspace")
            .unwrap_err();
    }
    use cate_test_support::TestRun;
    use std::{fs, path::Path};

    #[tokio::test]
    async fn idle_trust_changes_do_not_wake_the_process_reaper() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = Arc::new(config.acquire_local_endpoint().unwrap())
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let handle = owner.handle();
        let activity = handle.process_activity();

        for trusted in [true, false] {
            let decision = handle
                .change(TrustChange {
                    expected: handle.current().cursor,
                    trusted,
                })
                .await
                .unwrap();
            assert_eq!(decision.trusted, trusted);
            assert_eq!(*activity.borrow(), 0);
            assert!(!activity.has_changed().unwrap());
        }
        owner.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_stop_waits_for_a_held_lock_instead_of_reporting_running_work() {
        use crate::runtime_rpc::StopAdmission;
        use crate::text_buffers::{TextBufferOptions, TextBufferOwner};

        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
        let directory =
            Arc::new(cate_foundation::ConfinedDirectory::open(config.runtime.workspace()).unwrap());
        let texts =
            TextBufferOwner::new(directory, &endpoint, TextBufferOptions::default()).unwrap();
        let resources = endpoint.clone().open_bulk_resources().unwrap();
        let owner = endpoint
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let admission = StopAdmission {
            resources,
            processes: owner.handle(),
            text: texts.handle(),
        };

        let inner = owner.handle().inner.clone();
        let (held, ready) = tokio::sync::oneshot::channel();
        let holder = std::thread::spawn(move || {
            let _state = inner.state.lock().unwrap();
            held.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
        });
        ready.await.unwrap();
        assert!(
            admission
                .freeze_for_request(0, crate::runtime_rpc::Quiet::Processes, None)
                .await
                .unwrap()
        );
        holder.join().unwrap();
        owner.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn queued_trust_checks_release_cancelled_slots_and_reverify_after_waiting() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let owner = Arc::new(config.acquire_local_endpoint().unwrap())
            .open_trust(crate::workspace::SettingsView::defaults())
            .await
            .unwrap();
        let handle = owner.handle();
        handle
            .change(TrustChange {
                expected: handle.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let worker = handle.inner.workers.acquire().await.unwrap();
        let mut checks: Vec<_> = (0..MAX_TRUST_WORKER_WAITERS)
            .map(|_| Box::pin(handle.verified_snapshot()))
            .collect();
        std::future::poll_fn(|context| {
            use std::future::Future;
            for check in &mut checks {
                assert!(check.as_mut().poll(context).is_pending());
            }
            std::task::Poll::Ready(())
        })
        .await;
        assert_eq!(handle.verified_snapshot().await, Err(TrustError::Capacity));
        assert_eq!(handle.snapshot().await, Err(TrustError::Capacity));
        drop(checks.pop());
        assert_eq!(handle.inner.worker_waiters.available_permits(), 1);

        fs::write(config.runtime.directory().join("trust.json"), b"{").unwrap();
        drop(worker);
        for check in checks {
            assert_eq!(check.await, Err(TrustError::Storage));
        }
        assert_eq!(handle.current().health, TrustHealth::Blocked);
        assert_eq!(
            handle.inner.worker_waiters.available_permits(),
            MAX_TRUST_WORKER_WAITERS
        );
        owner.shutdown().await.unwrap();
    }

    #[test]
    fn revision_exhaustion_blocks_the_authority_without_wrapping_or_granting() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                let root = fixture.root().join("p");
                fs::create_dir(&root).unwrap();
                let config = crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                let owner = Arc::new(config.acquire_local_endpoint().unwrap())
                    .open_trust(crate::workspace::SettingsView::defaults())
                    .await
                    .unwrap();
                let handle = owner.handle();
                let granted = handle
                    .change(TrustChange {
                        expected: handle.current().cursor,
                        trusted: true,
                    })
                    .await
                    .unwrap();
                assert!(granted.trusted);
                handle.inner.state.lock().unwrap().revision = u64::MAX;
                let mut exhausted = handle.current();
                exhausted.cursor.revision = u64::MAX;
                handle.inner.publish(exhausted.clone());
                assert_eq!(
                    handle
                        .change(TrustChange {
                            expected: exhausted.cursor.clone(),
                            trusted: false
                        })
                        .await,
                    Err(TrustError::Exhausted)
                );
                let blocked = handle.poll(Some(exhausted.cursor)).await;
                assert_eq!(blocked.cursor.revision, u64::MAX);
                assert!(!blocked.trusted);
                assert_eq!(blocked.health, TrustHealth::Blocked);
                owner.shutdown().await.unwrap();
            });
    }
    #[test]
    fn cancelled_trust_waiters_retain_the_actual_worker_and_shutdown_drains_it() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(15), async {
                    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
                    let root = fixture.root().join("p");
                    fs::create_dir(&root).unwrap();
                    let config =
                        crate::EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
                    let endpoint = Arc::new(config.acquire_local_endpoint().unwrap());
                    let owner = endpoint
                        .clone()
                        .open_trust(crate::workspace::SettingsView::defaults())
                        .await
                        .unwrap();
                    assert!(
                        endpoint
                            .clone()
                            .open_trust(crate::workspace::SettingsView::defaults())
                            .await
                            .is_err()
                    );
                    let handle = owner.handle();
                    let holding = handle.inner.clone();
                    let (ready, waiting) = tokio::sync::oneshot::channel();
                    let (release, released) = std::sync::mpsc::channel();
                    let holder = std::thread::spawn(move || {
                        let _lock = holding.state.lock().unwrap();
                        ready.send(()).unwrap();
                        released
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .unwrap();
                    });
                    waiting.await.unwrap();
                    let request = TrustChange {
                        expected: handle.current().cursor,
                        trusted: true,
                    };
                    let changing = handle.clone();
                    let task = tokio::spawn(async move { changing.change(request).await });
                    while handle.inner.workers.available_permits() != 0 {
                        tokio::task::yield_now().await;
                    }
                    task.abort();
                    assert!(task.await.unwrap_err().is_cancelled());
                    let line = handle.fill_worker_line();
                    assert_eq!(handle.snapshot().await, Err(TrustError::Capacity));
                    drop(line);
                    let mut shutdown = Box::pin(owner.shutdown());
                    std::future::poll_fn(|cx| {
                        assert!(std::future::Future::poll(shutdown.as_mut(), cx).is_pending());
                        std::task::Poll::Ready(())
                    })
                    .await;
                    assert_eq!(handle.current().health, TrustHealth::Stopped);
                    release.send(()).unwrap();
                    holder.join().unwrap();
                    shutdown.await.unwrap();
                    assert!(!config.runtime.directory().join("trust.json").exists());
                    assert_eq!(
                        handle
                            .change(TrustChange {
                                expected: handle.current().cursor,
                                trusted: true
                            })
                            .await,
                        Err(TrustError::Stopped)
                    );
                    drop(owner);
                    drop(handle);
                    drop(endpoint);
                    assert!(config.acquire_local_endpoint().is_ok());
                })
                .await
                .expect("trust worker fixture deadline");
            });
    }
}
