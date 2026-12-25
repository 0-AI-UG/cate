use cate_foundation::{ConfinedDirectory, ConfinedFileWriter};
use cate_protocol::{
    Reply, RpcError, RpcErrorCode, RpcMethod,
    file_rpc::FilePath,
    repository_rpc::{
        self as rpc, LinkedCheckout, LinkedWorktree, MAX_LINKED_WORKTREES, WorktreeInventory,
    },
};
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_GIT_LINK_BYTES: usize = 4096;
const DOT_GIT: &str = ".git";
pub(crate) mod apply_command;
mod branch_mutation;
mod branches;
mod checkouts;
mod combined;
mod comparison;
mod fetch;
mod git_identity;
pub(crate) mod github;
mod history;
mod index_edits;
mod merge;
mod monitor;
mod open_pull_request;
pub(crate) mod patch;
pub(crate) mod patch_history;
mod pull;
pub(crate) mod pull_request;
mod push;
mod remotes;
pub(crate) mod snapshot;
mod stash;
mod status;
mod upstream;
mod user_git;
mod user_remote;
pub(crate) mod worktrees;
pub(crate) use comparison::{read_file_sides, verify_sides_scope};
pub(crate) use git_identity::GitIdentity;
pub(crate) use index_edits::commit::cleanup_signing_stages;
pub(crate) use monitor::RepositoryMonitor;
pub(crate) use user_git::{
    Grant as GitGrant, GrantEnd, HostedGit, Limits as GitLimits, SILENCE as GIT_SILENCE, UserGit,
};

pub(crate) async fn open_worktree_text(
    trust: &crate::TrustHandle,
    files: crate::TextBuffers,
    request: cate_protocol::file_rpc::text::OpenWorktree,
) -> Result<Result<cate_protocol::file_rpc::text::OpenedWorktree, crate::TextBufferError>, RpcError>
{
    use std::sync::atomic::Ordering;

    let interruption = status::Interruption::default();
    let cancelled = interruption.flag();
    trust
        .read_repository_records(move |root, storage| {
            let open = files.open_worktree_snapshot(|workspace, limit| {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(unverifiable());
                }
                let observed = worktrees::capture_workspace_file(
                    root,
                    storage,
                    workspace,
                    &request.checkout,
                    &request.path,
                    limit,
                )?;
                if cancelled.load(Ordering::Relaxed) {
                    return Err(unverifiable());
                }
                Ok(observed)
            });
            match open {
                Ok(result) => result.map(Ok),
                Err(failure) => Ok(Err(failure)),
            }
        })
        .await
}

/// What the runtime's host supplies to Git operations.
pub(crate) struct HostGit<'a> {
    pub credential: Option<&'a Arc<pull_request::GitHubCredential>>,
    pub identity: &'a Arc<GitIdentity>,
    /// Their login shell names the user's Git and its environment.
    pub sessions: Option<&'a crate::TerminalSessions>,
    /// Whether discarding a worktree closes its panels.
    pub close_worktree_panels: bool,
}

pub(crate) async fn call(
    trust: &crate::TrustHandle,
    document: &crate::DocumentHandle,
    monitor: &Arc<RepositoryMonitor>,
    host: HostGit<'_>,
    texts: crate::TextBuffers,
    request: cate_transport::RpcRequest,
) -> Reply {
    let HostGit {
        credential,
        identity: git_identity,
        sessions,
        close_worktree_panels,
    } = host;
    match rpc::Call::decode(request.method, request.params) {
        Ok(rpc::Call::Worktrees(())) => {
            bounded_reply::<rpc::Worktrees>(trust.repository_worktrees().await)
        }
        Ok(rpc::Call::WatchCheckouts(request)) => {
            bounded_reply::<rpc::WatchCheckouts>(monitor.watch_checkouts(request).await)
        }
        Ok(rpc::Call::AdoptWorktree(request)) => {
            bounded_reply::<rpc::AdoptWorktree>(trust.adopt_worktree(document, request).await)
        }
        Ok(rpc::Call::ForgetWorktree(request)) => {
            bounded_reply::<rpc::ForgetWorktree>(trust.forget_worktree(document, request).await)
        }
        Ok(rpc::Call::CreateWorktree(request)) => {
            let interruption = status::Interruption::default();
            bounded_reply::<rpc::CreateWorktree>(
                trust
                    .create_worktree(document, request, interruption.flag())
                    .await,
            )
        }
        Ok(rpc::Call::MergeWorktree(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let git_identity = Arc::clone(git_identity);
            bounded_reply::<rpc::MergeWorktree>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        merge::merge_worktree(
                            root,
                            storage,
                            &git,
                            request,
                            &git_identity,
                            &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::UpdateWorktree(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let git_identity = Arc::clone(git_identity);
            bounded_reply::<rpc::UpdateWorktree>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        merge::update_worktree(
                            root,
                            storage,
                            &git,
                            request,
                            &git_identity,
                            &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::CheckoutPullRequest(request)) => {
            let interruption = status::Interruption::default();
            bounded_reply::<rpc::CheckoutPullRequest>(
                trust
                    .checkout_pull_request(
                        document,
                        request,
                        interruption.flag(),
                        credential.cloned(),
                    )
                    .await,
            )
        }
        Ok(rpc::Call::InspectPullRequest(request)) => {
            let authority = trust.current().cursor;
            let origin = trust.read_repository(pull_request::workspace_origin).await;
            let result = match origin {
                Ok(origin) => {
                    let credential = credential
                        .filter(|credential| credential.applies_to(&origin))
                        .map(Arc::as_ref);
                    let inspected =
                        pull_request::inspect(origin.clone(), request, credential).await;
                    if credential.is_some()
                        && inspected.is_ok()
                        && (trust
                            .read_repository(pull_request::workspace_origin)
                            .await
                            .ok()
                            .as_ref()
                            != Some(&origin)
                            || trust.current().cursor != authority)
                    {
                        Err(error(
                            RpcErrorCode::Unauthorized,
                            "Workspace authorization changed during pull request inspection",
                        ))
                    } else {
                        inspected
                    }
                }
                Err(error) => Err(error),
            };
            bounded_reply::<rpc::InspectPullRequest>(result)
        }
        Ok(rpc::Call::RemoveWorktree(request)) => {
            let interruption = status::Interruption::default();
            bounded_reply::<rpc::RemoveWorktree>(
                trust
                    .remove_worktree(document, request, interruption.flag())
                    .await,
            )
        }
        Ok(rpc::Call::ReadWorktreeBases(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let credential = credential.cloned();
            let read = trust.read_repository(move |root| {
                if request.fetch {
                    let origin = rpc::FetchRemoteRequest { remote: None };
                    fetch::fetch(root, &git, origin, credential.as_deref(), &cancelled)?;
                }
                let branches = worktrees::start::bases(root, &cancelled)?;
                let default = worktrees::start::default_base(root, &git, &cancelled)?;
                Ok((root.to_owned(), branches, default))
            });
            let bases = match read.await {
                // Branches are enough when GitHub has no answer.
                Ok((root, branches, default)) => Ok(rpc::WorktreeBases {
                    branches,
                    default,
                    pull_requests: match github_cli(sessions).await {
                        Some(github) => github.open_pull_requests(&root).await,
                        None => None,
                    }
                    .unwrap_or_default(),
                }),
                Err(error) => Err(error),
            };
            bounded_reply::<rpc::ReadWorktreeBases>(bases)
        }
        Ok(rpc::Call::StartWorktree(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let github = match request.from {
                rpc::WorktreeBase::PullRequest(_) => github_cli(sessions).await,
                _ => None,
            };
            bounded_reply::<rpc::StartWorktree>(
                trust.start_worktree(document, request, git, github).await,
            )
        }
        Ok(rpc::Call::OpenPullRequestWorktree(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let github = github_cli(sessions).await;
            let credential = credential.cloned();
            bounded_reply::<rpc::OpenPullRequestWorktree>(
                open_pull_request::open(trust, document, git, github, credential, request).await,
            )
        }
        Ok(rpc::Call::WorktreeSummary(request)) => {
            if !request.valid() {
                return Reply::Error(error(
                    RpcErrorCode::InvalidRequest,
                    "too many worktrees to discard",
                ));
            }
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeSummary>(
                trust
                    .read_worktree_repository(request.checkout, move |repo, _| {
                        repo.git = git;
                        worktrees::discard::summary(repo, &request.discarding, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeSummaries(())) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeSummaries>(
                trust
                    .read_repository_records(move |root, storage| {
                        worktrees::overview::summaries(root, storage, &git, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ForgetMissingWorktrees(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            bounded_reply::<rpc::ForgetMissingWorktrees>(
                trust
                    .forget_missing_worktrees(document, request, git, close_worktree_panels)
                    .await,
            )
        }
        Ok(rpc::Call::MoveEditor(request)) => bounded_reply::<rpc::MoveEditor>(
            worktrees::editor::switch(trust.workspace_root(), document, &texts, request).await,
        ),
        Ok(rpc::Call::InitializeRepository(())) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            bounded_reply::<rpc::InitializeRepository>(
                trust
                    .repository_index_operation(move |root, _, _| {
                        worktrees::overview::initialize(root, &git)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::WorktreePullRequests(request)) => {
            let checkouts = trust
                .read_repository_records(move |root, storage| {
                    Ok((
                        root.to_owned(),
                        worktrees::overview::branches(root, storage)?,
                    ))
                })
                .await;
            let found = match checkouts {
                Ok((root, checkouts)) => {
                    let named: Vec<_> = checkouts
                        .iter()
                        .filter_map(|checkout| {
                            let path = match &checkout.path {
                                FilePath::Utf8(path) => Some(path),
                                _ => None,
                            };
                            let only = request.only.as_ref();
                            if only
                                .is_some_and(|only| !path.is_some_and(|path| only.contains(path)))
                            {
                                return None;
                            }
                            let number = path.and_then(|path| request.numbers.get(path));
                            let name = number.map(u32::to_string).or(checkout.branch.clone())?;
                            Some((checkout.path.clone(), name))
                        })
                        .collect();
                    match github_cli(sessions).await {
                        Some(github) => {
                            let (mut report, heads) =
                                github.checkout_pull_requests(&root, named).await;
                            let git = user_git(trust, sessions).await.ok().flatten();
                            let interruption = status::Interruption::default();
                            let cancelled = interruption.flag();
                            trust
                                .read_repository(move |root| {
                                    worktrees::overview::count_past(
                                        root,
                                        git,
                                        &checkouts,
                                        &heads,
                                        &mut report,
                                        &cancelled,
                                    );
                                    Ok(report)
                                })
                                .await
                        }
                        None => Ok(rpc::WorktreePullRequestReport {
                            found: Vec::new(),
                            unknown: named.into_iter().map(|(path, _)| path).collect(),
                        }),
                    }
                }
                Err(error) => Err(error),
            };
            bounded_reply::<rpc::WorktreePullRequests>(found)
        }
        Ok(rpc::Call::PublishBranch(request)) => bounded_reply::<rpc::PublishBranch>(
            publish_branch(trust, sessions, credential, request, false)
                .await
                .map(drop),
        ),
        Ok(rpc::Call::CreatePullRequest(request)) => {
            let published = publish_branch(trust, sessions, credential, request, true).await;
            let created = match published {
                Ok((checkout, branch)) => {
                    let created = match github_cli(sessions).await {
                        Some(github) => github.create_pull_request(&checkout, &branch).await,
                        None => None,
                    };
                    match created {
                        Some(url) => Some(url),
                        None => trust
                            .read_repository(move |root| Ok(remotes::compare_page(root, &branch)))
                            .await
                            .ok()
                            .flatten(),
                    }
                    .map(|url| rpc::CreatedPullRequest { url })
                    .ok_or_else(|| {
                        error(
                            RpcErrorCode::Gone,
                            "Pushed, but could not determine the GitHub URL (no origin remote?).",
                        )
                    })
                }
                Err(error) => Err(error),
            };
            bounded_reply::<rpc::CreatePullRequest>(created)
        }
        Ok(rpc::Call::DiscardWorktree(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            bounded_reply::<rpc::DiscardWorktree>(
                trust
                    .discard_worktree(document, request, git, close_worktree_panels)
                    .await,
            )
        }
        Ok(rpc::Call::VerifyWorktreeArchive(request)) => {
            let interruption = status::Interruption::default();
            bounded_reply::<rpc::VerifyWorktreeArchive>(
                trust
                    .verify_worktree_archive(request, interruption.flag())
                    .await,
            )
        }
        Ok(rpc::Call::RestoreWorktree(request)) => {
            let interruption = status::Interruption::default();
            bounded_reply::<rpc::RestoreWorktree>(
                trust
                    .restore_worktree(document, request, interruption.flag())
                    .await,
            )
        }
        Ok(rpc::Call::Status(())) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::Status>(
                trust
                    .read_repository(move |root| status::read_with(root, git, &cancelled))
                    .await,
            )
        }
        Ok(rpc::Call::PrepareIndexEdit(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::PrepareIndexEdit>(
                trust
                    .repository_index_operation(move |root, storage, authority| {
                        index_edits::prepare(root, storage, authority, &git, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ApplyIndexEdit(plan)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::ApplyIndexEdit>(
                trust
                    .repository_index_operation(move |root, storage, authority| {
                        index_edits::apply(root, storage, authority, &git, plan, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::PrepareCommit(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::PrepareCommit>(
                trust
                    .repository_index_operation(move |root, storage, authority| {
                        index_edits::commit::prepare(root, storage, authority, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::CreateCommit(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let hook_git = git.clone();
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let publication_cancelled = Arc::clone(&cancelled);
            let git_identity = Arc::clone(git_identity);
            let publication = trust
                .repository_index_operation(move |root, storage, authority| {
                    index_edits::commit::apply(
                        root,
                        storage,
                        authority,
                        &git_identity,
                        &git,
                        request,
                        &publication_cancelled,
                    )
                })
                .await;
            bounded_reply::<rpc::CreateCommit>(match publication {
                Ok((mut receipt, hook)) => {
                    // A hook failure or lost checkout authority after publication
                    // cannot turn the already published commit into a failure.
                    receipt.post_commit_hook_warning = trust
                        .repository_index_operation(move |root, storage, authority| {
                            hook.run(root, storage, authority, &hook_git, &cancelled)
                        })
                        .await
                        .is_err();
                    Ok(receipt)
                }
                Err(error) => Err(error),
            })
        }
        Ok(rpc::Call::PrepareDiscard(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::PrepareDiscard>(
                trust
                    .repository_index_operation(move |root, storage, authority| {
                        index_edits::discard::prepare(
                            root, storage, authority, &texts, &git, request, &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ApplyDiscard(plan)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::ApplyDiscard>(
                trust
                    .repository_index_operation(move |root, storage, authority| {
                        index_edits::discard::apply(
                            root, storage, authority, &texts, &git, plan, &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeStatus(selection)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeStatus>(
                trust
                    .read_worktree_repository(selection, move |repo, _| {
                        repo.git = git;
                        status::read_opened(repo, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ResolveExternalFile(request)) => bounded_reply::<rpc::ResolveExternalFile>(
            trust
                .read_repository_records(move |root, storage| {
                    worktrees::resolve_external_file(root, storage, request)
                })
                .await,
        ),
        Ok(rpc::Call::Watch(request)) => {
            bounded_reply::<rpc::Watch>(monitor.watch(trust, request).await)
        }
        Ok(rpc::Call::WorktreeWatch(request)) => {
            bounded_reply::<rpc::WorktreeWatch>(monitor.watch_worktree(trust, request).await)
        }
        Ok(rpc::Call::Diff(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            bounded_reply::<rpc::Diff>(
                trust
                    .read_repository(move |root| comparison::read_with(root, git, request))
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeDiff(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            bounded_reply::<rpc::WorktreeDiff>(
                trust
                    .read_worktree_repository(request.checkout, move |repo, directory| {
                        repo.git = git;
                        comparison::read_opened(repo, directory, request.diff)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ApplyCommand(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            if !request.valid() {
                return Reply::Error(error(
                    RpcErrorCode::InvalidRequest,
                    "invalid Git comparison selection",
                ));
            }
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let rpc::ApplyCommandRequest {
                checkout,
                comparison,
                ignore_whitespace,
                after,
            } = request;
            let command = match checkout {
                Some(checkout) => {
                    trust
                        .read_worktree_repository(checkout, move |repo, directory| {
                            repo.git = git;
                            apply_command::read(
                                repo,
                                directory,
                                comparison.as_ref(),
                                ignore_whitespace,
                                &cancelled,
                            )
                        })
                        .await
                }
                None => {
                    trust
                        .read_repository(move |root| {
                            apply_command::read_primary(
                                root,
                                git,
                                comparison.as_ref(),
                                ignore_whitespace,
                                &cancelled,
                            )
                        })
                        .await
                }
            };
            bounded_reply::<rpc::ApplyCommand>(
                command.and_then(|command| apply_command::part(&command, after.as_ref())),
            )
        }
        Ok(rpc::Call::CombinedDiff(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let result = match combined::Selection::new(request) {
                Err(error) => Err(error),
                Ok((checkout, selection)) => {
                    let interruption = status::Interruption::default();
                    let cancelled = interruption.flag();
                    match checkout {
                        Some(checkout) => {
                            trust
                                .read_worktree_repository(checkout, move |repo, directory| {
                                    repo.git = git;
                                    selection.read(repo, directory, &cancelled)
                                })
                                .await
                        }
                        None => {
                            trust
                                .read_repository(move |root| {
                                    selection.read_primary(root, git, &cancelled)
                                })
                                .await
                        }
                    }
                }
            };
            bounded_reply::<rpc::CombinedDiff>(result)
        }
        Ok(rpc::Call::CombinedStatus(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            if !request.valid() {
                return Reply::Error(error(
                    RpcErrorCode::InvalidRequest,
                    "invalid combined Git inventory selection",
                ));
            }
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let ignore_whitespace = request.ignore_whitespace;
            let result = match request.checkout {
                Some(checkout) => {
                    trust
                        .read_worktree_repository(checkout, move |repo, directory| {
                            repo.git = git;
                            combined::read_status(
                                repo,
                                directory,
                                ignore_whitespace,
                                request.after.as_ref(),
                                &cancelled,
                            )
                        })
                        .await
                }
                None => {
                    trust
                        .read_repository(move |root| {
                            combined::read_primary_status(
                                root,
                                git,
                                ignore_whitespace,
                                request.after.as_ref(),
                                &cancelled,
                            )
                        })
                        .await
                }
            };
            bounded_reply::<rpc::CombinedStatus>(result)
        }
        Ok(rpc::Call::ChangedFiles(comparison)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::ChangedFiles>(
                trust
                    .read_repository(move |root| {
                        status::changed_files_with(root, git, comparison, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::FilteredChangedFiles(comparison)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::FilteredChangedFiles>(
                trust
                    .read_repository(move |root| {
                        status::filtered_changed_files(root, git, comparison, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeChangedFiles(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeChangedFiles>(
                trust
                    .read_worktree_repository(request.checkout, move |repo, directory| {
                        repo.git = git;
                        status::worktree_changed_files(repo, directory, request.area, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeCommitChanges(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeCommitChanges>(
                trust
                    .read_worktree_repository(request.checkout, move |repo, _| {
                        status::worktree_commit_changes(
                            repo,
                            request.id,
                            request.old,
                            request.ignore_whitespace,
                            &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::History(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::History>(
                trust
                    .read_repository(move |root| history::read(root, request, &cancelled))
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeHistory(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeHistory>(
                trust
                    .read_worktree_repository(request.checkout, move |repo, _| {
                        history::read_opened(repo, request.history, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::Branches(())) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::Branches>(
                trust
                    .read_repository(move |root| branches::read(root, &cancelled))
                    .await,
            )
        }
        Ok(rpc::Call::Remotes(())) => {
            bounded_reply::<rpc::Remotes>(trust.read_repository(remotes::read).await)
        }
        Ok(rpc::Call::CreateBranch(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::CreateBranch>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        branch_mutation::create(root, storage, &git, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::SwitchBranch(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::SwitchBranch>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        branch_mutation::switch(root, storage, &git, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::DeleteBranch(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::DeleteBranch>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        branch_mutation::delete(root, storage, &git, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::CleanupBranches(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::CleanupBranches>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        branch_mutation::cleanup(root, storage, &git, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ReadStash(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::ReadStash>(
                trust
                    .read_repository_records(move |root, storage| {
                        stash::read(root, storage, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::ApplyStash(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::ApplyStash>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        stash::apply(root, storage, &git, request, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::FetchRemote(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let credential = credential.cloned();
            bounded_reply::<rpc::FetchRemote>(
                trust
                    .repository_index_operation(move |root, _, _| {
                        fetch::fetch(root, &git, request, credential.as_deref(), &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::PullFastForward(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let credential = credential.cloned();
            bounded_reply::<rpc::PullFastForward>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        pull::pull(
                            root,
                            storage,
                            &git,
                            request,
                            credential.as_deref(),
                            &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::PushBranch(request)) => {
            let git = match user_git(trust, sessions).await {
                Ok(git) => git,
                Err(error) => return Reply::Error(error),
            };
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            let credential = credential.cloned();
            bounded_reply::<rpc::PushBranch>(
                trust
                    .repository_index_operation(move |root, storage, _| {
                        push::push(
                            root,
                            storage,
                            &git,
                            request,
                            credential.as_deref(),
                            &cancelled,
                        )
                    })
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeBranches(selection)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeBranches>(
                trust
                    .read_worktree_repository(selection, move |repo, _| {
                        branches::read_opened(repo, &cancelled)
                    })
                    .await,
            )
        }
        Ok(rpc::Call::BranchComparison(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::BranchComparison>(
                trust
                    .read_repository(move |root| branches::compare(root, request, &cancelled))
                    .await,
            )
        }
        Ok(rpc::Call::WorktreeBranchComparison(request)) => {
            let interruption = status::Interruption::default();
            let cancelled = interruption.flag();
            bounded_reply::<rpc::WorktreeBranchComparison>(
                trust
                    .read_worktree_repository(request.checkout, move |repo, _| {
                        branches::compare_opened(repo, request.comparison, &cancelled)
                    })
                    .await,
            )
        }
        Err(error) => Reply::Error(error),
    }
}

/// The user's Git, or none on a host whose runtime has no login shell.
/// A worktree with a new branch from HEAD, as `repository.startWorktree`
/// makes one, for an agent that starts in it.
pub(crate) async fn start_agent_worktree(
    trust: &crate::TrustHandle,
    document: &crate::DocumentHandle,
    sessions: &crate::TerminalSessions,
    name: String,
) -> Result<cate_model::WorktreeId, RpcError> {
    let git = user_git(trust, Some(sessions)).await?;
    let request = rpc::StartWorktreeRequest {
        name,
        from: rpc::WorktreeBase::Head,
    };
    let started = trust.start_worktree(document, request, git, None).await?;
    let gone = open_pull_request::gone;
    let snapshot = document.snapshot().await.map_err(|_| gone())?;
    open_pull_request::recorded(&snapshot.document, &started.worktree).ok_or_else(gone)
}

/// Remove a worktree that was made for an agent that then could not start.
pub(crate) async fn discard_agent_worktree(
    trust: &crate::TrustHandle,
    document: &crate::DocumentHandle,
    sessions: &crate::TerminalSessions,
    worktree: cate_model::WorktreeId,
) -> Result<rpc::DiscardedWorktree, RpcError> {
    let git = user_git(trust, Some(sessions)).await?;
    let request = rpc::DiscardWorktreeRequest {
        worktree,
        shown: None,
        discard: Default::default(),
    };
    trust.discard_worktree(document, request, git, false).await
}

async fn github_cli(sessions: Option<&crate::TerminalSessions>) -> Option<github::GitHubCli> {
    sessions?.github_cli().await.ok().flatten()
}

/// Pushes the displayed branch and answers its checkout and short name. It goes
/// to its own upstream, or for a `new` pull request to `origin`.
async fn publish_branch(
    trust: &crate::TrustHandle,
    sessions: Option<&crate::TerminalSessions>,
    credential: Option<&Arc<pull_request::GitHubCredential>>,
    request: rpc::PushBranchRequest,
    new: bool,
) -> Result<(PathBuf, String), RpcError> {
    let branch = match &request.expected_branch {
        FilePath::Utf8(name) => name.strip_prefix("refs/heads/").map(str::to_owned),
        _ => None,
    };
    let Some(branch) = branch.filter(|_| request.valid()) else {
        return Err(error(RpcErrorCode::InvalidRequest, "invalid Git branch"));
    };
    let git = user_git(trust, sessions).await?;
    let interruption = status::Interruption::default();
    let cancelled = interruption.flag();
    let credential = credential.cloned();
    let checkout = trust
        .repository_index_operation(move |root, storage, _| {
            let git = git.as_deref().ok_or_else(worktrees::discard::needs_git)?;
            let transfer = user_remote::Transfer {
                git,
                credential: credential.as_deref(),
                patience: git.patience(),
                cancelled: &cancelled,
            };
            if new {
                transfer.publish(root, storage, &request)
            } else {
                transfer.push(root, storage, &request)
            }
        })
        .await?;
    Ok((checkout, branch))
}

pub(crate) async fn user_git(
    trust: &crate::TrustHandle,
    sessions: Option<&crate::TerminalSessions>,
) -> Result<user_git::HostedGit, RpcError> {
    let Some(sessions) = sessions else {
        return Ok(None);
    };
    match sessions.shell_program("git").await {
        Ok(None) => Ok(None),
        // Never convert without the configuration the user's Git would read.
        Ok(Some((None, _))) => Err(error(
            RpcErrorCode::Gone,
            "Git is not on your login shell's PATH.",
        )),
        Ok(Some((Some(executable), environment))) => Ok(Some(Arc::new(user_git::UserGit {
            executable,
            environment,
            storage: trust.storage().to_owned(),
            limits: trust.git_limits(),
        }))),
        Err(crate::TerminalSessionError::Native(crate::TrustedProcessError::Untrusted)) => {
            Err(error(
                RpcErrorCode::Unauthorized,
                "trusted workspace required for Git repository operations",
            ))
        }
        Err(_) => Err(error(
            RpcErrorCode::ResourceExhausted,
            "The login shell is not ready yet. Try again.",
        )),
    }
}

fn bounded_reply<M: RpcMethod>(result: Result<M::Output, RpcError>) -> Reply {
    let output = match result {
        Ok(output) => output,
        Err(error) => return Reply::Error(error),
    };
    match M::reply(&output) {
        Ok(reply)
            if serde_json::to_vec(&reply)
                .is_ok_and(|data| data.len() <= cate_protocol::MAX_CONTROL_BYTES - 128) =>
        {
            reply
        }
        Ok(_) => Reply::Error(error(
            RpcErrorCode::ResourceExhausted,
            "Git response exceeds its size limit",
        )),
        Err(_) => Reply::Error(error(
            RpcErrorCode::Internal,
            "could not encode Git response",
        )),
    }
}

pub(crate) fn inventory(root: &Path) -> Result<WorktreeInventory, RpcError> {
    let problem = |_| {
        error(
            RpcErrorCode::Conflict,
            "Git worktree registrations could not be verified",
        )
    };
    let Some(common) = common_git_dir(root).map_err(problem)? else {
        return Ok(WorktreeInventory {
            repository_present: false,
            linked: Vec::new(),
            records: Vec::new(),
            archives: Vec::new(),
        });
    };
    let mut result = WorktreeInventory {
        repository_present: true,
        linked: Vec::new(),
        records: Vec::new(),
        archives: Vec::new(),
    };
    let registrations = common.join("worktrees");
    let Some(directory) = real_directory(&registrations).map_err(problem)? else {
        return Ok(result);
    };
    for (count, entry) in fs::read_dir(&registrations).map_err(problem)?.enumerate() {
        if count >= MAX_LINKED_WORKTREES {
            return Err(error(
                RpcErrorCode::ResourceExhausted,
                "Git worktree inventory exceeds its limit",
            ));
        }
        let entry = entry.map_err(problem)?;
        if !entry.file_type().map_err(problem)?.is_dir() {
            continue;
        }
        let registration = native(&entry.file_name())
            .ok_or_else(|| error(RpcErrorCode::Conflict, "invalid Git registration name"))?;
        let admin = entry.path();
        let before = real_directory(&admin).map_err(problem)?;
        let (checkout, observation) = checkout(&admin, &common)
            .and_then(|checkout| {
                let registration_id = before.ok_or_else(invalid)?;
                if real_directory(&admin)? != Some(registration_id) {
                    return Err(invalid());
                }
                let observation = match &checkout {
                    RegisteredCheckout::Ready { root, identity } => {
                        Some(worktree_observation(registration_id, *identity, root))
                    }
                    _ => None,
                };
                Ok((checkout.wire()?, observation))
            })
            .unwrap_or((LinkedCheckout::Unverified, None));
        if matches!(&checkout, LinkedCheckout::Ready { path } if native(root.as_os_str()).as_ref() == Some(path))
        {
            continue;
        }
        let locked = match fs::symlink_metadata(admin.join("locked")) {
            Ok(_) => true,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => false,
            Err(cause) => return Err(problem(cause)),
        };
        result.linked.push(LinkedWorktree {
            registration,
            locked,
            checkout,
            observation,
        });
    }
    if real_directory(&registrations).map_err(problem)? != Some(directory) {
        return Err(problem(invalid()));
    }
    result
        .linked
        .sort_unstable_by(|left, right| left.registration.cmp(&right.registration));
    Ok(result)
}

fn worktree_observation(registration: (u64, u64), checkout: (u64, u64), path: &Path) -> String {
    let mut bytes = b"cate-git-worktree-observation-v1\0".to_vec();
    for part in [registration.0, registration.1, checkout.0, checkout.1] {
        bytes.extend_from_slice(&part.to_le_bytes());
    }
    bytes.extend_from_slice(path.as_os_str().as_bytes());
    cate_foundation::sha256_hex(&bytes)
}

fn common_git_dir(root: &Path) -> io::Result<Option<PathBuf>> {
    Ok(git_layout(root, false)?.map(|layout| layout.common))
}

#[derive(PartialEq, Eq)]
struct GitLayout {
    admin: PathBuf,
    common: PathBuf,
    admin_identity: (u64, u64),
    common_identity: (u64, u64),
}

const MAX_GIT_METADATA_BYTES: u64 = 16 * 1024 * 1024;
const MAX_GIT_METADATA_ENTRIES: usize = 65_536;
const MAX_GIT_METADATA_DEPTH: usize = 64;

pub(crate) struct RepositoryRead<'root> {
    repo: gix::Repository,
    root: &'root Path,
    layout: GitLayout,
    /// Decides what changed in the working tree; none without a login shell.
    git: user_git::HostedGit,
}

impl<'root> RepositoryRead<'root> {
    fn open_with(root: &'root Path, git: user_git::HostedGit) -> Result<Option<Self>, RpcError> {
        Ok(Self::open(root)?.map(|read| Self { git, ..read }))
    }

    fn open(root: &'root Path) -> Result<Option<Self>, RpcError> {
        let Some(layout) = git_layout(root, true).map_err(|_| unverifiable())? else {
            return Ok(None);
        };
        Self::open_layout(root, layout).map(Some)
    }

    fn open_layout(root: &'root Path, layout: GitLayout) -> Result<Self, RpcError> {
        verify_read_metadata(&layout)?;
        let options = gix::open::Options::isolated()
            // No repository-configured filter, textconv, or external diff driver.
            .filter_config_section(|meta| meta.source == gix::config::Source::Api)
            .config_overrides([
                "core.useReplaceRefs=false",
                "core.excludesFile=/dev/null",
                "core.attributesFile=/dev/null",
                "gitoxide.objects.allocLimit=16777216",
            ]);
        let repo = gix::open_opts(root, options).map_err(|_| unverifiable())?;
        if repo.workdir() != Some(root)
            || repo.git_dir() != layout.admin
            // Git stores a linked checkout's common directory as "../..".
            // Gitoxide preserves these path components even after anchoring.
            || repo.common_dir().canonicalize().map_err(|_| unverifiable())? != layout.common
            || repo.index_path() != layout.admin.join("index")
        {
            return Err(unverifiable());
        }
        Ok(Self {
            repo,
            root,
            layout,
            git: None,
        })
    }

    fn verify(&self) -> Result<(), RpcError> {
        if git_layout(self.root, true)
            .map_err(|_| unverifiable())?
            .as_ref()
            != Some(&self.layout)
        {
            return Err(unverifiable());
        }
        verify_read_metadata(&self.layout)
    }
}

fn verify_read_metadata(layout: &GitLayout) -> Result<(), RpcError> {
    for path in [
        layout.common.join("config"),
        layout.common.join("packed-refs"),
        layout.common.join("info/exclude"),
        layout.common.join("info/attributes"),
        layout.admin.join("config.worktree"),
        layout.admin.join("index"),
    ] {
        verify_metadata_file(&path)?;
    }
    let objects = layout.common.join("objects");
    if real_directory(&objects)
        .map_err(|_| unverifiable())?
        .is_none()
    {
        return Err(unverifiable());
    }
    let mut budget = MAX_GIT_METADATA_ENTRIES;
    scan_metadata_tree(&objects, 0, &mut budget, None)?;
    for root in std::iter::once(&layout.common)
        .chain((layout.common != layout.admin).then_some(&layout.admin))
    {
        for name in ["refs", "info", "reftable"] {
            let max_file_bytes = (name == "refs").then_some(MAX_GIT_LINK_BYTES as u64);
            scan_metadata_tree(&root.join(name), 0, &mut budget, max_file_bytes)?;
        }
    }
    for entry in fs::read_dir(&layout.admin).map_err(|_| unverifiable())? {
        consume_metadata_entry(&mut budget)?;
        let entry = entry.map_err(|_| unverifiable())?;
        if entry.file_name().as_bytes().starts_with(b"sharedindex.") {
            verify_metadata_file(&entry.path())?;
        }
    }
    for name in ["alternates", "http-alternates"] {
        match fs::symlink_metadata(objects.join("info").join(name)) {
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(unverifiable()),
        }
    }
    Ok(())
}

fn verify_metadata_file(path: &Path) -> Result<(), RpcError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_GIT_METADATA_BYTES => Ok(()),
        Ok(metadata) if metadata.is_file() => Err(metadata_limit()),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(unverifiable()),
    }
}

fn scan_metadata_tree(
    path: &Path,
    depth: usize,
    budget: &mut usize,
    max_file_bytes: Option<u64>,
) -> Result<(), RpcError> {
    if real_directory(path).map_err(|_| unverifiable())?.is_none() {
        return Ok(());
    }
    if depth > MAX_GIT_METADATA_DEPTH {
        return Err(metadata_limit());
    }
    for entry in fs::read_dir(path).map_err(|_| unverifiable())? {
        consume_metadata_entry(budget)?;
        let entry = entry.map_err(|_| unverifiable())?;
        let ty = entry.file_type().map_err(|_| unverifiable())?;
        if ty.is_dir() {
            scan_metadata_tree(&entry.path(), depth + 1, budget, max_file_bytes)?;
        } else if !ty.is_file() {
            return Err(unverifiable());
        } else if let Some(max_file_bytes) = max_file_bytes
            && entry.metadata().map_err(|_| unverifiable())?.len() > max_file_bytes
        {
            return Err(metadata_limit());
        }
    }
    Ok(())
}

fn consume_metadata_entry(budget: &mut usize) -> Result<(), RpcError> {
    *budget = budget.checked_sub(1).ok_or_else(metadata_limit)?;
    Ok(())
}

fn metadata_limit() -> RpcError {
    error(
        RpcErrorCode::ResourceExhausted,
        "Git metadata exceeds its size limit",
    )
}

fn unverifiable() -> RpcError {
    error(
        RpcErrorCode::Conflict,
        "Git repository data could not be verified",
    )
}

fn valid_repository_path(bytes: &[u8]) -> bool {
    !bytes.split(|&b| b == b'/').any(|part| {
        part.is_empty()
            || part == b"."
            || part == b".."
            || part.contains(&0)
            || part.eq_ignore_ascii_case(b".git")
    })
}

fn git_layout(root: &Path, require_reciprocal: bool) -> io::Result<Option<GitLayout>> {
    let workspace = ConfinedDirectory::open(root)?;
    let dot_git = root.join(DOT_GIT);
    let metadata = match fs::symlink_metadata(&dot_git) {
        Ok(metadata) => metadata,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(cause),
    };
    let admin = if metadata.is_dir() {
        dot_git.clone()
    } else if metadata.is_file() {
        root.join(gitfile(&workspace, Path::new(DOT_GIT))?)
            .canonicalize()?
    } else {
        return Err(invalid());
    };
    if require_reciprocal
        && admin != dot_git
        && admin.parent().and_then(Path::file_name) != Some(OsStr::new("worktrees"))
    {
        return Err(invalid());
    }
    let admin_dir = ConfinedDirectory::open(&admin)?;
    let common = match plain_link(&admin_dir, Path::new("commondir")) {
        Ok(path) => admin.join(path).canonicalize()?,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => admin.clone(),
        Err(cause) => return Err(cause),
    };
    if common != admin
        && (admin.parent() != Some(common.join("worktrees").as_path())
            || admin
                .join(plain_link(&admin_dir, Path::new("gitdir"))?)
                .canonicalize()?
                != dot_git)
    {
        return Err(invalid());
    }
    if require_reciprocal && admin != dot_git && common == admin {
        return Err(invalid());
    }
    let admin_identity = real_directory(&admin)?.ok_or_else(invalid)?;
    let common_identity = real_directory(&common)?.ok_or_else(invalid)?;
    // Bound the file before Gitoxide inspects the repository topology.
    admin_dir.read_unaliased(Path::new("HEAD"), MAX_GIT_LINK_BYTES)?;
    if !require_reciprocal {
        gix_discover::is_git(&dot_git).map_err(|_| invalid())?;
    }
    Ok(Some(GitLayout {
        admin,
        common,
        admin_identity,
        common_identity,
    }))
}

pub(crate) fn open_worktree(
    workspace: &Path,
    registration: FilePath,
) -> Result<ConfinedFileWriter, RpcError> {
    open_linked_worktree(workspace, registration)?.ok_or_else(|| {
        error(
            RpcErrorCode::InvalidRequest,
            "cannot mirror a skill into its source workspace",
        )
    })
}

/// The registered linked checkout, or `None` when it is the workspace itself.
pub(crate) fn open_linked_worktree(
    workspace: &Path,
    registration: FilePath,
) -> Result<Option<ConfinedFileWriter>, RpcError> {
    if !registration.is_name() {
        return Err(error(
            RpcErrorCode::InvalidRequest,
            "invalid worktree registration name",
        ));
    }
    let name = crate::workspace::native_path(registration).map_err(|_| {
        error(
            RpcErrorCode::InvalidRequest,
            "invalid worktree registration encoding",
        )
    })?;
    let unverified = || {
        error(
            RpcErrorCode::Conflict,
            "Git worktree registration could not be verified",
        )
    };
    let missing = || error(RpcErrorCode::Gone, "Git worktree checkout is unavailable");
    let common = common_git_dir(workspace)
        .map_err(|_| unverified())?
        .ok_or_else(missing)?;
    let registrations = common.join("worktrees");
    if real_directory(&registrations)
        .map_err(|_| unverified())?
        .is_none()
    {
        return Err(missing());
    }
    let admin = registrations.join(name);
    if real_directory(&admin).map_err(|_| unverified())?.is_none() {
        return Err(missing());
    }
    let RegisteredCheckout::Ready { root, identity } =
        checkout(&admin, &common).map_err(|_| unverified())?
    else {
        return Err(missing());
    };
    if root == workspace {
        return Ok(None);
    }
    ConfinedFileWriter::open_matching(&root, identity)
        .map(Some)
        .map_err(|_| unverified())
}

enum RegisteredCheckout {
    Ready { root: PathBuf, identity: (u64, u64) },
    Missing(PathBuf),
}

impl RegisteredCheckout {
    fn wire(self) -> io::Result<LinkedCheckout> {
        match self {
            Self::Ready { root, .. } => Ok(LinkedCheckout::Ready {
                path: native(root.as_os_str()).ok_or_else(invalid)?,
            }),
            Self::Missing(root) => Ok(LinkedCheckout::Missing {
                path: native(root.as_os_str()).ok_or_else(invalid)?,
            }),
        }
    }
}

fn registered_checkout_path(admin: &Path, common: &Path) -> io::Result<PathBuf> {
    let directory = ConfinedDirectory::open(admin)?;
    read_exact_path(&directory, Path::new("HEAD"))?;
    if admin
        .join(plain_link(&directory, Path::new("commondir"))?)
        .canonicalize()?
        != common
    {
        return Err(invalid());
    }
    let dot_git = admin.join(plain_link(&directory, Path::new("gitdir"))?);
    if dot_git.file_name() != Some(OsStr::new(DOT_GIT)) {
        return Err(invalid());
    }
    dot_git.parent().map(Path::to_owned).ok_or_else(invalid)
}

fn checkout(admin: &Path, common: &Path) -> io::Result<RegisteredCheckout> {
    let base = registered_checkout_path(admin, common)?;
    let Some(identity) = real_directory(&base)? else {
        return Ok(RegisteredCheckout::Missing(base));
    };
    let base = base.canonicalize()?;
    let checkout = ConfinedDirectory::open(&base)?;
    let reciprocal = gitfile(&checkout, Path::new(DOT_GIT))?;
    if base.join(reciprocal).canonicalize()? != admin || real_directory(&base)? != Some(identity) {
        return Err(invalid());
    }
    Ok(RegisteredCheckout::Ready {
        root: base,
        identity,
    })
}

fn read_exact_path(directory: &ConfinedDirectory, path: &Path) -> io::Result<Vec<u8>> {
    let file = directory.read_canonical(path, MAX_GIT_LINK_BYTES)?;
    if file.path != path {
        return Err(invalid());
    }
    Ok(file.bytes)
}

fn gitfile(directory: &ConfinedDirectory, path: &Path) -> io::Result<PathBuf> {
    let bytes = read_exact_path(directory, path)?;
    gix_discover::parse::gitdir(&bytes).map_err(|_| invalid())
}

fn plain_link(directory: &ConfinedDirectory, path: &Path) -> io::Result<OsString> {
    let mut bytes = read_exact_path(directory, path)?;
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes.pop();
    }
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(invalid());
    }
    Ok(OsStr::from_bytes(&bytes).to_owned())
}

fn real_directory(path: &Path) -> io::Result<Option<(u64, u64)>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(Some((metadata.dev(), metadata.ino()))),
        Ok(_) => Err(invalid()),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(cause) => Err(cause),
    }
}

fn native(path: &OsStr) -> Option<FilePath> {
    let native = match path.to_str() {
        Some(text) => FilePath::Utf8(text.to_owned()),
        None => FilePath::UnixBytes(path.as_bytes().to_vec()),
    };
    native.within_limit().then_some(native)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Git worktree registration",
    )
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests;
