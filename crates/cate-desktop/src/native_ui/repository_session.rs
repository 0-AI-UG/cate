use super::repository::{
    ExpandedRepositoryFile, RepositoryAction, RepositoryBranchCleanup, RepositoryBranchDeletion,
    RepositoryDiscard, RepositoryIndexEdit, RepositorySnapshot, RepositorySources,
    WorkingFileAction, attached_branch, branch_cleanup_candidates,
    combined::{CombinedExpansions, CombinedRepository},
    file_path_label,
    images::{ImageKey, ImagePatch, ImageRequest, ImageRevision, RepositoryImages},
    worktrees::{
        PullRequestForm, WorktreeIntegration, WorktreeIntegrationDirection, WorktreeView,
        can_adopt, can_forget, can_open_terminal, can_remove, can_restore, can_review,
        pull_request_intent, terminal_operation, valid_worktree_name,
    },
};
use cate_client::{DocumentConnectionId, DocumentConnectionIssue, LocalEditId, RepositoryReview};
use cate_desktop::{DocumentTransportError, LocalReconnectSession};
use cate_model::{Batch, EpochId, Operation, PanelId, PanelKind, WorktreeId, WorktreeStatus};
use cate_protocol::{
    RpcErrorCode,
    file_rpc::FilePath,
    repository_rpc::{
        AdoptWorktreeRequest, Branch, BranchCleanupReceipt, BranchComparisonRequest,
        BranchInventory, CheckoutPullRequestRequest, CleanupBranchesRequest, CombinedDiffRequest,
        CombinedFileDiff, CombinedRepositoryStatus, CombinedStatusRequest, Comparison,
        CreateBranchRequest, CreateWorktreeRequest, DeleteBranchRequest, DiffRequest, DiffSide,
        DiscardPlan, DiscardRequest, FetchRemoteRequest, FileDiff, ForgetWorktreeRequest,
        HistoryCursor, HistoryPage, HistoryRequest, IndexEdit, IndexEditPlan, IndexEditRequest,
        InspectPullRequestRequest, LinkedCheckout, LinkedWorktree, MergeBranchFastForwardRequest,
        MergeWorktreeRequest, PullFastForwardRequest, PushBranchRequest, RemoveWorktreeRequest,
        RepositoryRevision, RepositoryWatch, RepositoryWatchResult, RestoreWorktreeRequest,
        StashRequest, StashStateRequest, SwitchBranchRequest, UpdateWorktreeOutcome,
        UpdateWorktreeRequest, VerifyWorktreeArchiveRequest, WorktreeArchive, WorktreeArchiveState,
        WorktreeBranchComparisonRequest, WorktreeHistoryRequest, WorktreeInventory,
        WorktreeRepositorySelection, WorktreeWatchCursor, WorktreeWatchRequest,
        WorktreeWatchResult, is_repository_image, valid_branch_name,
    },
};
use std::{collections::BTreeMap, sync::Arc};

mod commit;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum RepositoryScreen {
    #[default]
    Unavailable,
    Closed,
    Open(Arc<RepositorySnapshot>),
}

#[derive(Default)]
pub(super) struct RepositorySession {
    epoch: Option<EpochId>,
    connection: Option<DocumentConnectionId>,
    review: RepositoryReview,
    combined_expansions: CombinedExpansions,
    images: RepositoryImages,
    screen: RepositoryScreen,
    revision: Option<RepositoryRevision>,
    worktree_cursor: Option<WorktreeWatchCursor>,
    pending: bool,
    selected_path: Option<FilePath>,
    requested_file: Option<FilePath>,
    source_request: Option<SourceRequest>,
    source_retry: Option<SourceRequest>,
    branch_mutation: Option<BranchMutation>,
    stash_apply: Option<StashRequest>,
    index_apply: Option<Arc<IndexEditPlan>>,
    /// Stage All / Unstage All: the Changes rows still to prepare and apply.
    index_all: Option<Vec<IndexEditRequest>>,
    commit: commit::CommitController,
    worktree_request: Option<WorktreeRequest>,
    create_intent: Option<CreateWorktreeRequest>,
    pull_request_intent: Option<CheckoutPullRequestRequest>,
    terminal_opening: Option<(LocalEditId, WorktreeTerminal)>,
    /// The last primary review a person closed, shown again on reopen while
    /// its inventory and expanded diffs refresh.
    warm: Option<Arc<RepositorySnapshot>>,
}

#[derive(Debug, PartialEq, Eq)]
enum BranchMutation {
    Create(CreateBranchRequest),
    Switch(SwitchBranchRequest),
    Delete(DeleteBranchRequest),
    Cleanup(CleanupBranchesRequest),
    Fetch(FetchRemoteRequest),
    Pull(PullFastForwardRequest),
    Push(PushBranchRequest),
    Merge(MergeBranchFastForwardRequest),
}

pub(super) struct WorktreeTerminal {
    pub panel: PanelId,
    epoch: EpochId,
    worktree: WorktreeId,
    path: String,
}

impl WorktreeTerminal {
    pub fn matches(&self, client: &LocalReconnectSession) -> bool {
        let Some(snapshot) = client
            .session()
            .core()
            .projection()
            .map(|projection| projection.confirmed())
        else {
            return false;
        };
        super::layout_session::editable_epoch(client) == Some(&self.epoch)
            && snapshot
                .document
                .panels
                .get(&self.panel)
                .is_some_and(|panel| {
                    panel.kind == PanelKind::Terminal
                        && panel.worktree.as_ref() == Some(&self.worktree)
                })
            && snapshot
                .document
                .worktrees
                .get(&self.worktree)
                .is_some_and(|worktree| {
                    worktree.status == WorktreeStatus::Ready && worktree.path == self.path
                })
    }
}

#[derive(Clone)]
enum WorktreeRequest {
    List(Option<String>),
    ValidateAdoption(Box<LinkedWorktree>),
    OpenTerminal(Box<LinkedWorktree>),
    Adopt(Box<LinkedWorktree>),
    CaptureIntegration(WorktreeRepositorySelection, WorktreeIntegrationDirection),
    Integrate(Arc<WorktreeIntegration>),
    CaptureHead,
    Create(CreateWorktreeRequest),
    InspectPullRequest(InspectPullRequestRequest),
    CheckoutPullRequest(CheckoutPullRequestRequest),
    Remove(RemoveWorktreeRequest),
    Restore(RestoreWorktreeRequest),
    VerifyArchive(VerifyWorktreeArchiveRequest),
    RefreshVerifiedArchive(WorktreeArchive),
    Forget(ForgetWorktreeRequest),
}

#[derive(Clone)]
enum SourceRequest {
    History(Option<HistoryCursor>),
    Branches,
    Stash,
    CompareBranch(BranchComparisonRequest),
}

impl RepositorySession {
    pub fn screen(&self) -> &RepositoryScreen {
        &self.screen
    }

    pub fn reconcile(&mut self, client: Option<&LocalReconnectSession>) {
        let (connection, epoch) = client
            .and_then(LocalReconnectSession::repository_connection)
            .map_or((None, None), |(connection, epoch)| {
                (Some(connection), Some(epoch))
            });
        if self.connection != connection || self.epoch != epoch {
            self.connection = connection;
            self.epoch = epoch;
            self.retire();
        }
        self.reconcile_commit_view();
    }

    pub fn open(&mut self) {
        if matches!(self.screen, RepositoryScreen::Closed) {
            if let Some(warm) = self.warm.take() {
                self.reopen_warm(warm);
                return;
            }
            let snapshot = RepositorySnapshot::default();
            self.pending = self.review.set_comparison(snapshot.comparison.clone());
            self.screen = RepositoryScreen::Open(Arc::new(snapshot));
        }
    }

    pub fn open_focused(&mut self, path: FilePath) {
        if matches!(self.screen, RepositoryScreen::Closed) {
            // Files preserves native bytes even when they are UTF-8. Git
            // summaries use UTF-8 for those same paths.
            let path = match path {
                FilePath::UnixBytes(bytes) => match String::from_utf8(bytes) {
                    Ok(path) => FilePath::Utf8(path),
                    Err(error) => FilePath::UnixBytes(error.into_bytes()),
                },
                path => path,
            };
            if let Some(warm) = self.warm.take() {
                if warm.files.iter().any(|file| file.path == path) {
                    self.reopen_warm(warm);
                    self.selected_path = Some(path.clone());
                    self.review.expand(&path);
                    return;
                }
                self.review.clear();
                self.selected_path = None;
            }
            self.open();
            self.compare_combined();
            self.requested_file = Some(path);
        }
    }

    /// Close the view. A loaded primary review stays warm, so reopening shows
    /// its rows and expanded diffs while background checks refresh them.
    pub fn close(&mut self) {
        let warm = match &self.screen {
            RepositoryScreen::Open(snapshot)
                if self.epoch.is_some()
                    && snapshot.inventory_ready
                    && snapshot.combined.is_none()
                    && snapshot.checkout.is_none() =>
            {
                Some(Arc::new(RepositorySnapshot {
                    comparison: snapshot.comparison.clone(),
                    ignore_whitespace: snapshot.ignore_whitespace,
                    files: snapshot.files.clone(),
                    expanded: snapshot
                        .expanded
                        .iter()
                        .filter(|(_, view)| matches!(view, ExpandedRepositoryFile::Diff(_)))
                        .map(|(path, view)| (path.clone(), view.clone()))
                        .collect(),
                    selected: snapshot.selected.clone(),
                    diff: snapshot.diff.clone(),
                    ..RepositorySnapshot::default()
                }))
            }
            _ => None,
        };
        let Some(warm) = warm else {
            self.retire();
            return;
        };
        let review = std::mem::take(&mut self.review);
        let selected = self.selected_path.take();
        self.retire();
        self.review = review;
        self.selected_path = selected;
        self.warm = Some(warm);
    }

    fn reopen_warm(&mut self, warm: Arc<RepositorySnapshot>) {
        self.review.invalidate_working_comparison(true);
        self.pending = true;
        self.screen = RepositoryScreen::Open(warm);
    }

    /// Drop the view and everything loaded for it.
    fn retire(&mut self) {
        self.warm = None;
        self.review.clear();
        self.combined_expansions = CombinedExpansions::default();
        self.pending = false;
        self.selected_path = None;
        self.requested_file = None;
        self.revision = None;
        self.worktree_cursor = None;
        self.source_request = None;
        self.source_retry = None;
        self.branch_mutation = None;
        self.stash_apply = None;
        self.index_apply = None;
        self.index_all = None;
        self.commit.close();
        self.worktree_request = None;
        self.terminal_opening = None;
        self.screen = if self.epoch.is_some() {
            RepositoryScreen::Closed
        } else {
            RepositoryScreen::Unavailable
        };
    }

    pub fn active(&self) -> bool {
        matches!(self.screen, RepositoryScreen::Open(_))
    }

    pub fn reconcile_images(&mut self, client: &mut LocalReconnectSession) {
        let observed = self.image_observation(client);
        let wanted = if observed.is_some() {
            self.image_requests()
        } else {
            BTreeMap::new()
        };
        let images = self.images.reconcile(client, observed, wanted);
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.images != images
        {
            Arc::make_mut(snapshot).images = images;
        }
    }

    pub async fn wait_for_image_job(&mut self) {
        self.images.wait_for_job().await;
    }

    fn image_observation(&self, client: &LocalReconnectSession) -> Option<ImageRevision> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return None;
        };
        if !snapshot.inventory_ready
            || snapshot.refresh_error.is_some()
            || matches!(snapshot.sources, Some(RepositorySources::Worktrees(_)))
            || self.mutating_repository_file()
            || self.mutating_worktree()
            || !self.current_connection(client)
        {
            return None;
        }
        if let Some(checkout) = &snapshot.checkout {
            self.worktree_cursor
                .as_ref()
                .filter(|cursor| &cursor.checkout == checkout)
                .cloned()
                .map(ImageRevision::Worktree)
        } else {
            self.revision.clone().map(ImageRevision::Primary)
        }
    }

    fn image_requests(&self) -> BTreeMap<ImageKey, ImageRequest> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return BTreeMap::new();
        };
        let mut wanted = BTreeMap::new();
        let mut request = |key: &FilePath,
                           patch,
                           comparison,
                           path: &FilePath,
                           previous_path: Option<&FilePath>,
                           diff: &FileDiff| {
            if (is_repository_image(path) || previous_path.is_some_and(is_repository_image))
                && [&diff.old, &diff.new]
                    .into_iter()
                    .any(|side| matches!(side, DiffSide::Binary | DiffSide::TooLarge))
            {
                wanted.insert(
                    (key.clone(), patch),
                    ImageRequest {
                        checkout: snapshot.checkout.clone(),
                        diff: DiffRequest {
                            comparison,
                            path: path.clone(),
                            previous_path: previous_path.cloned(),
                        },
                    },
                );
            }
        };
        for key in snapshot.expanded.keys() {
            if let Some(combined) = &snapshot.combined {
                let Some(row) = combined.rows.get(key) else {
                    continue;
                };
                let Some(diff) = self.combined_expansions.ready(key) else {
                    continue;
                };
                for (patch, comparison, change, diff) in [
                    (
                        ImagePatch::Staged,
                        Comparison::Staged,
                        row.staged.as_ref(),
                        diff.staged.as_ref(),
                    ),
                    (
                        ImagePatch::Working,
                        Comparison::Working,
                        row.working.as_ref(),
                        diff.working.as_ref(),
                    ),
                ] {
                    if let Some((change, diff)) = change.zip(diff) {
                        request(
                            key,
                            patch,
                            comparison,
                            &change.path,
                            change.previous_path.as_ref(),
                            diff,
                        );
                    }
                }
            } else if let Some(diff) = self.review.diff(key)
                && let Some(file) = snapshot.files.iter().find(|file| &file.path == key)
            {
                request(
                    key,
                    ImagePatch::Comparison,
                    snapshot.comparison.clone(),
                    key,
                    file.previous_path.as_ref(),
                    diff,
                );
            }
        }
        wanted
    }

    pub fn reconcile_open_terminal(
        &mut self,
        client: &mut LocalReconnectSession,
    ) -> Result<Option<WorktreeTerminal>, &'static str> {
        let Some((edit, terminal)) = self.terminal_opening.as_ref() else {
            return Ok(None);
        };
        let Some(projection) = client.session().core().projection() else {
            return Ok(None);
        };
        let entry = projection.pending().find(|pending| pending.id == *edit);
        let rejected = entry.is_some_and(|pending| pending.issue.is_some());
        let persistence_blocked = projection.confirmed().persistence_problem.is_some();
        // Accepted edits leave the projection journal only after their durable event.
        if entry.is_none() && terminal.matches(client) {
            let (_, terminal) = self
                .terminal_opening
                .take()
                .expect("confirmed worktree terminal");
            self.retire();
            return Ok(Some(terminal));
        }
        if !rejected && !persistence_blocked && entry.is_some() {
            return Ok(None);
        }
        if rejected && client.withdraw(*edit).is_err() {
            return Err("The workspace could not reconcile the rejected terminal panel.");
        }
        self.terminal_opening = None;
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.busy = false;
            worktrees.status = None;
        }
        Err(if persistence_blocked {
            "The workspace could not save the terminal panel."
        } else {
            "The worktree changed before the terminal could open."
        })
    }

    pub fn pending(&self) -> bool {
        self.pending
            || self.commit_preparation_pending()
            || self.source_request.is_some()
            || self.branch_mutation.is_some()
            || self.stash_apply.is_some()
            || self.worktree_request.is_some()
            || self.index_apply.is_some()
            || self.index_all.is_some()
            || matches!(
                self.discard_state(),
                Some(RepositoryDiscard::Preparing(..) | RepositoryDiscard::Applying(_))
            )
            || matches!(self.index_state(), Some(RepositoryIndexEdit::Preparing))
            || self.combined_preparing().is_some()
    }

    pub fn mutating_repository_file(&self) -> bool {
        self.index_apply.is_some()
            || self.index_all.is_some()
            || self.commit.creating()
            || self.branch_mutation.is_some()
            || self.stash_apply.is_some()
            || matches!(self.discard_state(), Some(RepositoryDiscard::Applying(_)))
    }

    pub fn mutating_worktree(&self) -> bool {
        matches!(
            self.worktree_request,
            Some(
                WorktreeRequest::Adopt(_)
                    | WorktreeRequest::Integrate(_)
                    | WorktreeRequest::Create(_)
                    | WorktreeRequest::CheckoutPullRequest(_)
                    | WorktreeRequest::Remove(_)
                    | WorktreeRequest::Restore(_)
                    | WorktreeRequest::Forget(_)
            )
        )
    }

    pub fn admits_working_file(
        &self,
        client: &LocalReconnectSession,
        action: &WorkingFileAction,
    ) -> bool {
        !self.mutating_worktree()
            && !self.mutating_repository_file()
            && self.terminal_opening.is_none()
            && self.current_connection(client)
            && action.worktree_cursor.as_deref().is_none_or(|cursor| {
                self.worktree_cursor.as_ref() == Some(cursor)
                    && self.epoch.as_ref() == Some(&cursor.epoch)
            })
            && matches!(&self.screen, RepositoryScreen::Open(snapshot)
                if snapshot.working_file_action(&action.key).as_ref() == Some(action))
    }

    pub fn act(&mut self, action: RepositoryAction) {
        if self.mutating_worktree()
            || self.mutating_repository_file()
            || self.terminal_opening.is_some()
        {
            return;
        }
        match action {
            RepositoryAction::CommitDraft { checkout, value } => {
                self.update_commit_draft(&checkout, value);
                return;
            }
            RepositoryAction::CreateCommit {
                preparation,
                message,
            } => {
                self.queue_commit(preparation, message);
                return;
            }
            RepositoryAction::RetryCommitPreparation { checkout } => {
                self.retry_commit_preparation(&checkout);
                return;
            }
            RepositoryAction::PrepareDiscard(request, diff) => {
                if matches!(
                    self.discard_state(),
                    None | Some(RepositoryDiscard::Refused(_))
                ) && self.discard_matches(&request, &diff)
                    && matches!(&self.screen, RepositoryScreen::Open(snapshot)
                        if snapshot.visible_discard().is_some_and(|(_, current)| Arc::ptr_eq(current, &diff)))
                {
                    self.set_discard_state(Some(RepositoryDiscard::Preparing(request, diff)));
                }
                return;
            }
            RepositoryAction::ConfirmDiscard(plan) => {
                if self.confirming_discard(&plan) && self.discard_matches(&plan.request, &plan.diff)
                {
                    self.set_discard_state(Some(RepositoryDiscard::Applying(plan)));
                }
                return;
            }
            RepositoryAction::CancelDiscard(plan) => {
                if self.confirming_discard(&plan) {
                    self.set_discard_state(None);
                }
                return;
            }
            _ => {}
        }
        self.set_discard_state(None);
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        match action {
            RepositoryAction::Compare(comparison)
                if snapshot.checkout.is_none()
                    || matches!(comparison, Comparison::Working | Comparison::Staged) =>
            {
                self.source_request = None;
                self.source_retry = None;
                self.worktree_request = None;
                let snapshot = Arc::make_mut(snapshot);
                snapshot.sources = None;
                snapshot.branch_deletion = None;
                snapshot.branch_cleanup = None;
                self.compare(comparison);
                self.queue_index_edit();
            }
            RepositoryAction::CompareCombined => self.compare_combined(),
            RepositoryAction::SelectCombined { checkout, key, row }
                if snapshot.inventory_ready
                    && snapshot.checkout == checkout
                    && snapshot
                        .combined
                        .as_ref()
                        .and_then(|combined| combined.rows.get(&key))
                        .is_some_and(|current| Arc::ptr_eq(current, &row)) =>
            {
                if self.combined_expansions.toggle(key.clone()) {
                    self.focus_file(Some(key));
                } else if self.selected_path.as_ref() == Some(&key) {
                    self.focus_file(None);
                } else {
                    self.publish_combined_expansions();
                }
            }
            RepositoryAction::RetryCombinedIndexEdit(edit)
                if snapshot.combined.as_ref().is_some_and(|combined| {
                    matches!(combined.plan(edit), Some(RepositoryIndexEdit::Refused(_)))
                }) =>
            {
                self.invalidate_combined();
            }
            RepositoryAction::History => self.request_source(SourceRequest::History(None)),
            RepositoryAction::OlderCommits { checkout, history }
                if self.source_request.is_none()
                    && observes_history(snapshot, checkout.as_ref(), &history)
                    && let Some(cursor) = history.next.clone() =>
            {
                self.request_source(SourceRequest::History(Some(cursor)));
            }
            RepositoryAction::Branches => {
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
                snapshot.branch_cleanup_receipt = None;
                self.request_source(SourceRequest::Branches);
            }
            RepositoryAction::FetchRemote {
                checkout,
                inventory,
            } if self.source_request.is_none()
                && self.source_retry.is_none()
                && self.worktree_request.is_none()
                && snapshot.branch_deletion.is_none()
                && snapshot.branch_cleanup.is_none()
                && observes_branch_inventory(snapshot, checkout.as_ref(), &inventory) =>
            {
                self.branch_mutation =
                    Some(BranchMutation::Fetch(FetchRemoteRequest { remote: None }));
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_mutating = true;
                snapshot.branch_cleanup_receipt = None;
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
            }
            RepositoryAction::PullFastForward {
                checkout,
                inventory,
            } if self.source_request.is_none()
                && self.source_retry.is_none()
                && self.worktree_request.is_none()
                && snapshot.branch_deletion.is_none()
                && snapshot.branch_cleanup.is_none()
                && observes_branch_inventory(snapshot, checkout.as_ref(), &inventory)
                && let Some(branch) = attached_branch(&inventory).cloned() =>
            {
                let request = PullFastForwardRequest {
                    checkout,
                    expected_head: branch.commit,
                    expected_branch: branch.name,
                };
                if request.valid() {
                    self.branch_mutation = Some(BranchMutation::Pull(request));
                    let snapshot = Arc::make_mut(snapshot);
                    snapshot.branch_mutating = true;
                    snapshot.branch_cleanup_receipt = None;
                    snapshot.branch_error = None;
                    snapshot.branch_notice = None;
                }
            }
            RepositoryAction::PushBranch {
                checkout,
                inventory,
            } if self.source_request.is_none()
                && self.source_retry.is_none()
                && self.worktree_request.is_none()
                && snapshot.branch_deletion.is_none()
                && snapshot.branch_cleanup.is_none()
                && observes_branch_inventory(snapshot, checkout.as_ref(), &inventory)
                && let Some(branch) = attached_branch(&inventory).cloned() =>
            {
                let request = PushBranchRequest {
                    checkout,
                    expected_head: branch.commit,
                    expected_branch: branch.name,
                };
                if request.valid() {
                    self.branch_mutation = Some(BranchMutation::Push(request));
                    let snapshot = Arc::make_mut(snapshot);
                    snapshot.branch_mutating = true;
                    snapshot.branch_cleanup_receipt = None;
                    snapshot.branch_error = None;
                    snapshot.branch_notice = None;
                }
            }
            RepositoryAction::MergeBranchFastForward {
                checkout,
                inventory,
                source,
            } if !source.remote
                && self.source_request.is_none()
                && self.source_retry.is_none()
                && self.worktree_request.is_none()
                && snapshot.branch_deletion.is_none()
                && snapshot.branch_cleanup.is_none()
                && observes_branch_row(snapshot, checkout.as_ref(), &inventory, &source)
                && let Some(branch) = attached_branch(&inventory).cloned() =>
            {
                let request = MergeBranchFastForwardRequest {
                    checkout,
                    source,
                    expected_head: branch.commit,
                    expected_branch: branch.name,
                };
                if request.valid() {
                    self.branch_mutation = Some(BranchMutation::Merge(request));
                    let snapshot = Arc::make_mut(snapshot);
                    snapshot.branch_mutating = true;
                    snapshot.branch_cleanup_receipt = None;
                    snapshot.branch_error = None;
                    snapshot.branch_notice = None;
                }
            }
            RepositoryAction::Stash => {
                let snapshot = Arc::make_mut(snapshot);
                snapshot.stash_error = None;
                if matches!(snapshot.sources, Some(RepositorySources::Stash(_))) {
                    snapshot.sources = None;
                }
                self.request_source(SourceRequest::Stash);
            }
            RepositoryAction::ApplyStash {
                observation,
                operation,
            } if self.source_request.is_none()
                && self.source_retry.is_none()
                && self.worktree_request.is_none()
                && observation.checkout == snapshot.checkout
                && snapshot.error.is_none()
                && snapshot.refresh_error.is_none()
                && matches!(&snapshot.sources, Some(RepositorySources::Stash(current))
                        if Arc::ptr_eq(current, &observation)) =>
            {
                let request = StashRequest {
                    observation: (*observation).clone(),
                    operation,
                };
                if request.valid() {
                    self.stash_apply = Some(request);
                    let snapshot = Arc::make_mut(snapshot);
                    snapshot.stash_mutating = true;
                    snapshot.stash_error = None;
                }
            }
            RepositoryAction::CreateBranch {
                checkout,
                inventory,
                name,
            } if snapshot.checkout == checkout
                && snapshot.refresh_error.is_none()
                && self.source_request.is_none()
                && !matches!(self.source_retry, Some(SourceRequest::Branches))
                && self.worktree_request.is_none()
                && let Some(RepositorySources::Branches(current)) = &snapshot.sources
                && Arc::ptr_eq(current, &inventory)
                && current.repository_present
                && (current.head.is_some() || current.current.is_some())
                && valid_branch_name(&name) =>
            {
                self.branch_mutation = Some(BranchMutation::Create(CreateBranchRequest {
                    checkout,
                    name,
                    start: current.head.clone(),
                    expected_head: current.head.clone(),
                    expected_branch: current.current.clone(),
                }));
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_mutating = true;
                snapshot.branch_deletion = None;
                snapshot.branch_cleanup = None;
                snapshot.branch_cleanup_receipt = None;
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
            }
            RepositoryAction::SwitchBranch {
                checkout,
                inventory,
                target,
            } if self.source_request.is_none()
                && !matches!(self.source_retry, Some(SourceRequest::Branches))
                && self.worktree_request.is_none()
                && observes_branch_row(snapshot, checkout.as_ref(), &inventory, &target) =>
            {
                self.branch_mutation = Some(BranchMutation::Switch(SwitchBranchRequest {
                    checkout,
                    target,
                    expected_head: inventory.head.clone(),
                    expected_branch: inventory.current.clone(),
                }));
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_mutating = true;
                snapshot.branch_deletion = None;
                snapshot.branch_cleanup = None;
                snapshot.branch_cleanup_receipt = None;
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
            }
            RepositoryAction::PrepareBranchDeletion {
                checkout,
                inventory,
                target,
            } if !target.remote
                && snapshot.branch_deletion.is_none()
                && snapshot.branch_cleanup.is_none()
                && self.source_request.is_none()
                && !matches!(self.source_retry, Some(SourceRequest::Branches))
                && self.worktree_request.is_none()
                && observes_branch_row(snapshot, checkout.as_ref(), &inventory, &target) =>
            {
                let request = DeleteBranchRequest {
                    checkout,
                    target,
                    expected_head: inventory.head.clone(),
                    expected_branch: inventory.current.clone(),
                };
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_deletion =
                    Some(Arc::new(RepositoryBranchDeletion { inventory, request }));
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
                snapshot.branch_cleanup_receipt = None;
            }
            RepositoryAction::ConfirmBranchDeletion(deletion)
                if self.source_request.is_none()
                    && !matches!(self.source_retry, Some(SourceRequest::Branches))
                    && self.worktree_request.is_none()
                    && snapshot
                        .branch_deletion
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &deletion))
                    && observes_branch_row(
                        snapshot,
                        deletion.request.checkout.as_ref(),
                        &deletion.inventory,
                        &deletion.request.target,
                    ) =>
            {
                self.branch_mutation = Some(BranchMutation::Delete(deletion.request.clone()));
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_mutating = true;
                snapshot.branch_deletion = None;
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
            }
            RepositoryAction::CancelBranchDeletion(deletion)
                if snapshot
                    .branch_deletion
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &deletion)) =>
            {
                Arc::make_mut(snapshot).branch_deletion = None;
            }
            RepositoryAction::PrepareBranchCleanup {
                checkout,
                inventory,
            } if snapshot.branch_deletion.is_none()
                && snapshot.branch_cleanup.is_none()
                && self.source_request.is_none()
                && !matches!(self.source_retry, Some(SourceRequest::Branches))
                && self.worktree_request.is_none()
                && observes_branch_inventory(snapshot, checkout.as_ref(), &inventory) =>
            {
                let request = CleanupBranchesRequest {
                    checkout,
                    targets: branch_cleanup_candidates(&inventory).cloned().collect(),
                    expected_head: inventory.head.clone(),
                    expected_branch: inventory.current.clone(),
                };
                if request.valid() {
                    let snapshot = Arc::make_mut(snapshot);
                    snapshot.branch_cleanup =
                        Some(Arc::new(RepositoryBranchCleanup { inventory, request }));
                    snapshot.branch_error = None;
                    snapshot.branch_notice = None;
                    snapshot.branch_cleanup_receipt = None;
                }
            }
            RepositoryAction::ConfirmBranchCleanup(cleanup)
                if self.source_request.is_none()
                    && !matches!(self.source_retry, Some(SourceRequest::Branches))
                    && self.worktree_request.is_none()
                    && snapshot
                        .branch_cleanup
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &cleanup))
                    && observes_branch_inventory(
                        snapshot,
                        cleanup.request.checkout.as_ref(),
                        &cleanup.inventory,
                    ) =>
            {
                self.branch_mutation = Some(BranchMutation::Cleanup(cleanup.request.clone()));
                let snapshot = Arc::make_mut(snapshot);
                snapshot.branch_mutating = true;
                snapshot.branch_cleanup = None;
                snapshot.branch_error = None;
                snapshot.branch_notice = None;
            }
            RepositoryAction::CancelBranchCleanup(cleanup)
                if snapshot
                    .branch_cleanup
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &cleanup)) =>
            {
                Arc::make_mut(snapshot).branch_cleanup = None;
            }
            RepositoryAction::Worktrees => {
                self.select_checkout(None);
                self.request_worktrees(WorktreeRequest::List(None), "Loading worktrees…");
            }
            RepositoryAction::ReviewPrimary => self.select_checkout(None),
            RepositoryAction::ReviewWorktree(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_review(inventory, &selected))
                    && let Some(observation) = selected.observation
                {
                    self.select_checkout(Some(WorktreeRepositorySelection {
                        registration: selected.registration,
                        observation,
                    }));
                }
            }
            RepositoryAction::AdoptWorktree(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_adopt(inventory, &selected))
                {
                    self.request_worktrees(
                        WorktreeRequest::ValidateAdoption(selected),
                        "Checking selected worktree…",
                    );
                }
            }
            RepositoryAction::OpenWorktreeTerminal(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_open_terminal(inventory, &selected))
                {
                    self.request_worktrees(
                        WorktreeRequest::OpenTerminal(selected),
                        "Checking selected worktree…",
                    );
                }
            }
            RepositoryAction::PrepareWorktreeIntegration {
                inventory,
                target,
                direction,
            } => {
                if snapshot.checkout.is_none()
                    && snapshot.refresh_error.is_none()
                    && let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && worktrees.create_retry.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &inventory))
                    && can_review(&inventory, &target)
                    && let Some(observation) = target.observation
                {
                    self.request_worktrees(
                        WorktreeRequest::CaptureIntegration(
                            WorktreeRepositorySelection {
                                registration: target.registration,
                                observation,
                            },
                            direction,
                        ),
                        "Checking branches…",
                    );
                }
            }
            RepositoryAction::ConfirmWorktreeIntegration(target) => {
                if snapshot.checkout.is_none()
                    && snapshot.refresh_error.is_none()
                    && let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && worktrees
                        .integration_target
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &target))
                {
                    let status = match target.as_ref() {
                        WorktreeIntegration::Merge(_) => "Merging into primary checkout…",
                        WorktreeIntegration::Update(_) => "Updating linked checkout…",
                    };
                    self.request_worktrees(WorktreeRequest::Integrate(target), status);
                }
            }
            RepositoryAction::CancelWorktreeIntegration(target) => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && worktrees
                        .integration_target
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &target))
                {
                    worktrees.integration_target = None;
                }
            }
            RepositoryAction::PrepareWorktreeRemoval(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && worktrees.create_retry.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_remove(inventory, &selected))
                {
                    worktrees.removal_target = Some(selected);
                }
            }
            RepositoryAction::ConfirmWorktreeRemoval(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && worktrees.removal_target.as_ref() == Some(&selected)
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_remove(inventory, &selected))
                    && let Some(observation) = &selected.observation
                {
                    self.request_worktrees(
                        WorktreeRequest::Remove(RemoveWorktreeRequest {
                            registration: selected.registration.clone(),
                            observation: observation.clone(),
                        }),
                        "Archiving worktree…",
                    );
                }
            }
            RepositoryAction::CancelWorktreeRemoval => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                {
                    worktrees.removal_target = None;
                }
            }
            RepositoryAction::PrepareWorktreeRestore(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && worktrees.create_retry.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_restore(inventory, &selected))
                {
                    worktrees.restore_target = Some(selected);
                }
            }
            RepositoryAction::VerifyWorktreeArchive(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && worktrees.create_retry.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_restore(inventory, &selected))
                    && let Some(observation) = &selected.observation
                {
                    self.request_worktrees(
                        WorktreeRequest::VerifyArchive(VerifyWorktreeArchiveRequest {
                            registration: selected.registration.clone(),
                            observation: observation.clone(),
                        }),
                        "Verifying worktree archive…",
                    );
                }
            }
            RepositoryAction::ConfirmWorktreeRestore(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && worktrees.restore_target.as_ref() == Some(&selected)
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_restore(inventory, &selected))
                    && let Some(observation) = &selected.observation
                {
                    self.request_worktrees(
                        WorktreeRequest::Restore(RestoreWorktreeRequest {
                            registration: selected.registration.clone(),
                            observation: observation.clone(),
                        }),
                        "Restoring worktree…",
                    );
                }
            }
            RepositoryAction::CancelWorktreeRestore => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                {
                    worktrees.restore_target = None;
                }
            }
            RepositoryAction::PrepareWorktreeForget(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && worktrees.create_retry.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_forget(inventory, &selected))
                {
                    worktrees.forget_target = Some(selected);
                }
            }
            RepositoryAction::ConfirmWorktreeForget(selected) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && worktrees.forget_target.as_ref() == Some(&selected)
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| can_forget(inventory, &selected))
                {
                    self.request_worktrees(
                        WorktreeRequest::Forget(*selected),
                        "Forgetting worktree record…",
                    );
                }
            }
            RepositoryAction::CancelWorktreeForget => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                {
                    worktrees.forget_target = None;
                }
            }
            RepositoryAction::PrepareWorktreeFromComparison {
                checkout,
                comparison,
            } if snapshot.checkout == checkout
                && snapshot.comparison == comparison
                && self.create_intent.is_none()
                && self.pull_request_intent.is_none()
                && let Some(commit) = snapshot.worktree_start_commit() =>
            {
                let commit = commit.to_owned();
                self.prepare_worktree_from_commit(commit);
            }
            RepositoryAction::PrepareWorktreeFromBranch {
                checkout,
                inventory,
                name,
            } if snapshot.checkout == checkout
                && self.source_request.is_none()
                && self.create_intent.is_none()
                && self.pull_request_intent.is_none()
                && let Some(RepositorySources::Branches(current)) = &snapshot.sources
                && Arc::ptr_eq(current, &inventory)
                && current.repository_present
                && let Some(branch) =
                    current.branches.iter().find(|branch| branch.name == name) =>
            {
                let commit = branch.commit.clone();
                self.prepare_worktree_from_commit(commit);
            }
            RepositoryAction::PrepareWorktreeCreation => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && self.create_intent.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| inventory.repository_present)
                {
                    self.request_worktrees(WorktreeRequest::CaptureHead, "Checking current HEAD…");
                }
            }
            RepositoryAction::CreateWorktree(request) => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                    && worktrees.captured_head.as_ref() == Some(&request.commit)
                    && self.create_intent.is_none()
                    && valid_worktree_name(&request.name)
                {
                    worktrees.captured_head = None;
                    self.create_intent = Some(request.clone());
                    self.request_worktrees(WorktreeRequest::Create(request), "Creating worktree…");
                }
            }
            RepositoryAction::RetryWorktreeCreation => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && let Some(request) = &worktrees.create_retry
                    && self.create_intent.as_ref() == Some(request)
                {
                    let request = WorktreeRequest::Create(request.clone());
                    self.request_worktrees(request, "Creating worktree…");
                }
            }
            RepositoryAction::DismissWorktreeCreation => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                {
                    worktrees.captured_head = None;
                    worktrees.create_retry = None;
                    worktrees.status = None;
                    self.create_intent = None;
                }
            }
            RepositoryAction::PreparePullRequestCheckout => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                    && !worktrees.confirming_checkout()
                    && worktrees.captured_head.is_none()
                    && self.create_intent.is_none()
                    && self.pull_request_intent.is_none()
                    && worktrees
                        .inventory
                        .as_ref()
                        .is_some_and(|inventory| inventory.repository_present)
                {
                    worktrees.pull_request = Some(PullRequestForm::Input);
                    worktrees.status = None;
                }
            }
            RepositoryAction::InspectPullRequest(request) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && matches!(worktrees.pull_request, Some(PullRequestForm::Input))
                {
                    self.request_worktrees(
                        WorktreeRequest::InspectPullRequest(request),
                        "Inspecting pull request…",
                    );
                }
            }
            RepositoryAction::CheckoutPullRequest(request) => {
                if let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources
                    && !worktrees.busy
                    && match &worktrees.pull_request {
                        Some(PullRequestForm::Review(selected)) => {
                            selected.as_ref() == &request && self.pull_request_intent.is_none()
                        }
                        Some(PullRequestForm::Retry(selected)) => {
                            selected.as_ref() == &request
                                && self.pull_request_intent.as_ref() == Some(&request)
                        }
                        _ => false,
                    }
                {
                    self.pull_request_intent = Some(request.clone());
                    self.request_worktrees(
                        WorktreeRequest::CheckoutPullRequest(request),
                        "Checking out pull request…",
                    );
                }
            }
            RepositoryAction::DismissPullRequestCheckout => {
                if let Some(RepositorySources::Worktrees(worktrees)) =
                    &mut Arc::make_mut(snapshot).sources
                    && !worktrees.busy
                    && worktrees.pull_request.is_some()
                {
                    worktrees.pull_request = None;
                    worktrees.status = None;
                    self.pull_request_intent = None;
                }
            }
            RepositoryAction::CompareCommit {
                checkout,
                history,
                hash,
            } if self.source_request.is_none()
                && observes_history(snapshot, checkout.as_ref(), &history)
                && history
                    .commits
                    .iter()
                    .any(|commit| commit.hash == hash && !commit.shallow) =>
            {
                self.source_retry = None;
                self.compare(Comparison::Commit { id: hash });
            }
            RepositoryAction::CompareBranch {
                checkout,
                inventory,
                name,
            } if snapshot.checkout == checkout
                && self.source_request.is_none()
                && let Some(RepositorySources::Branches(current)) = &snapshot.sources
                && Arc::ptr_eq(current, &inventory)
                && current.repository_present
                && let Some(base) = &current.head
                && let Some(branch) =
                    current.branches.iter().find(|branch| branch.name == name)
                && branch.commit != *base =>
            {
                let request = BranchComparisonRequest {
                    base: base.clone(),
                    target: branch.commit.clone(),
                };
                self.request_source(SourceRequest::CompareBranch(request));
            }
            RepositoryAction::SetIgnoreWhitespace(ignore)
                if ignore != snapshot.ignore_whitespace
                    && !matches!(snapshot.sources, Some(RepositorySources::Worktrees(_))) =>
            {
                let snapshot = Arc::make_mut(snapshot);
                snapshot.ignore_whitespace = ignore;
                snapshot.files.clear();
                snapshot.error = None;
                snapshot.discard = None;
                if snapshot.combined.is_some() {
                    self.invalidate_combined();
                    return;
                }
                snapshot.inventory_ready = false;
                snapshot.selected = None;
                snapshot.diff = None;
                snapshot.expanded.clear();
                snapshot.index_edit = None;
                self.review.clear();
                if let Some(revision) = &self.revision {
                    self.review.observe_revision(revision.clone());
                }
                self.pending = self.review.set_comparison(snapshot.comparison.clone());
            }
            RepositoryAction::Select(path)
                if snapshot.combined.is_none()
                    && self.review.files().iter().any(|f| f.path == path) =>
            {
                if self.review.collapse(&path) {
                    if self.selected_path.as_ref() == Some(&path) {
                        self.focus_file(None);
                    } else {
                        self.publish();
                    }
                } else if self.review.expand(&path) {
                    self.focus_file(Some(path));
                }
            }
            RepositoryAction::FocusFile(path)
                if snapshot.expanded.contains_key(&path)
                    && snapshot.selected.as_ref() != Some(&path) =>
            {
                self.focus_file(Some(path));
            }
            RepositoryAction::CollapseAll => {
                self.requested_file = None;
                if snapshot.combined.is_some() {
                    self.combined_expansions.collapse_all();
                } else {
                    self.review.collapse_all();
                }
                self.focus_file(None);
            }
            RepositoryAction::ApplyIndexEdit(plan) => {
                let edit = plan.request.edit;
                let combined = snapshot.combined.is_some();
                let state = if combined {
                    snapshot
                        .combined
                        .as_ref()
                        .and_then(|combined| combined.plan(edit))
                } else {
                    snapshot.index_edit.as_ref()
                };
                if matches!(state, Some(RepositoryIndexEdit::Ready(current)) if Arc::ptr_eq(current, &plan))
                    && self.index_request_for(edit).as_ref() == Some(&plan.request)
                {
                    self.index_apply = Some(plan);
                    if combined {
                        self.set_combined_plan(edit, Some(RepositoryIndexEdit::Applying));
                    } else {
                        self.set_index_state(Some(RepositoryIndexEdit::Applying));
                    }
                }
            }
            RepositoryAction::IndexAll(edit) => {
                if self.index_apply.is_none()
                    && self.index_all.is_none()
                    && let Some(requests) = self.index_all_requests(edit)
                {
                    self.index_all = Some(requests);
                    if let RepositoryScreen::Open(snapshot) = &mut self.screen {
                        Arc::make_mut(snapshot).index_all = Some(edit);
                    }
                }
            }
            RepositoryAction::RetryIndexEdit
                if !snapshot.ignore_whitespace
                    && matches!(snapshot.index_edit, Some(RepositoryIndexEdit::Refused(_))) =>
            {
                self.set_index_state(None);
                self.queue_index_edit();
            }
            RepositoryAction::Retry => {
                if self.source_request.is_none() {
                    self.source_request = self.source_retry.take();
                }
                let comparison = snapshot.comparison.clone();
                Arc::make_mut(snapshot).error = None;
                self.retire_commit_preparation();
                if !self.invalidate_combined() {
                    self.review.set_comparison(comparison);
                    let expanded: Vec<_> = self.review.expanded_paths().cloned().collect();
                    for path in expanded {
                        self.review.expand(&path);
                    }
                    self.retry_interrupted_step();
                }
            }
            _ => {}
        }
    }

    pub fn retry_interrupted_step(&mut self) {
        if self.source_request.is_none()
            && self.worktree_request.is_none()
            && let RepositoryScreen::Open(snapshot) = &self.screen
        {
            if snapshot.combined.is_some() {
                self.pending |=
                    !snapshot.inventory_ready || self.combined_expansions.next().is_some();
                return;
            }
            self.pending |= self.review.has_queued_requests();
        }
    }

    fn focus_file(&mut self, path: Option<FilePath>) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        let snapshot = Arc::make_mut(snapshot);
        self.selected_path = path;
        snapshot.error = None;
        snapshot.diff = None;
        snapshot.index_edit = None;
        if let Some(combined) = &mut snapshot.combined {
            combined.retire_diff();
            if let Some(diff) = self
                .selected_path
                .as_ref()
                .and_then(|key| self.combined_expansions.ready(key))
            {
                combined.replace_diff(diff);
            }
            self.publish_combined_expansions();
        } else {
            self.publish();
            self.pending = self.review.has_queued_requests();
        }
        self.queue_index_edit();
    }

    fn request_source(&mut self, request: SourceRequest) {
        self.source_request = Some(request);
        self.source_retry = None;
        let capturing_integration = matches!(
            self.worktree_request.take(),
            Some(WorktreeRequest::CaptureIntegration(..))
        );
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            let snapshot = Arc::make_mut(snapshot);
            if let Some(RepositorySources::Worktrees(worktrees)) = &mut snapshot.sources {
                worktrees.integration_target = None;
                if capturing_integration {
                    worktrees.busy = false;
                    worktrees.status = None;
                }
            }
            snapshot.branch_deletion = None;
            snapshot.branch_cleanup = None;
            snapshot.index_edit = None;
            if let Some(combined) = &mut snapshot.combined {
                combined.clear_plans();
            }
            snapshot.error = None;
        }
    }

    fn request_worktrees(&mut self, request: WorktreeRequest, status: &str) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            let snapshot = Arc::make_mut(snapshot);
            snapshot.branch_deletion = None;
            snapshot.branch_cleanup = None;
            if !matches!(snapshot.sources, Some(RepositorySources::Worktrees(_))) {
                snapshot.sources = Some(RepositorySources::Worktrees(WorktreeView::default()));
            }
            if let Some(RepositorySources::Worktrees(worktrees)) = &mut snapshot.sources {
                worktrees.busy = true;
                worktrees.integration_target = None;
                worktrees.removal_target = None;
                worktrees.restore_target = None;
                worktrees.forget_target = None;
                worktrees.status = Some(status.into());
            }
            snapshot.error = None;
            snapshot.index_edit = None;
            if let Some(combined) = &mut snapshot.combined {
                combined.clear_plans();
            }
            self.source_request = None;
            self.source_retry = None;
            self.worktree_request = Some(request);
        }
    }

    fn prepare_worktree_from_commit(&mut self, commit: String) {
        self.select_checkout(None);
        self.request_worktrees(WorktreeRequest::List(None), "Loading worktrees…");
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.captured_head = Some(commit);
        }
    }

    fn finish_worktrees(
        &mut self,
        client: &mut LocalReconnectSession,
        result: Result<WorktreeInventory, DocumentTransportError>,
        status: Option<String>,
    ) {
        if result.as_ref().err().is_some_and(access_withdrawn) {
            self.retire();
            client.refresh_trust();
            return;
        }
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.busy = false;
            worktrees.integration_target = None;
            worktrees.create_retry.clone_from(&self.create_intent);
            if let Some(intent) = &self.pull_request_intent {
                worktrees.pull_request = Some(PullRequestForm::Retry(Box::new(intent.clone())));
            }
            worktrees.status = match result {
                Ok(inventory) => {
                    worktrees.inventory = Some(Arc::new(inventory));
                    status
                }
                Err(error) => Some(match status {
                    Some(status) => format!("{status} Reloading worktrees failed. {error}"),
                    None => format!("Loading worktrees failed. {error}"),
                }),
            };
        }
    }

    async fn capture_worktree_integration(
        &mut self,
        client: &mut LocalReconnectSession,
        checkout: WorktreeRepositorySelection,
        direction: WorktreeIntegrationDirection,
    ) {
        let result = async {
            let source = client.repository_worktree_branches(&checkout).await?;
            let primary = client.repository_branches().await?;
            Ok::<_, DocumentTransportError>((source, primary))
        }
        .await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let result = match result {
            Ok((linked, primary)) => {
                worktree_integration_request(checkout, &linked, &primary, direction)
            }
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => Err(format!("Checking the worktree branches failed. {error}")),
        };
        self.finish_worktree_integration_capture(result);
    }

    fn finish_worktree_integration_capture(&mut self, result: Result<WorktreeIntegration, String>) {
        self.worktree_request = None;
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.checkout.is_none()
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.busy = false;
            match result {
                Ok(request) => {
                    worktrees.status = None;
                    worktrees.integration_target = Some(Arc::new(request));
                }
                Err(error) => worktrees.status = Some(error),
            }
        }
    }

    fn retire_worktree_integration_confirmation(&mut self) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
            && worktrees.integration_target.take().is_some()
        {
            worktrees.status =
                Some("The primary checkout may have changed. Check the branches again.".into());
        }
    }

    async fn integrate_worktree(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &WorktreeIntegration,
    ) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let (result, failure) = match request {
            WorktreeIntegration::Merge(request) => (
                client
                    .repository_merge_worktree(request)
                    .await
                    .map(|()| "Merge into primary checkout completed.".into()),
                "Merge into primary checkout failed.",
            ),
            WorktreeIntegration::Update(request) => (
                client
                    .repository_update_worktree(request)
                    .await
                    .map(|outcome| worktree_update_notice(&request.checkout.registration, outcome)),
                "Update from primary checkout failed.",
            ),
        };
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let status = match result {
            Ok(message) => message,
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => format!("{failure} {error}"),
        };
        if matches!(request, WorktreeIntegration::Merge(_)) {
            self.revision = None;
            self.retire_commit_preparation();
            self.compare(Comparison::Working);
            self.pending |= self.review.invalidate_working_comparison(true);
        }
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    async fn adopt_worktree(
        &mut self,
        client: &mut LocalReconnectSession,
        selected: &LinkedWorktree,
    ) {
        let Some(observation) = &selected.observation else {
            self.request_worktrees(WorktreeRequest::List(None), "Refreshing worktrees…");
            return;
        };
        let result = client
            .repository_adopt_worktree(&AdoptWorktreeRequest {
                registration: selected.registration.clone(),
                observation: observation.clone(),
            })
            .await;
        let status = match result {
            Ok(receipt)
                if receipt.registration == selected.registration
                    && receipt.checkout == selected.checkout =>
            {
                "Worktree adopted.".into()
            }
            Ok(_) => "The runtime reported a different worktree. Review the refreshed list.".into(),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => format!("The runtime did not confirm adoption. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    async fn open_worktree_terminal(
        &mut self,
        client: &mut LocalReconnectSession,
        selected: &LinkedWorktree,
    ) {
        let latest = client.repository_worktrees().await;
        self.worktree_request = None;
        let status = match &latest {
            Ok(inventory) if can_open_terminal(inventory, selected) => {
                match self.submit_worktree_terminal(client, selected) {
                    Ok(pending) => {
                        self.terminal_opening = Some(pending);
                        "Opening terminal…"
                    }
                    Err(error) => error,
                }
            }
            Ok(_) => "The selected worktree changed. Review the refreshed list.",
            Err(_) => "The worktree could not be verified.",
        };
        self.finish_worktrees(client, latest, Some(status.into()));
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.busy = self.terminal_opening.is_some();
        }
    }

    fn submit_worktree_terminal(
        &self,
        client: &mut LocalReconnectSession,
        selected: &LinkedWorktree,
    ) -> Result<(LocalEditId, WorktreeTerminal), &'static str> {
        let epoch = super::layout_session::editable_epoch(client)
            .filter(|epoch| Some(*epoch) == self.epoch.as_ref())
            .cloned()
            .ok_or("Workspace layout editing is unavailable.")?;
        let projection = client
            .session()
            .core()
            .projection()
            .expect("editable document");
        let mut nonce = [0; 16];
        cate_foundation::fill_random(&mut nonce)
            .map_err(|_| "Could not allocate a terminal panel.")?;
        let operation = terminal_operation(
            &projection.confirmed().document,
            selected,
            u128::from_le_bytes(nonce),
        )
        .ok_or("The worktree has no current shared checkout record.")?;
        let Operation::CreatePanel { id, panel, .. } = &operation else {
            unreachable!("terminal creation operation");
        };
        let LinkedCheckout::Ready {
            path: FilePath::Utf8(path),
        } = &selected.checkout
        else {
            unreachable!("verified terminal checkout");
        };
        let terminal = WorktreeTerminal {
            panel: id.clone(),
            epoch,
            worktree: panel.worktree.clone().expect("bound terminal"),
            path: path.clone(),
        };
        let edit = client
            .submit(Batch {
                operations: vec![operation],
                discard: Default::default(),
            })
            .map_err(|_| "The terminal panel could not be queued.")?;
        Ok((edit, terminal))
    }

    async fn capture_worktree_head(&mut self, client: &mut LocalReconnectSession) {
        let result = client.repository_status().await;
        self.worktree_request = None;
        if result.as_ref().err().is_some_and(access_withdrawn) {
            self.retire();
            client.refresh_trust();
            return;
        }
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.busy = false;
            worktrees.status = match result {
                Ok(status) => {
                    worktrees.captured_head = status.head.filter(|id| {
                        status.repository_present
                            && matches!(id.len(), 40 | 64)
                            && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                    });
                    worktrees
                        .captured_head
                        .is_none()
                        .then(|| "Create a commit before creating a worktree.".into())
                }
                Err(error) => Some(format!("Checking current HEAD failed. {error}")),
            };
        }
    }

    async fn create_worktree(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &CreateWorktreeRequest,
    ) {
        let result = client.repository_create_worktree(request).await;
        let status = match result {
            Ok(receipt)
                if receipt.registration == FilePath::Utf8(request.name.clone())
                    && matches!(receipt.checkout, LinkedCheckout::Ready { .. }) =>
            {
                self.create_intent = None;
                "Worktree created.".into()
            }
            Ok(_) => {
                "The runtime reported an unexpected worktree. Review the refreshed list.".into()
            }
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => format!("The runtime did not confirm creation. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    async fn inspect_pull_request(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &InspectPullRequestRequest,
    ) {
        let result = client.repository_inspect_pull_request(request).await;
        self.worktree_request = None;
        if result.as_ref().err().is_some_and(access_withdrawn) {
            self.retire();
            client.refresh_trust();
            return;
        }
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(RepositorySources::Worktrees(worktrees)) =
                &mut Arc::make_mut(snapshot).sources
        {
            worktrees.busy = false;
            worktrees.status = match result {
                Ok(observed) => match pull_request_intent(request, observed) {
                    Some(intent) => {
                        worktrees.pull_request = Some(PullRequestForm::Review(Box::new(intent)));
                        None
                    }
                    None => Some(
                        "The runtime returned a different pull request or an invalid commit."
                            .into(),
                    ),
                },
                Err(error) => Some(format!("Inspecting the pull request failed. {error}")),
            };
        }
    }

    async fn checkout_pull_request(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &CheckoutPullRequestRequest,
    ) {
        let result = client.repository_checkout_pull_request(request).await;
        if matches!(&result, Err(error) if access_withdrawn(error)) {
            self.retire();
            client.refresh_trust();
            return;
        }
        self.finish_pull_request_checkout(request, result);
    }

    fn finish_pull_request_checkout(
        &mut self,
        request: &CheckoutPullRequestRequest,
        result: Result<LinkedWorktree, DocumentTransportError>,
    ) {
        let status = match result {
            Ok(receipt)
                if receipt.registration == FilePath::Utf8(request.name.clone())
                    && matches!(receipt.checkout, LinkedCheckout::Ready { .. }) =>
            {
                self.pull_request_intent = None;
                if let RepositoryScreen::Open(snapshot) = &mut self.screen
                    && let Some(RepositorySources::Worktrees(worktrees)) =
                        &mut Arc::make_mut(snapshot).sources
                {
                    worktrees.pull_request = None;
                }
                "Pull request checked out.".into()
            }
            Ok(_) => {
                "The runtime returned an unexpected checkout. Review the refreshed list.".into()
            }
            Err(error) => format!("The runtime did not confirm the pull request checkout. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    async fn remove_worktree(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &RemoveWorktreeRequest,
    ) {
        let status = match client.repository_remove_worktree(request).await {
            Ok(receipt) => archive_status(request, &receipt).into(),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => format!("The runtime did not confirm removal. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    async fn restore_worktree(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &RestoreWorktreeRequest,
    ) {
        let status = match client.repository_restore_worktree(request).await {
            Ok(receipt)
                if receipt.registration == request.registration
                    && receipt.locked
                    && receipt.observation.is_some()
                    && matches!(receipt.checkout, LinkedCheckout::Ready { .. }) =>
            {
                "Worktree restored.".into()
            }
            Ok(_) => {
                "The runtime did not confirm the restored checkout. Review the refreshed list."
                    .into()
            }
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => format!("The runtime did not confirm restoration. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    async fn forget_worktree(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &ForgetWorktreeRequest,
    ) {
        let status = match client.repository_forget_worktree(request).await {
            Ok(()) => "Worktree record forgotten.".into(),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => format!("The runtime did not confirm the record was forgotten. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }

    fn compare(&mut self, comparison: Comparison) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && (snapshot.combined.is_some() || snapshot.comparison != comparison)
        {
            if snapshot.combined.is_some() {
                self.pending = false;
                self.review.clear();
                self.combined_expansions = CombinedExpansions::default();
                if let Some(revision) = &self.revision {
                    self.review.observe_revision(revision.clone());
                }
            }
            self.pending |= self.review.set_comparison(comparison.clone());
            self.selected_path = None;
            self.requested_file = None;
            *snapshot = Arc::new(RepositorySnapshot {
                comparison,
                checkout: snapshot.checkout.clone(),
                worktree_cursor: snapshot.worktree_cursor.clone(),
                ignore_whitespace: snapshot.ignore_whitespace,
                refresh_error: snapshot.refresh_error.clone(),
                sources: snapshot.sources.clone(),
                ..RepositorySnapshot::default()
            });
        }
    }

    fn compare_combined(&mut self) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        if snapshot.combined.is_some() && snapshot.sources.is_none() {
            if !snapshot.inventory_ready && snapshot.error.is_some() {
                Arc::make_mut(snapshot).error = None;
                self.pending = true;
            }
            return;
        }
        self.review.clear();
        self.combined_expansions = CombinedExpansions::default();
        self.selected_path = None;
        self.source_request = None;
        self.source_retry = None;
        self.worktree_request = None;
        self.pending = true;
        *snapshot = Arc::new(RepositorySnapshot {
            checkout: snapshot.checkout.clone(),
            worktree_cursor: snapshot.worktree_cursor.clone(),
            ignore_whitespace: snapshot.ignore_whitespace,
            refresh_error: snapshot.refresh_error.clone(),
            combined: Some(CombinedRepository::default()),
            ..RepositorySnapshot::default()
        });
    }

    fn invalidate_combined(&mut self) -> bool {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return false;
        };
        if snapshot.combined.is_none() {
            return false;
        }
        let snapshot = Arc::make_mut(snapshot);
        let combined = snapshot.combined.as_mut().expect("combined view");
        snapshot.inventory_ready = false;
        combined.inventory_net.clear();
        combined.retire_diff();
        self.combined_expansions.invalidate();
        snapshot.expanded = self.combined_expansions.snapshot();
        self.pending = true;
        true
    }

    fn combined_preparing(&self) -> Option<IndexEdit> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return None;
        };
        let combined = snapshot.combined.as_ref()?;
        [IndexEdit::Stage, IndexEdit::Unstage]
            .into_iter()
            .find(|edit| matches!(combined.plan(*edit), Some(RepositoryIndexEdit::Preparing)))
    }

    fn set_combined_plan(&mut self, edit: IndexEdit, state: Option<RepositoryIndexEdit>) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && let Some(combined) = &mut Arc::make_mut(snapshot).combined
        {
            combined.set_plan(edit, state);
        }
    }

    fn index_request_for(&self, edit: IndexEdit) -> Option<IndexEditRequest> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return None;
        };
        let Some(combined) = &snapshot.combined else {
            return self.index_request().filter(|request| request.edit == edit);
        };
        if !self.observed_index(snapshot) || !snapshot.inventory_ready || snapshot.error.is_some() {
            return None;
        }
        let selected = combined.rows.get(snapshot.selected.as_ref()?)?;
        let row = selected.action(edit)?;
        combined.diff(edit)?;
        Some(IndexEditRequest {
            path: row.path.clone(),
            previous_path: row.previous_path.clone(),
            checkout: snapshot.checkout.clone(),
            edit,
        })
    }

    /// Every displayed Changes row with a change in the edit's source area,
    /// in path order (legacy stages or unstages them one by one).
    fn index_all_requests(&self, edit: IndexEdit) -> Option<Vec<IndexEditRequest>> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return None;
        };
        // Not `observed_index`: a run re-prepares every row against the live
        // index, and the inventory reloads right after each mutation, before
        // the checkout watch reports again. Waiting for that watch dropped
        // presses on an enabled button (run-ef5fc9c04aff6df8).
        if !snapshot.index_all_available(edit) {
            return None;
        }
        let requests: Vec<_> = snapshot
            .combined
            .as_ref()?
            .rows
            .values()
            .filter_map(|row| row.action(edit))
            .map(|row| IndexEditRequest {
                path: row.path.clone(),
                previous_path: row.previous_path.clone(),
                checkout: snapshot.checkout.clone(),
                edit,
            })
            .collect();
        (!requests.is_empty()).then_some(requests)
    }

    /// Prepare and apply each queued edit; the first refusal stops the run.
    async fn apply_index_all(
        &mut self,
        client: &mut LocalReconnectSession,
        requests: Vec<IndexEditRequest>,
    ) {
        let mut failure = None;
        for request in &requests {
            if !self.current_connection(client) {
                self.reconcile(Some(client));
                return;
            }
            let result = match client.repository_prepare_index_edit(request).await {
                Ok(plan) if &plan.request == request => {
                    client.repository_apply_index_edit(&plan).await
                }
                Ok(_) => {
                    failure = Some(format!(
                        "{} changed. Reload the changes and retry.",
                        file_path_label(&request.path)
                    ));
                    break;
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                if access_withdrawn(&error) {
                    self.retire();
                    client.refresh_trust();
                    return;
                }
                failure = Some(format!(
                    "Could not update {} in the index. {error}",
                    file_path_label(&request.path)
                ));
                break;
            }
        }
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        self.finish_index_all(failure);
    }

    /// The run changed the index: reload the inventory and wait for a fresh
    /// observation before any per-row plan.
    fn finish_index_all(&mut self, failure: Option<String>) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            Arc::make_mut(snapshot).index_all = None;
        }
        self.revision = None;
        self.set_worktree_cursor(None);
        self.invalidate_combined();
        if let Some(message) = failure {
            self.fail(message);
        }
    }

    fn observed_index(&self, snapshot: &RepositorySnapshot) -> bool {
        if snapshot.ignore_whitespace
            || snapshot.sources.is_some()
            || snapshot.refresh_error.is_some()
        {
            return false;
        }
        let observed_epoch = match &snapshot.checkout {
            Some(checkout) => self
                .worktree_cursor
                .as_ref()
                .filter(|cursor| &cursor.checkout == checkout)
                .map(|cursor| &cursor.epoch),
            None => self.revision.as_ref().map(|revision| &revision.epoch),
        };
        observed_epoch.is_some() && observed_epoch == self.epoch.as_ref()
    }

    fn displayed_index_diff(
        &self,
        request: &IndexEditRequest,
    ) -> Option<&cate_protocol::repository_rpc::FileDiff> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return None;
        };
        if let Some(combined) = &snapshot.combined {
            combined.diff(request.edit)
        } else {
            self.review.diff(&request.path)
        }
    }

    fn select_checkout(&mut self, checkout: Option<WorktreeRepositorySelection>) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        if snapshot.checkout == checkout {
            return;
        }
        self.review.clear();
        self.combined_expansions = CombinedExpansions::default();
        self.selected_path = None;
        self.requested_file = None;
        self.revision = None;
        self.worktree_cursor = None;
        self.source_request = None;
        self.source_retry = None;
        self.worktree_request = None;
        let view = RepositorySnapshot {
            checkout,
            ignore_whitespace: snapshot.ignore_whitespace,
            ..RepositorySnapshot::default()
        };
        self.pending = self.review.set_comparison(view.comparison.clone());
        *snapshot = Arc::new(view);
    }

    fn checkout(&self) -> Option<&WorktreeRepositorySelection> {
        match &self.screen {
            RepositoryScreen::Open(snapshot) => snapshot.checkout.as_ref(),
            _ => None,
        }
    }

    /// Like legacy, History stays on the repository root while Changes
    /// selects a linked checkout.
    fn history_checkout(&self) -> Option<&WorktreeRepositorySelection> {
        None
    }

    fn ignoring_whitespace(&self) -> bool {
        matches!(&self.screen, RepositoryScreen::Open(snapshot) if snapshot.ignore_whitespace)
    }

    fn index_state(&self) -> Option<&RepositoryIndexEdit> {
        match &self.screen {
            RepositoryScreen::Open(snapshot) => snapshot.index_edit.as_ref(),
            _ => None,
        }
    }

    fn discard_state(&self) -> Option<&RepositoryDiscard> {
        match &self.screen {
            RepositoryScreen::Open(snapshot) => snapshot.discard.as_ref(),
            _ => None,
        }
    }

    fn set_discard_state(&mut self, state: Option<RepositoryDiscard>) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.discard != state
        {
            Arc::make_mut(snapshot).discard = state;
        }
    }

    fn confirming_discard(&self, plan: &Arc<DiscardPlan>) -> bool {
        matches!(self.discard_state(), Some(RepositoryDiscard::Confirming(current)) if Arc::ptr_eq(current, plan))
    }

    fn discard_matches(&self, request: &DiscardRequest, diff: &FileDiff) -> bool {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return false;
        };
        self.observed_index(snapshot)
            && snapshot
                .visible_discard()
                .is_some_and(|(current, displayed)| {
                    &current == request && displayed.as_ref() == diff
                })
            && (snapshot.combined.is_some() || self.review.diff(&request.path) == Some(diff))
    }

    fn accept_discard_plan(
        &mut self,
        request: &DiscardRequest,
        diff: &Arc<FileDiff>,
        plan: DiscardPlan,
    ) {
        if !matches!(self.discard_state(), Some(RepositoryDiscard::Preparing(current, displayed))
            if current == request && Arc::ptr_eq(displayed, diff))
        {
            return;
        }
        if !self.discard_matches(request, diff) {
            self.set_discard_state(None);
        } else if &plan.request == request && &plan.diff == diff.as_ref() {
            self.set_discard_state(Some(RepositoryDiscard::Confirming(Arc::new(plan))));
        } else {
            self.set_discard_state(Some(RepositoryDiscard::Refused(
                "This file changed. Review its changes and retry.".into(),
            )));
        }
    }

    async fn prepare_discard(
        &mut self,
        client: &mut LocalReconnectSession,
        request: DiscardRequest,
        diff: Arc<FileDiff>,
    ) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if !self.discard_matches(&request, &diff) {
            self.set_discard_state(None);
            return;
        }
        let result = client.repository_prepare_discard(&request).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        match result {
            Ok(plan) => self.accept_discard_plan(&request, &diff, plan),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
            }
            Err(error) => self.set_discard_state(Some(RepositoryDiscard::Refused(format!(
                "Could not prepare this discard. {error}"
            )))),
        }
    }

    async fn apply_discard(&mut self, client: &mut LocalReconnectSession, plan: &DiscardPlan) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        self.set_discard_state(None);
        if !self.discard_matches(&plan.request, &plan.diff) {
            return;
        }
        let result = client.repository_apply_discard(plan).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if result.as_ref().is_err_and(access_withdrawn) {
            self.retire();
            client.refresh_trust();
            return;
        }
        self.revision = None;
        self.set_worktree_cursor(None);
        if !self.invalidate_combined() {
            self.pending |= self.review.invalidate_working_comparison(true);
            self.set_index_state(None);
        }
        if let Err(error) = result {
            self.fail(format!("The runtime did not confirm the discard. {error}"));
        }
    }

    fn set_index_state(&mut self, state: Option<RepositoryIndexEdit>) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            if snapshot.combined.is_some() && state.is_none() {
                Arc::make_mut(snapshot)
                    .combined
                    .as_mut()
                    .expect("combined view")
                    .clear_plans();
            } else if snapshot.index_edit != state {
                Arc::make_mut(snapshot).index_edit = state;
            }
        }
    }

    fn index_request(&self) -> Option<IndexEditRequest> {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return None;
        };
        if snapshot.combined.is_some()
            || !self.observed_index(snapshot)
            || !self.review.inventory_ready()
        {
            return None;
        }
        let path = snapshot.selected.as_ref()?;
        let row = self.review.files().iter().find(|file| &file.path == path)?;
        if snapshot.diff.as_deref()? != self.review.diff(path)? {
            return None;
        }
        let edit = match snapshot.comparison {
            Comparison::Working => IndexEdit::Stage,
            Comparison::Staged => IndexEdit::Unstage,
            _ => return None,
        };
        Some(IndexEditRequest {
            path: path.clone(),
            previous_path: row.previous_path.clone(),
            checkout: snapshot.checkout.clone(),
            edit,
        })
    }

    fn queue_index_edit(&mut self) {
        if let RepositoryScreen::Open(snapshot) = &self.screen
            && snapshot.combined.is_some()
        {
            for edit in [IndexEdit::Stage, IndexEdit::Unstage] {
                let available = matches!(&self.screen, RepositoryScreen::Open(snapshot)
                    if snapshot.combined.as_ref().is_some_and(|combined| combined.plan(edit).is_none()));
                if available && self.index_request_for(edit).is_some() {
                    self.set_combined_plan(edit, Some(RepositoryIndexEdit::Preparing));
                }
            }
        } else if self.index_state().is_none() && self.index_request().is_some() {
            self.set_index_state(Some(RepositoryIndexEdit::Preparing));
        }
    }

    fn current_connection(&self, client: &LocalReconnectSession) -> bool {
        client
            .repository_connection()
            .is_some_and(|(connection, epoch)| {
                Some(connection) == self.connection && Some(&epoch) == self.epoch.as_ref()
            })
    }

    async fn prepare_index_edit(&mut self, client: &mut LocalReconnectSession) {
        let combined = self.combined_preparing();
        let request = match combined {
            Some(edit) => self.index_request_for(edit),
            None => self.index_request(),
        };
        let Some(request) = request else {
            if let Some(edit) = combined {
                self.set_combined_plan(edit, None);
            } else {
                self.set_index_state(None);
            }
            return;
        };
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let result = client.repository_prepare_index_edit(&request).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if let Some(edit) = combined {
            let state = match result {
                Ok(plan) => {
                    self.accept_combined_plan(&request, plan);
                    return;
                }
                Err(error) if access_withdrawn(&error) => {
                    self.retire();
                    client.refresh_trust();
                    return;
                }
                Err(error) => {
                    RepositoryIndexEdit::Refused(format!("Could not prepare this file. {error}"))
                }
            };
            self.set_combined_plan(edit, Some(state));
            return;
        }
        match result {
            Ok(plan) => self.accept_index_plan(&request, plan),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
            }
            Err(error) => self.set_index_state(Some(RepositoryIndexEdit::Refused(format!(
                "Could not prepare this file. {error}"
            )))),
        }
    }

    fn accept_combined_plan(&mut self, request: &IndexEditRequest, plan: IndexEditPlan) {
        let edit = request.edit;
        if !matches!(&self.screen, RepositoryScreen::Open(snapshot)
            if snapshot.combined.as_ref().is_some_and(|combined| matches!(combined.plan(edit), Some(RepositoryIndexEdit::Preparing))))
        {
            return;
        }
        if self.index_request_for(edit).as_ref() != Some(request) {
            self.set_combined_plan(edit, None);
            return;
        }
        let state = if plan.request == *request
            && self.displayed_index_diff(request) == Some(&plan.diff)
        {
            RepositoryIndexEdit::Ready(Arc::new(plan))
        } else {
            RepositoryIndexEdit::Refused("This file changed. Reload its changes and retry.".into())
        };
        self.set_combined_plan(edit, Some(state));
    }

    fn accept_index_plan(&mut self, request: &IndexEditRequest, plan: IndexEditPlan) {
        if !matches!(self.index_state(), Some(RepositoryIndexEdit::Preparing))
            || self.index_request().as_ref() != Some(request)
        {
            return;
        }
        if plan.request == *request && self.review.diff(&request.path) == Some(&plan.diff) {
            self.set_index_state(Some(RepositoryIndexEdit::Ready(Arc::new(plan))));
        } else {
            self.pending |= self.review.invalidate_working_comparison(true);
            self.set_index_state(Some(RepositoryIndexEdit::Refused(
                "This file changed. Check the refreshed diff and retry.".into(),
            )));
        }
    }

    async fn apply_index_edit(&mut self, client: &mut LocalReconnectSession, plan: &IndexEditPlan) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if self.index_request_for(plan.request.edit).as_ref() != Some(&plan.request)
            || self.displayed_index_diff(&plan.request) != Some(&plan.diff)
        {
            self.set_index_state(None);
            self.invalidate_combined();
            return;
        }
        let result = client.repository_apply_index_edit(plan).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        match result {
            Ok(()) => {
                self.revision = None;
                self.set_worktree_cursor(None);
                if !self.invalidate_combined() {
                    self.pending |= self.review.invalidate_working_comparison(true);
                    self.set_index_state(None);
                }
            }
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
            }
            Err(error) => {
                let message = format!("The runtime did not confirm the index edit. {error}");
                if self.invalidate_combined() {
                    self.fail(message);
                } else {
                    self.pending |= self.review.invalidate_working_comparison(true);
                    self.set_index_state(Some(RepositoryIndexEdit::Refused(message)));
                }
            }
        }
    }

    fn selected_checkout_changed(&mut self, error: &DocumentTransportError) -> bool {
        if self.checkout().is_none()
            || !matches!(error,
            DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error))
                if matches!(error.code, RpcErrorCode::Gone | RpcErrorCode::Conflict))
        {
            return false;
        }
        self.select_checkout(None);
        self.request_worktrees(
            WorktreeRequest::List(Some(
                "The selected checkout changed. Choose it again to review its changes.".into(),
            )),
            "Reloading worktrees…",
        );
        true
    }

    fn observe_worktree(&mut self, result: WorktreeWatchResult) {
        let (cursor, changed) = match result {
            WorktreeWatchResult::Changed { cursor, .. } => (cursor, true),
            WorktreeWatchResult::Unchanged { cursor } => (cursor, false),
        };
        if self.epoch.as_ref() != Some(&cursor.epoch) || self.checkout() != Some(&cursor.checkout) {
            return;
        }
        if changed || self.worktree_cursor.as_ref() != Some(&cursor) {
            self.retire_commit_preparation();
            self.set_index_state(None);
            self.set_discard_state(None);
            let refresh = self.ignoring_whitespace()
                || self
                    .worktree_cursor
                    .as_ref()
                    .is_none_or(|previous| previous.status != cursor.status);
            if !self.invalidate_combined() {
                self.pending |= self.review.invalidate_working_comparison(refresh);
            }
        }
        self.set_worktree_cursor(Some(cursor));
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.refresh_error.is_some()
        {
            Arc::make_mut(snapshot).refresh_error = None;
        }
        self.queue_index_edit();
    }

    fn set_worktree_cursor(&mut self, cursor: Option<WorktreeWatchCursor>) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.worktree_cursor.as_deref() != cursor.as_ref()
        {
            Arc::make_mut(snapshot).worktree_cursor = cursor.clone().map(Arc::new);
        }
        self.worktree_cursor = cursor;
    }

    fn observe_primary(&mut self, revision: RepositoryRevision) {
        if self.revision.as_ref() != Some(&revision) {
            if self.revision.is_some() {
                self.retire_worktree_integration_confirmation();
            }
            self.retire_commit_preparation();
            self.set_index_state(None);
            self.set_discard_state(None);
            self.invalidate_combined();
        }
        if self.review.observe_revision(revision.clone()) {
            if self.ignoring_whitespace() {
                // A content-only change can add or remove a row from this inventory.
                self.review.invalidate_working_comparison(true);
            }
            self.pending = true;
        }
        self.revision = Some(revision);
    }

    pub async fn watch(&mut self, client: &mut LocalReconnectSession) {
        if let Some(checkout) = self.checkout().cloned() {
            let result = client
                .watch_worktree_repository(&WorktreeWatchRequest {
                    checkout,
                    after: self.worktree_cursor.clone(),
                })
                .await;
            match result {
                Ok(result) => self.observe_worktree(result),
                Err(error) if access_withdrawn(&error) => {
                    self.retire();
                    client.refresh_trust();
                }
                Err(error) => {
                    self.retire_commit_preparation();
                    self.set_index_state(None);
                    self.set_discard_state(None);
                    if !self.selected_checkout_changed(&error)
                        && let RepositoryScreen::Open(snapshot) = &mut self.screen
                    {
                        Arc::make_mut(snapshot).refresh_error =
                            Some(format!("Checking worktree changes failed. {error}"));
                    }
                }
            }
            return;
        }
        let result = client
            .watch_repository(&RepositoryWatch {
                after: self.revision.clone(),
            })
            .await;
        if matches!(&result, Err(error) if access_withdrawn(error)) {
            self.retire();
            client.refresh_trust();
            return;
        }
        self.finish_primary_watch(result);
    }

    fn finish_primary_watch(
        &mut self,
        result: Result<RepositoryWatchResult, DocumentTransportError>,
    ) {
        let error = match result {
            Ok(RepositoryWatchResult::Changed { revision, .. })
            | Ok(RepositoryWatchResult::Unchanged { revision })
                if self.epoch.as_ref() == Some(&revision.epoch) =>
            {
                self.observe_primary(revision);
                None
            }
            Err(error) => {
                self.retire_worktree_integration_confirmation();
                self.set_index_state(None);
                self.set_discard_state(None);
                Some(format!("Checking repository changes failed. {error}"))
            }
            _ => return,
        };
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.refresh_error != error
        {
            Arc::make_mut(snapshot).refresh_error = error;
            self.retire_commit_preparation();
        }
        self.queue_index_edit();
    }

    pub async fn step(&mut self, client: &mut LocalReconnectSession) {
        if let Some(request) = self.stash_apply.take() {
            self.apply_stash(client, &request).await;
            return;
        }
        if let Some(request) = self.branch_mutation.take() {
            self.apply_branch_mutation(client, &request).await;
            return;
        }
        if self.commit.creating() {
            self.apply_commit(client).await;
            return;
        }
        if let Some(plan) = self.index_apply.take() {
            self.apply_index_edit(client, &plan).await;
            return;
        }
        if let Some(requests) = self.index_all.take() {
            self.apply_index_all(client, requests).await;
            return;
        }
        match self.discard_state().cloned() {
            Some(RepositoryDiscard::Preparing(request, diff)) => {
                self.prepare_discard(client, request, diff).await;
                return;
            }
            Some(RepositoryDiscard::Applying(plan)) => {
                self.apply_discard(client, &plan).await;
                return;
            }
            _ => {}
        }
        if let Some(request) = self.worktree_request.clone() {
            match request {
                WorktreeRequest::List(status) => {
                    let result = client.repository_worktrees().await;
                    self.worktree_request = None;
                    self.finish_worktrees(client, result, status);
                }
                WorktreeRequest::ValidateAdoption(selected) => {
                    let latest = client.repository_worktrees().await;
                    if latest
                        .as_ref()
                        .is_ok_and(|inventory| can_adopt(inventory, &selected))
                    {
                        self.request_worktrees(
                            WorktreeRequest::Adopt(selected),
                            "Adopting worktree…",
                        );
                    } else {
                        self.worktree_request = None;
                        let status = latest.is_ok().then(|| {
                            "The selected worktree changed. Review the refreshed list.".into()
                        });
                        self.finish_worktrees(client, latest, status);
                    }
                }
                WorktreeRequest::Adopt(selected) => self.adopt_worktree(client, &selected).await,
                WorktreeRequest::CaptureIntegration(checkout, direction) => {
                    self.capture_worktree_integration(client, checkout, direction)
                        .await
                }
                WorktreeRequest::Integrate(request) => {
                    self.integrate_worktree(client, &request).await
                }
                WorktreeRequest::OpenTerminal(selected) => {
                    self.open_worktree_terminal(client, &selected).await
                }
                WorktreeRequest::CaptureHead => self.capture_worktree_head(client).await,
                WorktreeRequest::Create(request) => self.create_worktree(client, &request).await,
                WorktreeRequest::InspectPullRequest(request) => {
                    self.inspect_pull_request(client, &request).await
                }
                WorktreeRequest::CheckoutPullRequest(request) => {
                    self.checkout_pull_request(client, &request).await
                }
                WorktreeRequest::Remove(request) => self.remove_worktree(client, &request).await,
                WorktreeRequest::Restore(request) => self.restore_worktree(client, &request).await,
                WorktreeRequest::VerifyArchive(request) => {
                    let refresh = match client.repository_verify_worktree_archive(&request).await {
                        Ok(receipt)
                            if receipt.registration == request.registration
                                && receipt.observation.as_ref() == Some(&request.observation)
                                && receipt.state == WorktreeArchiveState::Recoverable =>
                        {
                            WorktreeRequest::RefreshVerifiedArchive(receipt)
                        }
                        Ok(_) => WorktreeRequest::List(Some(
                            "The runtime did not verify this worktree archive.".into(),
                        )),
                        Err(error) if access_withdrawn(&error) => {
                            self.retire();
                            client.refresh_trust();
                            return;
                        }
                        Err(error) => WorktreeRequest::List(Some(format!(
                            "Worktree archive verification failed. {error}"
                        ))),
                    };
                    self.request_worktrees(refresh, "Refreshing worktrees…");
                }
                WorktreeRequest::RefreshVerifiedArchive(verified) => {
                    let result = client.repository_worktrees().await;
                    self.worktree_request = None;
                    let status = verification_refresh_status(&verified, result.as_ref().ok());
                    self.finish_worktrees(client, result, Some(status.into()));
                }
                WorktreeRequest::Forget(request) => self.forget_worktree(client, &request).await,
            }
            return;
        }
        if matches!(self.index_state(), Some(RepositoryIndexEdit::Preparing))
            || self.combined_preparing().is_some()
        {
            self.prepare_index_edit(client).await;
            return;
        }
        if let Some(request) = self.source_request.clone() {
            let (sources, comparison) = match &request {
                SourceRequest::History(cursor) => {
                    let history = HistoryRequest {
                        limit: 24,
                        cursor: cursor.clone(),
                    };
                    let result = if let Some(checkout) = self.history_checkout() {
                        client
                            .repository_worktree_history(&WorktreeHistoryRequest {
                                checkout: checkout.clone(),
                                history,
                            })
                            .await
                    } else {
                        client.repository_history(&history).await
                    };
                    result.map(|page| (Some(self.history_source(page)), None))
                }
                SourceRequest::Branches => {
                    let result = if let Some(checkout) = self.checkout() {
                        client.repository_worktree_branches(checkout).await
                    } else {
                        client.repository_branches().await
                    };
                    result.map(|inventory| (Some(self.branch_source(inventory)), None))
                }
                SourceRequest::Stash => client
                    .repository_stash_state(&StashStateRequest {
                        checkout: self.checkout().cloned(),
                    })
                    .await
                    .map(|state| (Some(RepositorySources::Stash(Arc::new(state))), None)),
                SourceRequest::CompareBranch(request) => {
                    let result = if let Some(checkout) = self.checkout() {
                        client
                            .repository_worktree_branch_comparison(
                                &WorktreeBranchComparisonRequest {
                                    checkout: checkout.clone(),
                                    comparison: request.clone(),
                                },
                            )
                            .await
                    } else {
                        client.repository_branch_comparison(request).await
                    };
                    result.map(|selection| {
                        (
                            None,
                            Some(Comparison::Commits {
                                old: selection.old,
                                new: selection.new,
                            }),
                        )
                    })
                }
            }
            .unwrap_or_else(|error| {
                if access_withdrawn(&error) {
                    self.retire();
                    client.refresh_trust();
                } else {
                    self.source_retry = Some(request);
                    self.fail(format!("Loading repository comparison failed. {error}"));
                }
                (None, None)
            });
            self.source_request = None;
            if let Some(sources) = sources
                && let RepositoryScreen::Open(snapshot) = &mut self.screen
            {
                Arc::make_mut(snapshot).sources = Some(sources);
            }
            if let Some(comparison) = comparison {
                self.compare(comparison);
            }
            return;
        }
        if !self.pending && self.commit_preparation_pending() {
            self.prepare_commit(client).await;
            return;
        }
        if matches!(&self.screen, RepositoryScreen::Open(snapshot) if snapshot.combined.is_some()) {
            self.step_combined(client).await;
            return;
        }
        let checkout = self.checkout().cloned();
        let result = if self.ignoring_whitespace() {
            client
                .step_filtered_repository_review(&mut self.review, checkout.as_ref())
                .await
        } else if let Some(checkout) = checkout {
            client
                .step_worktree_review(&mut self.review, &checkout)
                .await
        } else {
            client.step_repository_review(&mut self.review).await
        };
        match result {
            Ok(_) => self.pending = self.review.has_queued_requests(),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
                return;
            }
            Err(error) => {
                if self.selected_checkout_changed(&error) {
                    return;
                }
                self.pending = self.review.has_queued_requests();
                if !self.review.inventory_ready() {
                    self.fail(format!("Loading repository changes failed. {error}"));
                    return;
                }
            }
        }
        self.publish();
        self.queue_index_edit();
    }

    async fn apply_stash(&mut self, client: &mut LocalReconnectSession, request: &StashRequest) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let result = client.repository_apply_stash(request).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if matches!(&result, Err(error) if access_withdrawn(error)) {
            self.retire();
            client.refresh_trust();
            return;
        }
        self.revision = None;
        self.set_worktree_cursor(None);
        self.retire_commit_preparation();
        self.set_index_state(None);
        self.set_discard_state(None);
        self.compare(Comparison::Working);
        self.pending |= self.review.invalidate_working_comparison(true);
        self.request_source(SourceRequest::Stash);
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            let snapshot = Arc::make_mut(snapshot);
            snapshot.sources = None;
            snapshot.stash_mutating = false;
            snapshot.stash_error = result
                .err()
                .map(|error| format!("Stash operation failed. {error}"));
        }
    }

    async fn apply_branch_mutation(
        &mut self,
        client: &mut LocalReconnectSession,
        request: &BranchMutation,
    ) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let result = match request {
            BranchMutation::Create(request) => client
                .repository_create_branch(request)
                .await
                .map(|()| None),
            BranchMutation::Switch(request) => client
                .repository_switch_branch(request)
                .await
                .map(|()| None),
            BranchMutation::Delete(request) => client
                .repository_delete_branch(request)
                .await
                .map(|()| None),
            BranchMutation::Cleanup(request) => {
                client.repository_cleanup_branches(request).await.map(Some)
            }
            BranchMutation::Fetch(request) => {
                client.repository_fetch_remote(request).await.map(|()| None)
            }
            BranchMutation::Pull(request) => client
                .repository_pull_fast_forward(request)
                .await
                .map(|()| None),
            BranchMutation::Push(request) => {
                client.repository_push_branch(request).await.map(|()| None)
            }
            BranchMutation::Merge(request) => client
                .repository_merge_branch_fast_forward(request)
                .await
                .map(|()| None),
        };
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if matches!(&result, Err(error) if access_withdrawn(error)) {
            self.retire();
            client.refresh_trust();
            return;
        }
        self.finish_branch_mutation(request, result);
    }

    fn finish_branch_mutation(
        &mut self,
        request: &BranchMutation,
        result: Result<Option<BranchCleanupReceipt>, DocumentTransportError>,
    ) {
        let pulling = matches!(request, BranchMutation::Pull(_));
        let pushing = matches!(request, BranchMutation::Push(_));
        let merging = matches!(request, BranchMutation::Merge(_));
        let changes_checkout = pulling
            || merging
            || matches!(
                request,
                BranchMutation::Create(_) | BranchMutation::Switch(_)
            );
        let refresh_status =
            changes_checkout || (matches!(request, BranchMutation::Fetch(_)) && result.is_ok());
        if refresh_status {
            self.revision = None;
            self.set_worktree_cursor(None);
        }
        if changes_checkout {
            self.retire_commit_preparation();
            if pulling || merging || result.is_ok() {
                self.compare(Comparison::Working);
            }
        }
        if refresh_status && !self.invalidate_combined() {
            self.pending |= self.review.invalidate_working_comparison(true);
        }
        self.request_source(SourceRequest::Branches);
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            let snapshot = Arc::make_mut(snapshot);
            snapshot.branch_mutating = false;
            snapshot.branch_error = match result {
                Ok(receipt) => {
                    snapshot.sources = None;
                    snapshot.branch_cleanup_receipt = receipt;
                    if pushing {
                        snapshot.branch_notice = Some("Push completed.".into());
                    } else if merging {
                        snapshot.branch_notice = Some("Fast-forward merge completed.".into());
                    }
                    None
                }
                Err(error) if matches!(request, BranchMutation::Cleanup(_)) => {
                    Some(format!("Could not confirm branch cleanup. {error}"))
                }
                Err(error) if matches!(request, BranchMutation::Fetch(_)) => {
                    Some(format!("Fetch failed. {error}"))
                }
                Err(error) if pulling => Some(format!("Fast-forward pull failed. {error}")),
                Err(error) if pushing => Some(format!("Push failed. {error}")),
                Err(error) if merging => Some(format!("Fast-forward merge failed. {error}")),
                Err(error) if !changes_checkout => {
                    Some(format!("Could not confirm branch deletion. {error}"))
                }
                Err(error) => Some(format!("Could not confirm the branch switch. {error}")),
            };
        }
    }

    async fn step_combined(&mut self, client: &mut LocalReconnectSession) {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return;
        };
        let Some(combined) = &snapshot.combined else {
            return;
        };
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if !snapshot.inventory_ready {
            let request = CombinedStatusRequest {
                checkout: snapshot.checkout.clone(),
                ignore_whitespace: snapshot.ignore_whitespace,
            };
            let status = client.repository_combined_status(&request).await;
            if !self.current_connection(client) {
                self.reconcile(Some(client));
                return;
            }
            if matches!(&status, Err(error) if access_withdrawn(error)) {
                self.retire();
                client.refresh_trust();
            } else {
                self.finish_combined_inventory(status);
            }
            return;
        }
        let Some(key) = self.combined_expansions.next().cloned() else {
            self.pending = false;
            return;
        };
        let Some(row) = combined.rows.get(&key) else {
            self.combined_expansions.retain_keys(&combined.rows);
            self.publish_combined_expansions();
            return;
        };
        let request = row.request(snapshot.checkout.clone());
        if !request.valid() {
            self.complete_combined_expansion(&key, ExpandedRepositoryFile::Failed);
            return;
        }
        let result = client.repository_combined_diff(&request).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        match result {
            Ok(diff) => self.accept_combined_diff(&request, diff),
            Err(error) if access_withdrawn(&error) => {
                self.retire();
                client.refresh_trust();
            }
            Err(_) => self.complete_combined_expansion(&key, ExpandedRepositoryFile::Failed),
        }
    }

    fn finish_combined_inventory(
        &mut self,
        result: Result<CombinedRepositoryStatus, DocumentTransportError>,
    ) {
        match result {
            Ok(status) => self.accept_combined_status(status),
            Err(error) => {
                // This capture can conflict with ordinary content edits.
                // The checkout watcher owns selection retirement.
                self.pending = false;
                self.fail(format!(
                    "Loading combined repository changes failed. {error}"
                ));
            }
        }
    }

    fn accept_combined_status(&mut self, status: CombinedRepositoryStatus) {
        if !status.valid() {
            self.pending = false;
            self.fail("The runtime did not return a valid combined inventory.".into());
            return;
        }
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        let snapshot = Arc::make_mut(snapshot);
        let Some(combined) = &mut snapshot.combined else {
            return;
        };
        snapshot.files = combined.replace_inventory(status);
        self.combined_expansions.retain_keys(&combined.rows);
        if self
            .selected_path
            .as_ref()
            .is_some_and(|key| !combined.rows.contains_key(key))
        {
            self.selected_path = None;
        }
        if let Some(path) = self.requested_file.take()
            && let Some((key, _)) = combined.rows.iter().find(|(_, row)| {
                row.working
                    .as_ref()
                    .or(row.staged.as_ref())
                    .is_some_and(|change| change.path == path)
            })
        {
            self.combined_expansions.toggle(key.clone());
            self.selected_path = Some(key.clone());
        }
        snapshot.inventory_ready = true;
        snapshot.error = None;
        self.publish_combined_expansions();
    }

    fn accept_combined_diff(&mut self, request: &CombinedDiffRequest, diff: CombinedFileDiff) {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return;
        };
        let Some(key) = self.combined_expansions.next().cloned() else {
            return;
        };
        if !snapshot.inventory_ready
            || !snapshot
                .combined
                .as_ref()
                .and_then(|combined| combined.rows.get(&key))
                .is_some_and(|row| row.request(snapshot.checkout.clone()) == *request)
        {
            return;
        }
        let result = if diff.valid_for(request) {
            ExpandedRepositoryFile::Combined(Arc::new(diff))
        } else {
            ExpandedRepositoryFile::Failed
        };
        self.complete_combined_expansion(&key, result);
    }

    fn complete_combined_expansion(&mut self, key: &FilePath, diff: ExpandedRepositoryFile) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && self.selected_path.as_ref() == Some(key)
            && let Some(combined) = &mut Arc::make_mut(snapshot).combined
            && let ExpandedRepositoryFile::Combined(diff) = &diff
        {
            combined.replace_diff(diff);
        }
        self.combined_expansions.complete(key, diff);
        self.publish_combined_expansions();
        self.queue_index_edit();
    }

    fn publish_combined_expansions(&mut self) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        let snapshot = Arc::make_mut(snapshot);
        snapshot.expanded = self.combined_expansions.snapshot();
        snapshot.selected.clone_from(&self.selected_path);
        if snapshot.inventory_ready {
            self.pending = self.combined_expansions.next().is_some();
        }
    }

    fn history_source(&self, page: HistoryPage) -> RepositorySources {
        // Updating a value-equal snapshot does not republish the visible rows.
        if let RepositoryScreen::Open(snapshot) = &self.screen
            && let Some(RepositorySources::History(current)) = &snapshot.sources
            && current.as_ref() == &page
        {
            return RepositorySources::History(Arc::clone(current));
        }
        RepositorySources::History(Arc::new(page))
    }

    fn branch_source(&self, inventory: BranchInventory) -> RepositorySources {
        // The desktop publishes snapshots by value. Keep the visible identity
        // when a reload returns the same list.
        if let RepositoryScreen::Open(snapshot) = &self.screen
            && let Some(RepositorySources::Branches(current)) = &snapshot.sources
            && current.as_ref() == &inventory
        {
            return RepositorySources::Branches(Arc::clone(current));
        }
        RepositorySources::Branches(Arc::new(inventory))
    }

    fn publish(&mut self) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        let ready = self.review.inventory_ready();
        if ready && let Some(path) = &self.selected_path {
            if self.review.files().iter().any(|file| &file.path == path) {
                if snapshot.selected.as_ref() != Some(path) {
                    self.pending |= self.review.expand(path);
                }
            } else if !snapshot.ignore_whitespace {
                self.selected_path = None;
            }
        }
        let files = self.review.files();
        let selected = self
            .selected_path
            .as_ref()
            .filter(|path| self.review.is_expanded(path));
        let expanded: BTreeMap<_, _> = self
            .review
            .expanded_paths()
            .map(|path| {
                let unchanged_row = files.iter().find(|file| &file.path == path)
                    == snapshot.files.iter().find(|file| &file.path == path);
                let previous = snapshot.expanded.get(path).filter(|_| unchanged_row);
                let current = self.review.diff(path);
                let view = match (current, previous) {
                    (Some(current), Some(ExpandedRepositoryFile::Diff(previous)))
                        if current == previous.as_ref() =>
                    {
                        ExpandedRepositoryFile::Diff(Arc::clone(previous))
                    }
                    (Some(current), _) => ExpandedRepositoryFile::Diff(Arc::new(current.clone())),
                    (None, _) if self.review.diff_failed(path) => ExpandedRepositoryFile::Failed,
                    // Keep a warm read visible while the same row refreshes. It cannot
                    // back a mutation until RepositoryReview admits the fresh diff.
                    (None, Some(ExpandedRepositoryFile::Diff(previous))) => {
                        ExpandedRepositoryFile::Diff(Arc::clone(previous))
                    }
                    (None, _) => ExpandedRepositoryFile::Loading,
                };
                (path.clone(), view)
            })
            .collect();
        let focused = selected.and_then(|path| match expanded.get(path) {
            Some(ExpandedRepositoryFile::Diff(diff)) => Some(diff),
            _ => None,
        });
        let replace_diff = snapshot.diff.as_deref() != focused.map(AsRef::as_ref)
            || snapshot.selected.as_ref() != selected;
        if snapshot.inventory_ready == ready
            && snapshot.files == files
            && snapshot.selected.as_ref() == selected
            && snapshot.expanded == expanded
            && !replace_diff
        {
            return;
        }
        let selected = selected.cloned();
        let snapshot = Arc::make_mut(snapshot);
        snapshot.inventory_ready = ready;
        if snapshot.files != files {
            snapshot.files = files.to_vec();
        }
        snapshot.selected = selected;
        if snapshot.selected.is_none() {
            snapshot.index_edit = None;
        }
        if replace_diff {
            // Focus changes retire the displayed authority of pending actions.
            snapshot.diff = focused.map(|diff| Arc::new((**diff).clone()));
        }
        snapshot.expanded = expanded;
        snapshot.error = None;
    }

    fn fail(&mut self, message: String) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.error.as_deref() != Some(&message)
        {
            Arc::make_mut(snapshot).error = Some(message);
        }
    }
}

fn worktree_integration_request(
    checkout: WorktreeRepositorySelection,
    linked: &BranchInventory,
    primary: &BranchInventory,
    direction: WorktreeIntegrationDirection,
) -> Result<WorktreeIntegration, String> {
    let linked = attached_branch(linked)
        .filter(|_| linked.repository_present)
        .ok_or_else(|| "Check out a local branch in the linked worktree first.".to_owned())?;
    let primary = attached_branch(primary)
        .filter(|_| primary.repository_present)
        .ok_or_else(|| "Check out a local branch in the primary checkout first.".to_owned())?;
    let request = match direction {
        WorktreeIntegrationDirection::IntoPrimary => {
            let request = MergeWorktreeRequest {
                source_checkout: checkout,
                source: linked.clone(),
                destination: primary.clone(),
            };
            request
                .valid()
                .then_some(WorktreeIntegration::Merge(request))
        }
        WorktreeIntegrationDirection::FromPrimary => {
            let request = UpdateWorktreeRequest {
                checkout,
                primary: primary.clone(),
                linked: linked.clone(),
            };
            request
                .valid()
                .then_some(WorktreeIntegration::Update(request))
        }
    };
    request.ok_or_else(|| "The selected branches could not be used for this operation.".into())
}

fn worktree_update_notice(registration: &FilePath, outcome: UpdateWorktreeOutcome) -> String {
    let name = file_path_label(registration);
    match outcome {
        UpdateWorktreeOutcome::Updated => format!("Updated {name} from the primary checkout."),
        UpdateWorktreeOutcome::Conflicts => format!(
            "Merge conflicts are in {name}. Open its terminal to resolve or abort the merge."
        ),
    }
}

fn observes_branch_row(
    snapshot: &RepositorySnapshot,
    checkout: Option<&WorktreeRepositorySelection>,
    inventory: &Arc<BranchInventory>,
    target: &Branch,
) -> bool {
    observes_branch_inventory(snapshot, checkout, inventory)
        && inventory.current.as_ref() != Some(&target.name)
        && inventory.branches.contains(target)
}

fn observes_branch_inventory(
    snapshot: &RepositorySnapshot,
    checkout: Option<&WorktreeRepositorySelection>,
    inventory: &Arc<BranchInventory>,
) -> bool {
    snapshot.checkout.as_ref() == checkout
        && snapshot.refresh_error.is_none()
        && matches!(&snapshot.sources, Some(RepositorySources::Branches(current))
            if Arc::ptr_eq(current, inventory)
                && current.repository_present
                && (current.head.is_some() || current.current.is_some()))
}

fn observes_history(
    snapshot: &RepositorySnapshot,
    checkout: Option<&WorktreeRepositorySelection>,
    history: &Arc<HistoryPage>,
) -> bool {
    snapshot.checkout.as_ref() == checkout
        && matches!(&snapshot.sources, Some(RepositorySources::History(current))
            if Arc::ptr_eq(current, history))
}

fn archive_status(request: &RemoveWorktreeRequest, receipt: &WorktreeArchive) -> &'static str {
    if receipt.registration != request.registration {
        "The runtime reported a different worktree. Review the refreshed list."
    } else if matches!(receipt.state, WorktreeArchiveState::Recoverable) {
        "Worktree archived."
    } else {
        "The runtime did not confirm a recoverable archive. Review the refreshed list."
    }
}

fn verification_refresh_status(
    verified: &WorktreeArchive,
    inventory: Option<&WorktreeInventory>,
) -> &'static str {
    match inventory {
        Some(inventory) if can_restore(inventory, verified) => "Worktree archive verified.",
        Some(_) => "The verified archive changed. Review the refreshed list.",
        None => "Could not confirm the verified archive in the current worktree list.",
    }
}

fn access_withdrawn(error: &DocumentTransportError) -> bool {
    matches!(error, DocumentTransportError::Controller(DocumentConnectionIssue::Remote(error))
        if error.code == RpcErrorCode::Unauthorized)
}

#[cfg(test)]
mod tests {
    mod legacy_repository_contract;
    mod legacy_repository_ui;
    mod phase2_desktop_workspace_source_control;
    mod phase2_repository_client_flows;
    mod phase2_repository_client_status;

    use super::*;
    use cate_client::RepositoryReviewRequest;
    use cate_protocol::{
        file_rpc::FilePath,
        repository_rpc::{
            Branch, ChangeKind, ChangedFile, DiffSide, FileDiff, HistoryCommit, LinkedCheckout,
            WorktreeRecord,
        },
    };

    fn index_selection(
        comparison: Comparison,
        previous_path: Option<FilePath>,
    ) -> (RepositorySession, FilePath, FileDiff) {
        let kind = if previous_path.is_some() {
            ChangeKind::Renamed
        } else {
            ChangeKind::Modified
        };
        text_selection(comparison, kind, previous_path)
    }

    #[test]
    fn files_focus_expands_only_the_requested_staged_row() {
        use cate_protocol::repository_rpc::{ChangeArea, CombinedStatusRow, FileStatus};

        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open_focused(FilePath::UnixBytes(b"staged.txt".to_vec()));
        let path = FilePath::Utf8("staged.txt".into());
        let row = |path: FilePath| CombinedStatusRow {
            index_path: path.clone(),
            staged: Some(FileStatus {
                path,
                area: ChangeArea::Staged,
                kind: ChangeKind::Modified,
                previous_path: None,
            }),
            working: None,
            net: None,
        };
        session.accept_combined_status(CombinedRepositoryStatus {
            repository_present: true,
            head: None,
            rows: vec![row(FilePath::Utf8("other.txt".into())), row(path.clone())],
        });
        let RepositoryScreen::Open(snapshot) = session.screen() else {
            panic!("combined view");
        };
        assert_eq!(snapshot.selected.as_ref(), Some(&path));
        assert_eq!(snapshot.expanded.len(), 1);
        assert!(snapshot.expanded.contains_key(&path));
        assert_eq!(session.combined_expansions.next(), Some(&path));
    }

    #[test]
    fn raw_expansions_keep_independent_reads_and_focus_exact_actions() {
        let epoch = EpochId::new("expanded-review").unwrap();
        let first = FilePath::Utf8("a.txt".into());
        let second = FilePath::Utf8("b.txt".into());
        let mut session = RepositorySession {
            epoch: Some(epoch.clone()),
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        session.observe_primary(RepositoryRevision {
            epoch,
            status: 1,
            content: 1,
        });
        let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = session.review.take_request()
        else {
            panic!("changed file request");
        };
        assert!(
            session.review.complete_changed_files(
                id,
                [&first, &second]
                    .into_iter()
                    .map(|path| ChangedFile {
                        path: path.clone(),
                        kind: ChangeKind::Modified,
                        previous_path: None,
                    })
                    .collect(),
            )
        );
        session.publish();
        assert!(session.review.take_request().is_none());

        let diff = |text: &str| FileDiff {
            old: DiffSide::Text { text: "old".into() },
            new: DiffSide::Text { text: text.into() },
            hunks: None,
        };
        for (path, text) in [(&first, "first"), (&second, "second")] {
            session.act(RepositoryAction::Select(path.clone()));
            let Some(RepositoryReviewRequest::Diff { id, request }) = session.review.take_request()
            else {
                panic!("expanded file request");
            };
            assert_eq!(&request.path, path);
            assert!(session.review.complete_diff(id, diff(text)));
            session.publish();
            session.queue_index_edit();
        }
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.expanded.len() == 2 && snapshot.selected.as_ref() == Some(&second)));
        assert_eq!(session.index_request().unwrap().path, second);

        session.act(RepositoryAction::FocusFile(first.clone()));
        assert_eq!(session.index_request().unwrap().path, first);
        session.act(RepositoryAction::Select(second.clone()));
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.expanded.len() == 1 && snapshot.expanded.contains_key(&first)));
        assert_eq!(session.index_request().unwrap().path, first);

        session.act(RepositoryAction::CollapseAll);
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.expanded.is_empty() && snapshot.selected.is_none() && snapshot.diff.is_none()));
        assert!(session.index_request().is_none());
        session.act(RepositoryAction::Select(second.clone()));
        assert!(session.review.take_request().is_none());
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if matches!(snapshot.expanded.get(&second), Some(ExpandedRepositoryFile::Diff(current))
                if current.as_ref() == &diff("second"))));
    }

    fn text_selection(
        comparison: Comparison,
        kind: ChangeKind,
        previous_path: Option<FilePath>,
    ) -> (RepositorySession, FilePath, FileDiff) {
        let epoch = EpochId::new("index-selection").unwrap();
        let path = FilePath::Utf8("file.txt".into());
        let mut session = RepositorySession {
            epoch: Some(epoch.clone()),
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        session.act(RepositoryAction::Compare(comparison));
        session.observe_primary(RepositoryRevision {
            epoch,
            status: 1,
            content: 1,
        });
        let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = session.review.take_request()
        else {
            panic!("changed file request");
        };
        assert!(session.review.complete_changed_files(
            id,
            vec![ChangedFile {
                path: path.clone(),
                kind,
                previous_path,
            }],
        ));
        session.publish();
        session.act(RepositoryAction::Select(path.clone()));
        assert!(session.index_state().is_none());
        let Some(RepositoryReviewRequest::Diff { id, .. }) = session.review.take_request() else {
            panic!("selected diff request");
        };
        let diff = FileDiff {
            old: DiffSide::Text {
                text: "before\n".into(),
            },
            new: match kind {
                ChangeKind::Deleted => DiffSide::Missing,
                _ => DiffSide::Text {
                    text: "after\n".into(),
                },
            },
            hunks: None,
        };
        assert!(session.review.complete_diff(id, diff.clone()));
        session.publish();
        session.queue_index_edit();
        (session, path, diff)
    }

    fn discard_selection(session: &mut RepositorySession) -> (DiscardRequest, Arc<FileDiff>) {
        let RepositoryScreen::Open(snapshot) = &session.screen else {
            panic!("open review");
        };
        let (request, diff) = snapshot.visible_discard().unwrap();
        let diff = Arc::clone(diff);
        session.act(RepositoryAction::PrepareDiscard(
            request.clone(),
            Arc::clone(&diff),
        ));
        (request, diff)
    }

    #[test]
    fn warm_reopen_refreshes_and_a_lost_connection_forgets_it() {
        let (mut session, path, diff) = index_selection(Comparison::Working, None);
        session.close();
        session.open();
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if !snapshot.inventory_ready && snapshot.files.iter().any(|file| file.path == path)));
        assert!(matches!(
            session.review.take_request(),
            Some(RepositoryReviewRequest::ChangedFiles { .. })
        ));
        // Refreshing keeps the warm diff until a fresh one is admitted.
        session.publish();
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if matches!(snapshot.expanded.get(&path),
                Some(ExpandedRepositoryFile::Diff(value)) if value.as_ref() == &diff)));

        session.close();
        session.retire();
        session.open();
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.files.is_empty() && snapshot.expanded.is_empty()));
    }

    #[test]
    fn discard_requires_fresh_explicit_confirmation_and_cancel_retires_it() {
        let (mut session, _, _) = index_selection(Comparison::Working, None);
        let (request, diff) = discard_selection(&mut session);
        let plan = DiscardPlan {
            request: request.clone(),
            observation: [7; 32],
            diff: (*diff).clone(),
        };
        assert!(matches!(
            session.discard_state(),
            Some(RepositoryDiscard::Preparing(..))
        ));
        session.accept_discard_plan(&request, &diff, plan.clone());
        let Some(RepositoryDiscard::Confirming(first)) = session.discard_state().cloned() else {
            panic!("pending discard confirmation");
        };
        assert!(!session.mutating_repository_file());
        session.act(RepositoryAction::CancelDiscard(Arc::clone(&first)));
        session.act(RepositoryAction::ConfirmDiscard(Arc::clone(&first)));
        assert!(session.discard_state().is_none());
        assert!(!session.mutating_repository_file());

        let (request, diff) = discard_selection(&mut session);
        session.accept_discard_plan(&request, &diff, plan);
        let Some(RepositoryDiscard::Confirming(current)) = session.discard_state().cloned() else {
            panic!("fresh discard confirmation");
        };
        session.act(RepositoryAction::ConfirmDiscard(first));
        assert!(!session.mutating_repository_file());
        session.act(RepositoryAction::ConfirmDiscard(Arc::clone(&current)));
        assert!(session.mutating_repository_file());
        assert!(
            matches!(session.discard_state(), Some(RepositoryDiscard::Applying(plan))
            if Arc::ptr_eq(plan, &current))
        );
    }

    #[test]
    fn deleted_text_discard_binds_the_index_patch_and_linked_observation() {
        let (mut session, _, _) = text_selection(Comparison::Working, ChangeKind::Deleted, None);
        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("open review");
        };
        Arc::make_mut(snapshot).checkout = Some(checkout.clone());
        let cursor = WorktreeWatchCursor {
            epoch: session.epoch.clone().unwrap(),
            checkout,
            status: "1".repeat(64),
            content: "2".repeat(64),
        };
        session.worktree_cursor = Some(cursor.clone());
        let (request, diff) = discard_selection(&mut session);
        assert_eq!(request.checkout.as_ref(), Some(&cursor.checkout));
        assert_eq!(diff.new, DiffSide::Missing);
        let plan = DiscardPlan {
            request: request.clone(),
            observation: [7; 32],
            diff: (*diff).clone(),
        };
        let mut changed = plan.clone();
        changed.diff.old = DiffSide::Text {
            text: "a newer staged version\n".into(),
        };
        session.accept_discard_plan(&request, &diff, changed);
        assert!(matches!(
            session.discard_state(),
            Some(RepositoryDiscard::Refused(_))
        ));
        assert!(!session.mutating_repository_file());

        let (request, diff) = discard_selection(&mut session);
        session.accept_discard_plan(&request, &diff, plan);
        let Some(RepositoryDiscard::Confirming(plan)) = session.discard_state().cloned() else {
            panic!("linked checkout discard confirmation");
        };
        session.observe_worktree(WorktreeWatchResult::Unchanged {
            cursor: WorktreeWatchCursor {
                content: "3".repeat(64),
                ..cursor
            },
        });
        session.act(RepositoryAction::ConfirmDiscard(plan));
        assert!(session.discard_state().is_none());
        assert!(!session.mutating_repository_file());
    }

    #[test]
    fn index_all_queues_every_displayed_row_of_its_area() {
        use cate_protocol::repository_rpc::{ChangeArea, CombinedStatusRow, FileStatus};
        let epoch = EpochId::new("index-all").unwrap();
        let mut session = RepositorySession {
            epoch: Some(epoch.clone()),
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot::default())),
            ..RepositorySession::default()
        };
        session.act(RepositoryAction::CompareCombined);
        session.observe_primary(RepositoryRevision {
            epoch,
            status: 1,
            content: 1,
        });
        let path = |name: &str| FilePath::Utf8(name.into());
        let status = |name: &str, area| FileStatus {
            path: path(name),
            previous_path: None,
            area,
            kind: ChangeKind::Modified,
        };
        let row = |name: &str, staged: bool, working: bool| CombinedStatusRow {
            index_path: path(name),
            staged: staged.then(|| status(name, ChangeArea::Staged)),
            working: working.then(|| status(name, ChangeArea::Working)),
            net: None,
        };
        session.accept_combined_status(CombinedRepositoryStatus {
            repository_present: true,
            head: None,
            rows: vec![
                row("both", true, true),
                row("staged", true, false),
                row("working", false, true),
            ],
        });
        let queued = |session: &RepositorySession| {
            session.index_all.as_ref().map(|requests| {
                requests
                    .iter()
                    .map(|request| (request.path.clone(), request.edit))
                    .collect::<Vec<_>>()
            })
        };
        session.act(RepositoryAction::IndexAll(IndexEdit::Stage));
        assert_eq!(
            queued(&session),
            Some(vec![
                (path("both"), IndexEdit::Stage),
                (path("working"), IndexEdit::Stage),
            ])
        );
        assert!(session.pending() && session.mutating_repository_file());
        let RepositoryScreen::Open(snapshot) = session.screen() else {
            panic!("repository view");
        };
        assert_eq!(snapshot.index_all, Some(IndexEdit::Stage));
        // A second request waits for the running one.
        session.act(RepositoryAction::IndexAll(IndexEdit::Unstage));
        assert_eq!(queued(&session).unwrap()[0].1, IndexEdit::Stage);
        session.finish_index_all(None);
        session.index_all = None;
        session.accept_combined_status(CombinedRepositoryStatus {
            repository_present: true,
            head: None,
            rows: vec![
                row("both", true, true),
                row("staged", true, false),
                row("working", false, true),
            ],
        });
        session.act(RepositoryAction::IndexAll(IndexEdit::Unstage));
        assert_eq!(
            queued(&session),
            Some(vec![
                (path("both"), IndexEdit::Unstage),
                (path("staged"), IndexEdit::Unstage),
            ])
        );
    }

    #[test]
    fn index_all_accepts_a_press_on_the_inventory_reloaded_before_the_watch() {
        // run-ef5fc9c04aff6df8: after Stage All the inventory reloads and
        // enables Unstage All before the checkout watch reports again.
        use cate_protocol::repository_rpc::{ChangeArea, CombinedStatusRow, FileStatus};
        let epoch = EpochId::new("index-all-race").unwrap();
        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        };
        let mut session = RepositorySession {
            epoch: Some(epoch.clone()),
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: Some(checkout.clone()),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        session.act(RepositoryAction::CompareCombined);
        session.observe_worktree(WorktreeWatchResult::Unchanged {
            cursor: WorktreeWatchCursor {
                epoch,
                checkout,
                status: "1".repeat(64),
                content: "2".repeat(64),
            },
        });
        let path = FilePath::Utf8("notes.txt".into());
        let status = |staged: bool| CombinedRepositoryStatus {
            repository_present: true,
            head: None,
            rows: vec![CombinedStatusRow {
                index_path: path.clone(),
                staged: staged.then(|| FileStatus {
                    path: path.clone(),
                    previous_path: None,
                    area: ChangeArea::Staged,
                    kind: ChangeKind::Modified,
                }),
                working: (!staged).then(|| FileStatus {
                    path: path.clone(),
                    previous_path: None,
                    area: ChangeArea::Working,
                    kind: ChangeKind::Modified,
                }),
                net: None,
            }],
        };
        session.accept_combined_status(status(false));
        session.act(RepositoryAction::IndexAll(IndexEdit::Stage));
        assert!(session.index_all.take().is_some());
        session.finish_index_all(None);
        session.accept_combined_status(status(true));
        let available = |session: &RepositorySession| {
            matches!(session.screen(), RepositoryScreen::Open(snapshot)
                if snapshot.index_all_available(IndexEdit::Unstage))
        };
        assert!(available(&session), "the view enables Unstage All");
        session.act(RepositoryAction::IndexAll(IndexEdit::Unstage));
        assert_eq!(
            session.index_all.take().map(|requests| requests[0].edit),
            Some(IndexEdit::Unstage),
            "an enabled Unstage All press runs"
        );
        session.finish_index_all(None);
        session.accept_combined_status(status(true));
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository view");
        };
        Arc::make_mut(snapshot).ignore_whitespace = true;
        assert!(!available(&session), "a filtered inventory disables it");
        session.act(RepositoryAction::IndexAll(IndexEdit::Unstage));
        assert!(session.index_all.is_none());
    }

    #[test]
    fn combined_plans_bind_both_patches_and_retire_with_primary_or_linked_observations() {
        use cate_protocol::repository_rpc::{
            ChangeArea, CombinedStatusRow, DiffLineCounts, FileStatus,
        };
        for linked in [false, true] {
            let epoch = EpochId::new("combined").unwrap();
            let path = FilePath::Utf8("tracked.txt".into());
            let checkout = linked.then(|| WorktreeRepositorySelection {
                registration: FilePath::Utf8("linked".into()),
                observation: "a".repeat(64),
            });
            let mut session = RepositorySession {
                epoch: Some(epoch.clone()),
                screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                    checkout: checkout.clone(),
                    ..RepositorySnapshot::default()
                })),
                ..RepositorySession::default()
            };
            let observe = |session: &mut RepositorySession, content| {
                if let Some(checkout) = &checkout {
                    session.observe_worktree(WorktreeWatchResult::Unchanged {
                        cursor: WorktreeWatchCursor {
                            epoch: epoch.clone(),
                            checkout: checkout.clone(),
                            status: "one".into(),
                            content: format!("{content}"),
                        },
                    });
                } else {
                    session.observe_primary(RepositoryRevision {
                        epoch: epoch.clone(),
                        status: 1,
                        content,
                    });
                }
            };
            session.act(RepositoryAction::CompareCombined);
            observe(&mut session, 1);
            let row = |area| FileStatus {
                path: path.clone(),
                previous_path: None,
                area,
                kind: ChangeKind::Modified,
            };
            let status = |net| CombinedRepositoryStatus {
                repository_present: true,
                head: None,
                rows: vec![CombinedStatusRow {
                    index_path: path.clone(),
                    staged: Some(row(ChangeArea::Staged)),
                    working: Some(row(ChangeArea::Working)),
                    net: Some(net),
                }],
            };
            let zero = DiffLineCounts {
                additions: 0,
                deletions: 0,
            };
            session.accept_combined_status(status(zero));
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("combined view");
            };
            let row = Arc::clone(&snapshot.combined.as_ref().unwrap().rows[&path]);
            let request = row.request(checkout.clone());
            session.act(RepositoryAction::SelectCombined {
                key: path.clone(),
                checkout: checkout.clone(),
                row,
            });
            let side = |text: &str| DiffSide::Text { text: text.into() };
            let staged = FileDiff {
                old: side("head"),
                new: side("index"),
                hunks: None,
            };
            let working = FileDiff {
                old: side("index"),
                new: side("head"),
                hunks: None,
            };
            let result = CombinedFileDiff {
                staged: Some(staged.clone()),
                working: Some(working.clone()),
                net: Some(DiffLineCounts {
                    additions: 0,
                    deletions: 0,
                }),
            };
            session.accept_combined_diff(&request, result.clone());
            let stage = session.index_request_for(IndexEdit::Stage).unwrap();
            let unstage = session.index_request_for(IndexEdit::Unstage).unwrap();
            assert_eq!(stage.checkout, checkout);
            assert_eq!(stage.path, path);
            assert_eq!(unstage.checkout, checkout);
            assert_eq!(unstage.path, path);
            let stage_plan = IndexEditPlan {
                request: stage.clone(),
                observation: [1; 32],
                diff: working.clone(),
            };
            let unstage_plan = IndexEditPlan {
                request: unstage.clone(),
                observation: [2; 32],
                diff: staged.clone(),
            };
            session.accept_combined_plan(
                &stage,
                IndexEditPlan {
                    diff: staged,
                    ..stage_plan.clone()
                },
            );
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("combined view");
            };
            assert!(matches!(
                snapshot.combined.as_ref().unwrap().plan(IndexEdit::Stage),
                Some(RepositoryIndexEdit::Refused(_))
            ));
            session.set_combined_plan(IndexEdit::Stage, Some(RepositoryIndexEdit::Preparing));
            session.accept_combined_plan(&stage, stage_plan.clone());
            session.accept_combined_plan(&unstage, unstage_plan);
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("combined view");
            };
            let combined = snapshot.combined.as_ref().unwrap();
            assert_eq!(combined.net.as_ref().unwrap().additions, 0);
            assert_eq!(combined.inventory_net[&path], zero);
            let Some(RepositoryIndexEdit::Ready(plan)) = combined.plan(IndexEdit::Stage) else {
                panic!("stage plan");
            };
            let stale = Arc::clone(plan);
            assert!(matches!(
                combined.plan(IndexEdit::Unstage),
                Some(RepositoryIndexEdit::Ready(_))
            ));
            observe(&mut session, 2);
            session.act(RepositoryAction::ApplyIndexEdit(stale));
            assert!(!session.mutating_repository_file());
            session.accept_combined_diff(&request, result.clone());
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("combined view");
            };
            assert!(!snapshot.combined.as_ref().unwrap().diff_ready);
            assert!(snapshot.combined.as_ref().unwrap().inventory_net.is_empty());
            session.pending = false;
            session.fail("Combined inventory changed during capture.".into());
            session.act(RepositoryAction::CompareCombined);
            assert!(session.pending);
            assert_eq!(session.selected_path.as_ref(), Some(&path));
            let refreshed = DiffLineCounts {
                additions: 1,
                deletions: 0,
            };
            session.accept_combined_status(status(refreshed));
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("combined view");
            };
            assert_eq!(snapshot.selected.as_ref(), Some(&path));
            assert_eq!(
                snapshot.combined.as_ref().unwrap().inventory_net[&path],
                refreshed
            );
            session.accept_combined_diff(&request, result.clone());
            session.accept_combined_plan(&stage, stage_plan);
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("combined view");
            };
            let Some(RepositoryIndexEdit::Ready(plan)) =
                snapshot.combined.as_ref().unwrap().plan(IndexEdit::Stage)
            else {
                panic!("refreshed stage plan");
            };
            let raw_plan = Arc::clone(plan);
            session.act(RepositoryAction::SetIgnoreWhitespace(true));
            session.accept_combined_status(status(refreshed));
            session.accept_combined_diff(&request, result.clone());
            session.act(RepositoryAction::ApplyIndexEdit(raw_plan));
            assert!(!session.mutating_repository_file());
            assert!(session.index_request_for(IndexEdit::Stage).is_none());
            assert!(session.index_request_for(IndexEdit::Unstage).is_none());
            assert!(session.discard_state().is_none());

            session.act(RepositoryAction::SetIgnoreWhitespace(false));
            session.accept_combined_status(status(zero));
            session.accept_combined_diff(&request, result);
            assert_eq!(session.index_request_for(IndexEdit::Stage), Some(stage));
            assert_eq!(session.combined_preparing(), Some(IndexEdit::Stage));
        }
    }

    #[test]
    fn whitespace_inventory_retires_old_receipts_and_recovers_the_selected_path() {
        let (mut session, path, diff) = index_selection(Comparison::Working, None);
        let request = session.index_request().unwrap();
        session.accept_index_plan(
            &request,
            IndexEditPlan {
                request: request.clone(),
                observation: [1; 32],
                diff: diff.clone(),
            },
        );
        let Some(RepositoryIndexEdit::Ready(raw_plan)) = session.index_state().cloned() else {
            panic!("raw index action");
        };
        session.review.invalidate_working_comparison(false);
        let Some(RepositoryReviewRequest::Diff { id: old_diff, .. }) =
            session.review.take_request()
        else {
            panic!("in-flight raw diff");
        };

        session.act(RepositoryAction::SetIgnoreWhitespace(true));
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.ignore_whitespace && !snapshot.inventory_ready
            && snapshot.selected.is_none() && snapshot.diff.is_none()));
        assert!(!session.review.complete_diff(old_diff, diff.clone()));
        session.act(RepositoryAction::ApplyIndexEdit(Arc::clone(&raw_plan)));
        assert!(!session.mutating_repository_file());
        let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = session.review.take_request()
        else {
            panic!("filtered inventory request");
        };
        assert!(session.review.complete_changed_files(id, Vec::new()));
        session.publish();
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.ignore_whitespace && snapshot.inventory_ready && snapshot.files.is_empty()
            && snapshot.selected.is_none()));
        assert!(session.index_request().is_none());
        assert!(session.review.take_request().is_none());

        let revision = session.revision.as_ref().unwrap().clone();
        session.observe_primary(RepositoryRevision {
            content: revision.content + 1,
            ..revision
        });
        let Some(RepositoryReviewRequest::ChangedFiles {
            id: old_inventory, ..
        }) = session.review.take_request()
        else {
            panic!("a content-only revision must reload filtered inventory");
        };
        session.act(RepositoryAction::SetIgnoreWhitespace(false));
        assert!(
            !session
                .review
                .complete_changed_files(old_inventory, Vec::new())
        );
        let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) = session.review.take_request()
        else {
            panic!("restored raw inventory request");
        };
        assert!(session.review.complete_changed_files(
            id,
            vec![ChangedFile {
                path: path.clone(),
                kind: ChangeKind::Modified,
                previous_path: None,
            }],
        ));
        session.publish();
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if !snapshot.ignore_whitespace && snapshot.inventory_ready
            && snapshot.selected.as_ref() == Some(&path) && snapshot.diff.is_none()));
        let Some(RepositoryReviewRequest::Diff { id, request }) = session.review.take_request()
        else {
            panic!("fresh raw diff for recovered selection");
        };
        assert_eq!(request.path, path);
        assert!(session.review.complete_diff(id, diff));
        session.publish();
        session.queue_index_edit();
        assert!(matches!(
            session.index_state(),
            Some(RepositoryIndexEdit::Preparing)
        ));
        session.act(RepositoryAction::ApplyIndexEdit(raw_plan));
        assert!(!session.mutating_repository_file());
    }

    #[test]
    fn index_edit_applies_only_the_exact_prepared_view_action() {
        let (mut session, path, diff) = index_selection(Comparison::Working, None);
        let request = session.index_request().unwrap();
        assert_eq!(request.path, path);
        assert_eq!(request.edit, IndexEdit::Stage);
        let plan = IndexEditPlan {
            request: request.clone(),
            observation: [1; 32],
            diff,
        };
        session.accept_index_plan(&request, plan.clone());
        let Some(RepositoryIndexEdit::Ready(old_action)) = session.index_state().cloned() else {
            panic!("prepared index action");
        };
        session.act(RepositoryAction::Select(path.clone()));
        session.act(RepositoryAction::Select(path));
        session.accept_index_plan(&request, plan);
        session.act(RepositoryAction::ApplyIndexEdit(old_action));
        assert!(!session.mutating_repository_file());

        let Some(RepositoryIndexEdit::Ready(action)) = session.index_state().cloned() else {
            panic!("new prepared index action");
        };
        session.act(RepositoryAction::ApplyIndexEdit(action.clone()));
        assert!(session.mutating_repository_file());
        assert!(matches!(
            session.index_state(),
            Some(RepositoryIndexEdit::Applying)
        ));
        let queued = session.index_apply.take().unwrap();
        assert!(Arc::ptr_eq(&queued, &action));
        session.act(RepositoryAction::ApplyIndexEdit(action));
        assert!(!session.mutating_repository_file());
    }

    #[test]
    fn index_edit_requires_matching_diff_and_retires_on_observed_change() {
        let (mut session, path, diff) = index_selection(Comparison::Staged, None);
        let request = session.index_request().unwrap();
        assert_eq!(request.edit, IndexEdit::Unstage);
        let mut plan = IndexEditPlan {
            request: request.clone(),
            observation: [2; 32],
            diff: diff.clone(),
        };
        plan.diff.new = DiffSide::Missing;
        session.accept_index_plan(&request, plan);
        assert!(matches!(
            session.index_state(),
            Some(RepositoryIndexEdit::Refused(_))
        ));
        assert!(session.review.diff(&path).is_none());
        session.act(RepositoryAction::RetryIndexEdit);
        assert!(!session.mutating_repository_file());

        let (mut session, _, _) = index_selection(Comparison::Staged, None);
        session.accept_index_plan(
            &request,
            IndexEditPlan {
                request: request.clone(),
                observation: [3; 32],
                diff,
            },
        );
        let Some(RepositoryIndexEdit::Ready(action)) = session.index_state().cloned() else {
            panic!("prepared staged action");
        };
        session.observe_primary(RepositoryRevision {
            epoch: session.epoch.clone().unwrap(),
            status: 1,
            content: 2,
        });
        session.act(RepositoryAction::ApplyIndexEdit(action));
        assert!(session.index_state().is_none());
        assert!(!session.mutating_repository_file());
    }

    #[test]
    fn index_edit_requires_the_selected_worktree_observation() {
        let (mut session, _, diff) = index_selection(Comparison::Working, None);
        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("topic".into()),
            observation: "a".repeat(64),
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("open review");
        };
        let snapshot = Arc::make_mut(snapshot);
        snapshot.checkout = Some(checkout.clone());
        snapshot.index_edit = None;
        session.queue_index_edit();
        assert!(
            session.index_state().is_none(),
            "primary revision cannot authorize linked checkout"
        );

        session.worktree_cursor = Some(WorktreeWatchCursor {
            epoch: session.epoch.clone().unwrap(),
            checkout: checkout.clone(),
            status: "1".repeat(64),
            content: "2".repeat(64),
        });
        session.queue_index_edit();
        let request = session.index_request().unwrap();
        assert_eq!(request.checkout.as_ref(), Some(&checkout));
        session.accept_index_plan(
            &request,
            IndexEditPlan {
                request: request.clone(),
                observation: [4; 32],
                diff,
            },
        );
        let Some(RepositoryIndexEdit::Ready(action)) = session.index_state().cloned() else {
            panic!("prepared linked action");
        };

        session.act(RepositoryAction::ReviewPrimary);
        session.act(RepositoryAction::ApplyIndexEdit(action));
        assert!(!session.mutating_repository_file());
        assert!(session.index_state().is_none());
    }

    #[test]
    fn index_edit_uses_the_rename_pair_in_both_comparisons() {
        for (comparison, edit) in [
            (Comparison::Working, IndexEdit::Stage),
            (Comparison::Staged, IndexEdit::Unstage),
        ] {
            let previous_path = FilePath::Utf8("previous.txt".into());
            let (mut session, path, diff) =
                index_selection(comparison.clone(), Some(previous_path.clone()));
            let request = session.index_request().unwrap();
            assert_eq!(request.path, path);
            assert_eq!(request.previous_path.as_ref(), Some(&previous_path));
            assert_eq!(request.edit, edit);
            let plan = IndexEditPlan {
                request: request.clone(),
                observation: [5; 32],
                diff,
            };
            session.accept_index_plan(&request, plan.clone());
            let Some(RepositoryIndexEdit::Ready(ready)) = session.index_state().cloned() else {
                panic!("prepared rename action");
            };
            session.act(RepositoryAction::ApplyIndexEdit(ready));
            assert!(session.mutating_repository_file());

            let (mut session, _, _) = index_selection(comparison, Some(previous_path));
            let mut reversed = plan;
            let source = reversed.request.previous_path.take().unwrap();
            let destination = std::mem::replace(&mut reversed.request.path, source);
            reversed.request.previous_path = Some(destination);
            session.accept_index_plan(&request, reversed);
            assert!(matches!(
                session.index_state(),
                Some(RepositoryIndexEdit::Refused(_))
            ));
        }
    }

    #[test]
    fn worktree_review_accepts_only_the_current_owned_row_and_retires_old_results() {
        let epoch = EpochId::new("scoped-review-fixture").unwrap();
        let mut session = RepositorySession {
            epoch: Some(epoch.clone()),
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        session.act(RepositoryAction::Worktrees);
        let linked = LinkedWorktree {
            registration: FilePath::Utf8("topic".into()),
            locked: false,
            observation: Some("b".repeat(64)),
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8("/private/topic".into()),
            },
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("open review")
        };
        let Some(RepositorySources::Worktrees(worktrees)) = &mut Arc::make_mut(snapshot).sources
        else {
            panic!("worktree inventory")
        };
        worktrees.busy = false;
        worktrees.inventory = Some(Arc::new(WorktreeInventory {
            repository_present: true,
            linked: vec![linked.clone()],
            records: vec![WorktreeRecord::Adopted {
                registration: linked.registration.clone(),
            }],
            archives: vec![],
        }));
        let stale = LinkedWorktree {
            observation: Some("a".repeat(64)),
            ..linked.clone()
        };
        session.act(RepositoryAction::ReviewWorktree(Box::new(stale)));
        assert!(session.checkout().is_none());
        session.act(RepositoryAction::ReviewWorktree(Box::new(linked)));
        let checkout = session.checkout().unwrap().clone();
        let cursor = WorktreeWatchCursor {
            epoch,
            checkout: checkout.clone(),
            status: "1".repeat(64),
            content: "2".repeat(64),
        };
        let status = cate_protocol::repository_rpc::RepositoryStatus {
            repository_present: true,
            head: None,
            changes: vec![],
        };
        session.observe_worktree(WorktreeWatchResult::Changed {
            cursor: cursor.clone(),
            status: status.clone(),
        });
        assert_eq!(session.worktree_cursor.as_ref(), Some(&cursor));
        session.act(RepositoryAction::Compare(Comparison::Staged));
        assert_eq!(session.checkout(), Some(&checkout));
        let Some(RepositoryReviewRequest::ChangedFiles { id, comparison }) =
            session.review.take_request()
        else {
            panic!("scoped inventory request")
        };
        assert_eq!(comparison, Comparison::Staged);
        session.act(RepositoryAction::ReviewPrimary);
        assert!(session.checkout().is_none());
        assert!(!session.review.complete_changed_files(id, Vec::new()));
        session.observe_worktree(WorktreeWatchResult::Changed { cursor, status });
        assert!(session.worktree_cursor.is_none());
    }

    #[test]
    fn worktree_adoption_is_bound_to_a_ready_unrecorded_checkout() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        session.act(RepositoryAction::Worktrees);
        assert!(matches!(
            session.worktree_request,
            Some(WorktreeRequest::List(None))
        ));
        let linked = LinkedWorktree {
            registration: FilePath::Utf8("external".into()),
            locked: false,
            observation: Some("fixture-observation".into()),
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8("/fixture/external".into()),
            },
        };
        let missing = LinkedWorktree {
            registration: FilePath::Utf8("missing".into()),
            locked: true,
            observation: None,
            checkout: LinkedCheckout::Missing {
                path: FilePath::Utf8("/fixture/missing".into()),
            },
        };
        let stale = LinkedWorktree {
            registration: FilePath::Utf8("stale".into()),
            ..linked.clone()
        };
        let unobserved = LinkedWorktree {
            registration: FilePath::Utf8("unobserved".into()),
            observation: None,
            ..linked.clone()
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            inventory: Some(Arc::new(WorktreeInventory {
                repository_present: true,
                linked: vec![
                    linked.clone(),
                    missing.clone(),
                    stale.clone(),
                    unobserved.clone(),
                ],
                records: vec![WorktreeRecord::Stale {
                    registration: stale.registration.clone(),
                }],
                archives: vec![],
            })),
            ..WorktreeView::default()
        }));
        session.worktree_request = None;
        let changed = LinkedWorktree {
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8("/fixture/replaced".into()),
            },
            ..linked.clone()
        };
        for target in [missing, stale, changed, unobserved] {
            session.act(RepositoryAction::AdoptWorktree(Box::new(target)));
            assert!(session.worktree_request.is_none());
        }
        session.act(RepositoryAction::AdoptWorktree(Box::new(linked.clone())));
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::ValidateAdoption(target)) if **target == linked));
        assert!(!session.mutating_worktree());

        session.request_worktrees(
            WorktreeRequest::Adopt(Box::new(linked)),
            "Adopting worktree…",
        );
        session.act(RepositoryAction::Compare(Comparison::Staged));
        assert!(session.mutating_worktree());
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.comparison == Comparison::Working));
    }

    #[test]
    fn worktree_merge_binds_both_branches_to_the_current_confirmation() {
        assert_worktree_integration_confirmation(WorktreeIntegrationDirection::IntoPrimary);
    }

    #[test]
    fn worktree_update_binds_both_branches_to_the_current_confirmation() {
        assert_worktree_integration_confirmation(WorktreeIntegrationDirection::FromPrimary);
        let registration = FilePath::Utf8("worker-topic".into());
        assert_eq!(
            worktree_update_notice(&registration, UpdateWorktreeOutcome::Updated),
            "Updated worker-topic from the primary checkout."
        );
        assert_eq!(
            worktree_update_notice(&registration, UpdateWorktreeOutcome::Conflicts),
            "Merge conflicts are in worker-topic. Open its terminal to resolve or abort the merge."
        );
    }

    fn assert_worktree_integration_confirmation(direction: WorktreeIntegrationDirection) {
        let registration = FilePath::Utf8("linked".into());
        let selection = WorktreeRepositorySelection {
            registration: registration.clone(),
            observation: "a".repeat(64),
        };
        let linked = LinkedWorktree {
            registration: registration.clone(),
            locked: false,
            observation: Some(selection.observation.clone()),
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8("/fixture/linked".into()),
            },
        };
        let unadopted = LinkedWorktree {
            registration: FilePath::Utf8("unadopted".into()),
            ..linked.clone()
        };
        let rows = Arc::new(WorktreeInventory {
            repository_present: true,
            linked: vec![linked.clone(), unadopted.clone()],
            records: vec![WorktreeRecord::Adopted { registration }],
            archives: vec![],
        });
        let source_name = FilePath::Utf8("refs/heads/topic".into());
        let destination_name = FilePath::Utf8("refs/heads/main".into());
        let source_branch = Branch {
            name: source_name,
            commit: "b".repeat(40),
            remote: false,
        };
        let destination_branch = Branch {
            name: destination_name,
            commit: "c".repeat(40),
            remote: false,
        };
        let inventory = |branch: &Branch| BranchInventory {
            repository_present: true,
            current: Some(branch.name.clone()),
            head: Some(branch.commit.clone()),
            branches: vec![branch.clone()],
        };
        let source = inventory(&source_branch);
        let primary = inventory(&destination_branch);
        let request =
            worktree_integration_request(selection.clone(), &source, &primary, direction).unwrap();
        match (&request, direction) {
            (WorktreeIntegration::Merge(request), WorktreeIntegrationDirection::IntoPrimary) => {
                assert_eq!(request.source_checkout, selection);
                assert_eq!(request.source, source_branch);
                assert_eq!(request.destination, destination_branch);
            }
            (WorktreeIntegration::Update(request), WorktreeIntegrationDirection::FromPrimary) => {
                assert_eq!(request.checkout, selection);
                assert_eq!(request.primary, destination_branch);
                assert_eq!(request.linked, source_branch);
            }
            _ => panic!("unexpected worktree operation"),
        }
        let detached = BranchInventory {
            current: None,
            ..source
        };
        assert!(
            worktree_integration_request(selection.clone(), &detached, &primary, direction)
                .is_err()
        );

        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                sources: Some(RepositorySources::Worktrees(WorktreeView {
                    inventory: Some(Arc::clone(&rows)),
                    ..WorktreeView::default()
                })),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        let prepare = |inventory, target| RepositoryAction::PrepareWorktreeIntegration {
            inventory,
            target: Box::new(target),
            direction,
        };
        session.act(prepare(Arc::clone(&rows), unadopted));
        session.act(prepare(Arc::new((*rows).clone()), linked.clone()));
        assert!(session.worktree_request.is_none());
        session.act(prepare(Arc::clone(&rows), linked.clone()));
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::CaptureIntegration(current, observed_direction))
                if *current == selection && *observed_direction == direction));
        session.finish_worktree_integration_capture(Ok(request.clone()));
        let confirmation = |session: &RepositorySession| {
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("expected a worktree view");
            };
            let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources else {
                panic!("expected a worktree view");
            };
            Arc::clone(
                worktrees
                    .integration_target
                    .as_ref()
                    .expect("expected a worktree confirmation"),
            )
        };
        let first = confirmation(&session);
        session.act(RepositoryAction::ConfirmWorktreeIntegration(Arc::new(
            request.clone(),
        )));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::CancelWorktreeIntegration(Arc::clone(
            &first,
        )));
        session.act(prepare(rows, linked));
        session.finish_worktree_integration_capture(Ok(request));
        let refreshed = confirmation(&session);
        session.act(RepositoryAction::ConfirmWorktreeIntegration(first));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::ConfirmWorktreeIntegration(Arc::clone(
            &refreshed,
        )));
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::Integrate(current)) if Arc::ptr_eq(current, &refreshed)));
        assert!(session.mutating_worktree());
    }

    #[test]
    fn worktree_removal_requires_confirmation_of_the_observed_managed_checkout() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let managed = LinkedWorktree {
            registration: FilePath::Utf8("managed".into()),
            locked: true,
            checkout: LinkedCheckout::Ready {
                path: FilePath::Utf8("/fixture/managed".into()),
            },
            observation: Some("observed-managed".into()),
        };
        let adopted = LinkedWorktree {
            registration: FilePath::Utf8("adopted".into()),
            ..managed.clone()
        };
        let unlocked = LinkedWorktree {
            registration: FilePath::Utf8("unlocked".into()),
            locked: false,
            ..managed.clone()
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            inventory: Some(Arc::new(WorktreeInventory {
                repository_present: true,
                linked: vec![managed.clone(), adopted.clone(), unlocked.clone()],
                records: vec![
                    WorktreeRecord::Managed {
                        registration: managed.registration.clone(),
                    },
                    WorktreeRecord::Managed {
                        registration: unlocked.registration.clone(),
                    },
                    WorktreeRecord::Adopted {
                        registration: adopted.registration.clone(),
                    },
                ],
                archives: vec![],
            })),
            ..WorktreeView::default()
        }));
        for nonremovable in [adopted, unlocked] {
            session.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
                nonremovable,
            )));
            assert!(matches!(session.screen(),
                RepositoryScreen::Open(snapshot) if
                    matches!(&snapshot.sources, Some(RepositorySources::Worktrees(view))
                        if view.removal_target.is_none())));
        }
        session.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            managed.clone(),
        )));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
            managed.clone(),
        )));
        session.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            LinkedWorktree {
                observation: Some("different-observation".into()),
                ..managed.clone()
            },
        )));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::CancelWorktreeRemoval);
        session.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            managed.clone(),
        )));
        assert!(session.worktree_request.is_none());

        session.act(RepositoryAction::PrepareWorktreeRemoval(Box::new(
            managed.clone(),
        )));
        session.act(RepositoryAction::ConfirmWorktreeRemoval(Box::new(
            managed.clone(),
        )));
        assert!(session.mutating_worktree());
        assert!(
            matches!(&session.worktree_request, Some(WorktreeRequest::Remove(request))
            if request.registration == managed.registration
                && Some(&request.observation) == managed.observation.as_ref())
        );
    }

    #[test]
    fn worktree_restore_requires_confirmation_of_the_observed_recoverable_archive() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let archive = WorktreeArchive {
            registration: FilePath::Utf8("managed".into()),
            state: WorktreeArchiveState::Recoverable,
            observation: Some("observed-archive".into()),
        };
        let blocked = WorktreeArchive {
            registration: FilePath::Utf8("blocked".into()),
            state: WorktreeArchiveState::RestoreBlocked,
            observation: None,
        };
        let unverified = WorktreeArchive {
            registration: FilePath::Utf8("unverified".into()),
            observation: None,
            ..archive.clone()
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            inventory: Some(Arc::new(WorktreeInventory {
                repository_present: true,
                linked: vec![],
                records: vec![],
                archives: vec![archive.clone(), blocked.clone(), unverified.clone()],
            })),
            ..WorktreeView::default()
        }));
        for target in [blocked, unverified] {
            session.act(RepositoryAction::PrepareWorktreeRestore(Box::new(target)));
            assert!(matches!(session.screen(),
                RepositoryScreen::Open(snapshot) if
                    matches!(&snapshot.sources, Some(RepositorySources::Worktrees(view))
                        if view.restore_target.is_none())));
        }
        session.act(RepositoryAction::ConfirmWorktreeRestore(Box::new(
            archive.clone(),
        )));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::PrepareWorktreeRestore(Box::new(
            archive.clone(),
        )));
        session.act(RepositoryAction::ConfirmWorktreeRestore(Box::new(
            WorktreeArchive {
                observation: Some("older-observation".into()),
                ..archive.clone()
            },
        )));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::CancelWorktreeRestore);
        session.act(RepositoryAction::ConfirmWorktreeRestore(Box::new(
            archive.clone(),
        )));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::PrepareWorktreeRestore(Box::new(
            archive.clone(),
        )));
        session.act(RepositoryAction::ConfirmWorktreeRestore(Box::new(
            archive.clone(),
        )));
        assert!(session.mutating_worktree());
        assert!(
            matches!(&session.worktree_request, Some(WorktreeRequest::Restore(request))
            if request.registration == archive.registration
                && Some(&request.observation) == archive.observation.as_ref())
        );
    }

    #[test]
    fn worktree_archive_verification_requires_the_receipt_in_the_refreshed_inventory() {
        let verified = WorktreeArchive {
            registration: FilePath::Utf8("managed".into()),
            state: WorktreeArchiveState::Recoverable,
            observation: Some("verified-archive".into()),
        };
        let mut inventory = WorktreeInventory {
            repository_present: true,
            linked: vec![],
            records: vec![],
            archives: vec![verified.clone()],
        };
        assert_eq!(
            verification_refresh_status(&verified, Some(&inventory)),
            "Worktree archive verified."
        );
        let changed = "The verified archive changed. Review the refreshed list.";
        inventory.archives[0].observation = Some("replacement-archive".into());
        assert_eq!(
            verification_refresh_status(&verified, Some(&inventory)),
            changed
        );
        inventory.archives[0] = WorktreeArchive {
            state: WorktreeArchiveState::RestoreBlocked,
            observation: None,
            ..verified.clone()
        };
        assert_eq!(
            verification_refresh_status(&verified, Some(&inventory)),
            changed
        );
        inventory.archives.clear();
        assert_eq!(
            verification_refresh_status(&verified, Some(&inventory)),
            changed
        );
        assert_eq!(
            verification_refresh_status(&verified, None),
            "Could not confirm the verified archive in the current worktree list."
        );
    }

    #[test]
    fn worktree_removal_reports_success_only_for_the_matching_recoverable_archive() {
        let request = RemoveWorktreeRequest {
            registration: FilePath::Utf8("managed".into()),
            observation: "observed-managed".into(),
        };
        let mut receipt = WorktreeArchive {
            registration: request.registration.clone(),
            state: WorktreeArchiveState::Recoverable,
            observation: None,
        };
        assert_eq!(archive_status(&request, &receipt), "Worktree archived.");
        receipt.registration = FilePath::Utf8("different".into());
        assert_eq!(
            archive_status(&request, &receipt),
            "The runtime reported a different worktree. Review the refreshed list."
        );
        receipt.registration = request.registration.clone();
        for state in [
            WorktreeArchiveState::Pending,
            WorktreeArchiveState::RestoreBlocked,
            WorktreeArchiveState::Unverified,
        ] {
            receipt.state = state;
            assert_eq!(
                archive_status(&request, &receipt),
                "The runtime did not confirm a recoverable archive. Review the refreshed list."
            );
        }
    }

    #[test]
    fn worktree_creation_and_retry_use_the_same_captured_commit() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let head = "a".repeat(40);
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            captured_head: Some(head.clone()),
            ..WorktreeView::default()
        }));
        let request = CreateWorktreeRequest {
            name: "fixture-branch".into(),
            commit: head,
        };
        session.act(RepositoryAction::CreateWorktree(CreateWorktreeRequest {
            commit: "b".repeat(40),
            ..request.clone()
        }));
        session.act(RepositoryAction::CreateWorktree(CreateWorktreeRequest {
            name: "../external".into(),
            ..request.clone()
        }));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::CreateWorktree(request.clone()));
        assert!(session.mutating_worktree());
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::Create(queued)) if queued == &request));

        session.close();
        session.screen = RepositoryScreen::Closed;
        session.open();
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            create_retry: session.create_intent.clone(),
            ..WorktreeView::default()
        }));
        session.act(RepositoryAction::RetryWorktreeCreation);
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::Create(queued)) if queued == &request));
    }

    #[test]
    fn pull_request_checkout_requires_inspection_and_retries_the_exact_head() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open")
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            inventory: Some(Arc::new(WorktreeInventory {
                repository_present: true,
                linked: vec![],
                records: vec![],
                archives: vec![],
            })),
            ..WorktreeView::default()
        }));
        let selected = InspectPullRequestRequest {
            repository: "owner/repo".into(),
            number: 42,
        };
        let request = pull_request_intent(
            &selected,
            cate_protocol::repository_rpc::PullRequestHead {
                repository: selected.repository.clone(),
                number: selected.number,
                head: "a".repeat(40),
            },
        )
        .unwrap();
        session.act(RepositoryAction::CheckoutPullRequest(request.clone()));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::PreparePullRequestCheckout);
        session.act(RepositoryAction::InspectPullRequest(selected.clone()));
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::InspectPullRequest(queued)) if queued == &selected));
        session.worktree_request = None;
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open")
        };
        let Some(RepositorySources::Worktrees(worktrees)) = &mut Arc::make_mut(snapshot).sources
        else {
            panic!("worktrees should be open")
        };
        worktrees.busy = false;
        worktrees.pull_request = Some(PullRequestForm::Review(Box::new(request.clone())));
        session.act(RepositoryAction::CheckoutPullRequest(
            CheckoutPullRequestRequest {
                expected_head: "b".repeat(40),
                ..request.clone()
            },
        ));
        assert!(session.worktree_request.is_none());
        session.act(RepositoryAction::CheckoutPullRequest(request.clone()));
        assert!(session.mutating_worktree());
        assert_eq!(session.pull_request_intent.as_ref(), Some(&request));
        session.close();
        session.screen = RepositoryScreen::Closed;
        session.open();
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open")
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
            pull_request: Some(PullRequestForm::Retry(Box::new(request.clone()))),
            ..WorktreeView::default()
        }));
        session.act(RepositoryAction::CheckoutPullRequest(request.clone()));
        assert!(matches!(&session.worktree_request,
            Some(WorktreeRequest::CheckoutPullRequest(queued)) if queued == &request));
    }

    #[test]
    fn create_branch_binds_the_current_inventory_checkout_and_head() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        session.select_checkout(checkout.clone());
        let head = "b".repeat(40);
        let current = FilePath::Utf8("refs/heads/main".into());
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(current.clone()),
            head: Some(head.clone()),
            branches: vec![Branch {
                name: current.clone(),
                commit: head.clone(),
                remote: false,
            }],
        });
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Branches(Arc::clone(&inventory)));

        for action in [
            RepositoryAction::CreateBranch {
                checkout: None,
                inventory: Arc::clone(&inventory),
                name: "topic".into(),
            },
            RepositoryAction::CreateBranch {
                checkout: checkout.clone(),
                inventory: Arc::new((*inventory).clone()),
                name: "topic".into(),
            },
            RepositoryAction::CreateBranch {
                checkout: checkout.clone(),
                inventory: Arc::clone(&inventory),
                name: "..".into(),
            },
        ] {
            session.act(action);
            assert!(session.branch_mutation.is_none());
        }

        let action = |name: &str| RepositoryAction::CreateBranch {
            checkout: checkout.clone(),
            inventory: Arc::clone(&inventory),
            name: name.into(),
        };
        session.act(RepositoryAction::Branches);
        session.act(action("topic"));
        assert!(session.branch_mutation.is_none());
        session.source_request = None;

        session.act(action("topic"));
        session.act(action("another-topic"));
        assert_eq!(
            session.branch_mutation.as_ref(),
            Some(&BranchMutation::Create(CreateBranchRequest {
                checkout: checkout.clone(),
                name: "topic".into(),
                start: Some(head.clone()),
                expected_head: Some(head),
                expected_branch: Some(current),
            }))
        );
        assert!(session.mutating_repository_file());
        assert!(
            matches!(session.screen(), RepositoryScreen::Open(snapshot) if snapshot.branch_mutating)
        );
        session.close();
        assert!(!session.mutating_repository_file());
    }

    #[test]
    fn create_branch_binds_the_symbolic_ref_before_the_first_commit() {
        let current = FilePath::Utf8("refs/heads/main".into());
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(current.clone()),
            head: None,
            branches: vec![],
        });
        let snapshot = RepositorySnapshot {
            sources: Some(RepositorySources::Branches(inventory.clone())),
            ..RepositorySnapshot::default()
        };
        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(snapshot)),
            ..RepositorySession::default()
        };
        session.act(RepositoryAction::CreateBranch {
            checkout: None,
            inventory,
            name: "first-branch".into(),
        });
        let Some(BranchMutation::Create(request)) = &session.branch_mutation else {
            panic!("create branch should be queued");
        };
        assert!(request.valid());
        assert_eq!(request.start, None);
        assert_eq!(request.expected_head, None);
        assert_eq!(request.expected_branch.as_ref(), Some(&current));
    }

    #[test]
    fn switch_branch_binds_the_displayed_row_checkout_and_head() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let active = Branch {
            name: FilePath::Utf8("refs/heads/main".into()),
            commit: "b".repeat(40),
            remote: false,
        };
        let local = Branch {
            name: FilePath::Utf8("refs/heads/topic".into()),
            commit: "c".repeat(40),
            remote: false,
        };
        let remote = Branch {
            name: FilePath::Utf8("refs/remotes/origin/review".into()),
            commit: "d".repeat(40),
            remote: true,
        };
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(active.name.clone()),
            head: Some(active.commit.clone()),
            branches: vec![active.clone(), local.clone(), remote.clone()],
        });
        let snapshot = RepositorySnapshot {
            checkout: checkout.clone(),
            sources: Some(RepositorySources::Branches(Arc::clone(&inventory))),
            ..RepositorySnapshot::default()
        };
        let action = |checkout, inventory, target| RepositoryAction::SwitchBranch {
            checkout,
            inventory,
            target,
        };
        for target in [local, remote] {
            let mut session = RepositorySession {
                screen: RepositoryScreen::Open(Arc::new(snapshot.clone())),
                ..RepositorySession::default()
            };
            for denied in [
                action(None, Arc::clone(&inventory), target.clone()),
                action(
                    checkout.clone(),
                    Arc::new((*inventory).clone()),
                    target.clone(),
                ),
                action(checkout.clone(), Arc::clone(&inventory), active.clone()),
                action(
                    checkout.clone(),
                    Arc::clone(&inventory),
                    Branch {
                        commit: "e".repeat(40),
                        ..target.clone()
                    },
                ),
            ] {
                session.act(denied);
                assert!(session.branch_mutation.is_none());
            }
            session.act(RepositoryAction::Branches);
            session.act(action(
                checkout.clone(),
                Arc::clone(&inventory),
                target.clone(),
            ));
            assert!(session.branch_mutation.is_none());
            session.source_request = None;
            session.act(action(
                checkout.clone(),
                Arc::clone(&inventory),
                target.clone(),
            ));
            assert_eq!(
                session.branch_mutation.as_ref(),
                Some(&BranchMutation::Switch(SwitchBranchRequest {
                    checkout: checkout.clone(),
                    target,
                    expected_head: Some(active.commit.clone()),
                    expected_branch: Some(active.name.clone()),
                }))
            );
            assert!(session.mutating_repository_file());
        }
    }

    #[test]
    fn delete_branch_requires_confirmation_from_the_displayed_inventory() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let active = Branch {
            name: FilePath::Utf8("refs/heads/main".into()),
            commit: "b".repeat(40),
            remote: false,
        };
        let target = Branch {
            name: FilePath::Utf8("refs/heads/merged".into()),
            commit: "c".repeat(40),
            remote: false,
        };
        let remote = Branch {
            name: FilePath::Utf8("refs/remotes/origin/merged".into()),
            commit: target.commit.clone(),
            remote: true,
        };
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(active.name.clone()),
            head: Some(active.commit.clone()),
            branches: vec![active.clone(), target.clone(), remote.clone()],
        });
        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: checkout.clone(),
                sources: Some(RepositorySources::Branches(Arc::clone(&inventory))),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        let prepare = |checkout, inventory, target| RepositoryAction::PrepareBranchDeletion {
            checkout,
            inventory,
            target,
        };
        let confirmation = |session: &RepositorySession| {
            let RepositoryScreen::Open(snapshot) = &session.screen else {
                panic!("expected open repository");
            };
            snapshot.branch_deletion.clone()
        };
        for action in [
            prepare(None, Arc::clone(&inventory), target.clone()),
            prepare(
                checkout.clone(),
                Arc::new((*inventory).clone()),
                target.clone(),
            ),
            prepare(checkout.clone(), Arc::clone(&inventory), active.clone()),
            prepare(checkout.clone(), Arc::clone(&inventory), remote),
            prepare(
                checkout.clone(),
                Arc::clone(&inventory),
                Branch {
                    commit: "d".repeat(40),
                    ..target.clone()
                },
            ),
        ] {
            session.act(action);
            assert!(confirmation(&session).is_none());
        }

        let request_confirmation =
            || prepare(checkout.clone(), Arc::clone(&inventory), target.clone());
        session.act(request_confirmation());
        let cancelled = confirmation(&session).expect("displayed delete confirmation");
        assert!(session.branch_mutation.is_none());
        session.act(RepositoryAction::CancelBranchDeletion(Arc::clone(
            &cancelled,
        )));
        session.act(request_confirmation());
        let retired = confirmation(&session).expect("reopened delete confirmation");
        session.act(RepositoryAction::ConfirmBranchDeletion(cancelled));
        assert!(session.branch_mutation.is_none());
        session.act(RepositoryAction::Branches);
        assert!(confirmation(&session).is_none());
        session.act(RepositoryAction::ConfirmBranchDeletion(retired));
        assert!(session.branch_mutation.is_none());

        session.source_request = None;
        session.act(request_confirmation());
        let confirmed = confirmation(&session).expect("fresh delete confirmation");
        session.act(RepositoryAction::ConfirmBranchDeletion(confirmed));
        assert_eq!(
            session.branch_mutation.as_ref(),
            Some(&BranchMutation::Delete(DeleteBranchRequest {
                checkout,
                target,
                expected_head: Some(active.commit),
                expected_branch: Some(active.name),
            }))
        );
        assert!(confirmation(&session).is_none());
        assert!(session.mutating_repository_file());
    }

    #[test]
    fn cleanup_branches_confirms_only_displayed_noncurrent_local_targets() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let active = Branch {
            name: FilePath::Utf8("refs/heads/main".into()),
            commit: "b".repeat(40),
            remote: false,
        };
        let local = Branch {
            name: FilePath::Utf8("refs/heads/merged".into()),
            commit: "c".repeat(40),
            remote: false,
        };
        let other = Branch {
            name: FilePath::Utf8("refs/heads/work-in-progress".into()),
            commit: "d".repeat(40),
            remote: false,
        };
        let remote = Branch {
            name: FilePath::Utf8("refs/remotes/origin/main".into()),
            commit: active.commit.clone(),
            remote: true,
        };
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(active.name.clone()),
            head: Some(active.commit.clone()),
            branches: vec![active.clone(), local.clone(), other.clone(), remote],
        });
        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: checkout.clone(),
                sources: Some(RepositorySources::Branches(Arc::clone(&inventory))),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        let confirmation = |session: &RepositorySession| {
            let RepositoryScreen::Open(snapshot) = &session.screen else {
                panic!("expected open repository");
            };
            snapshot.branch_cleanup.clone()
        };
        let prepare = || RepositoryAction::PrepareBranchCleanup {
            checkout: checkout.clone(),
            inventory: Arc::clone(&inventory),
        };
        session.act(RepositoryAction::PrepareBranchCleanup {
            checkout: None,
            inventory: Arc::clone(&inventory),
        });
        session.act(RepositoryAction::PrepareBranchCleanup {
            checkout: checkout.clone(),
            inventory: Arc::new((*inventory).clone()),
        });
        assert!(confirmation(&session).is_none());
        session.act(prepare());
        let cancelled = confirmation(&session).expect("displayed cleanup confirmation");
        assert_eq!(
            cancelled.request.targets,
            vec![local.clone(), other.clone()]
        );
        assert!(session.branch_mutation.is_none());
        session.act(RepositoryAction::CancelBranchCleanup(Arc::clone(
            &cancelled,
        )));
        session.act(prepare());
        let retired = confirmation(&session).expect("reopened cleanup confirmation");
        session.act(RepositoryAction::ConfirmBranchCleanup(cancelled));
        assert!(session.branch_mutation.is_none());
        session.act(RepositoryAction::Branches);
        session.act(RepositoryAction::ConfirmBranchCleanup(retired));
        assert!(confirmation(&session).is_none());
        assert!(session.branch_mutation.is_none());

        session.source_request = None;
        session.act(prepare());
        let confirmed = confirmation(&session).expect("fresh cleanup confirmation");
        session.act(RepositoryAction::ConfirmBranchCleanup(confirmed));
        assert_eq!(
            session.branch_mutation.as_ref(),
            Some(&BranchMutation::Cleanup(CleanupBranchesRequest {
                checkout,
                targets: vec![local, other],
                expected_head: Some(active.commit),
                expected_branch: Some(active.name),
            }))
        );
        assert!(confirmation(&session).is_none());
        assert!(session.mutating_repository_file());
    }

    #[test]
    fn fetch_queues_origin_for_the_displayed_branch_inventory() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(FilePath::Utf8("refs/heads/linked".into())),
            head: Some("b".repeat(40)),
            branches: vec![],
        });
        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: checkout.clone(),
                comparison: Comparison::Staged,
                sources: Some(RepositorySources::Branches(Arc::clone(&inventory))),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        let action = || RepositoryAction::FetchRemote {
            checkout: checkout.clone(),
            inventory: Arc::clone(&inventory),
        };
        session.act(RepositoryAction::FetchRemote {
            checkout: None,
            inventory: Arc::clone(&inventory),
        });
        session.act(RepositoryAction::FetchRemote {
            checkout: checkout.clone(),
            inventory: Arc::new((*inventory).clone()),
        });
        assert!(session.branch_mutation.is_none());

        session.act(RepositoryAction::Branches);
        session.act(action());
        assert!(session.branch_mutation.is_none());

        session.source_request = None;
        session.act(action());
        assert_eq!(
            session.branch_mutation,
            Some(BranchMutation::Fetch(FetchRemoteRequest { remote: None }))
        );
        assert!(session.mutating_repository_file());
        assert!(matches!(
            session.screen(),
            RepositoryScreen::Open(snapshot)
                if snapshot.branch_mutating && snapshot.comparison == Comparison::Staged
        ));
    }

    #[test]
    fn pull_fast_forward_queues_only_the_displayed_attached_head() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let active = Branch {
            name: FilePath::Utf8("refs/heads/linked".into()),
            commit: "b".repeat(40),
            remote: false,
        };
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(active.name.clone()),
            head: Some(active.commit.clone()),
            branches: vec![active.clone()],
        });
        let open = |inventory: Arc<BranchInventory>| {
            RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: checkout.clone(),
                comparison: Comparison::Staged,
                sources: Some(RepositorySources::Branches(inventory)),
                ..RepositorySnapshot::default()
            }))
        };
        let action = || RepositoryAction::PullFastForward {
            checkout: checkout.clone(),
            inventory: Arc::clone(&inventory),
        };
        let mut session = RepositorySession {
            screen: open(Arc::clone(&inventory)),
            ..RepositorySession::default()
        };
        session.act(RepositoryAction::PullFastForward {
            checkout: None,
            inventory: Arc::clone(&inventory),
        });
        session.act(RepositoryAction::PullFastForward {
            checkout: checkout.clone(),
            inventory: Arc::new((*inventory).clone()),
        });
        assert!(session.branch_mutation.is_none());

        let detached = Arc::new(BranchInventory {
            current: None,
            ..(*inventory).clone()
        });
        session.screen = open(Arc::clone(&detached));
        session.act(RepositoryAction::PullFastForward {
            checkout: checkout.clone(),
            inventory: detached,
        });
        assert!(session.branch_mutation.is_none());
        session.screen = open(Arc::clone(&inventory));
        session.act(RepositoryAction::Branches);
        session.act(action());
        assert!(session.branch_mutation.is_none());

        session.source_request = None;
        session.act(action());
        assert_eq!(
            session.branch_mutation,
            Some(BranchMutation::Pull(PullFastForwardRequest {
                checkout,
                expected_head: active.commit,
                expected_branch: active.name,
            }))
        );
        assert!(session.mutating_repository_file());
        assert!(matches!(
            session.screen(),
            RepositoryScreen::Open(snapshot)
                if snapshot.branch_mutating && snapshot.comparison == Comparison::Staged
        ));
    }

    #[test]
    fn push_binds_the_displayed_attached_head_and_preserves_the_comparison() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let branch = Branch {
            name: FilePath::Utf8("refs/heads/linked".into()),
            commit: "b".repeat(40),
            remote: false,
        };
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(branch.name.clone()),
            head: Some(branch.commit.clone()),
            branches: vec![branch.clone()],
        });
        let open = |inventory: Arc<BranchInventory>| {
            RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: checkout.clone(),
                comparison: Comparison::Staged,
                sources: Some(RepositorySources::Branches(inventory)),
                ..RepositorySnapshot::default()
            }))
        };
        let action = || RepositoryAction::PushBranch {
            checkout: checkout.clone(),
            inventory: Arc::clone(&inventory),
        };
        let mut session = RepositorySession {
            screen: open(Arc::clone(&inventory)),
            ..RepositorySession::default()
        };
        session.act(RepositoryAction::PushBranch {
            checkout: None,
            inventory: Arc::clone(&inventory),
        });
        session.act(RepositoryAction::PushBranch {
            checkout: checkout.clone(),
            inventory: Arc::new((*inventory).clone()),
        });
        assert!(session.branch_mutation.is_none());

        for invalid in [
            BranchInventory {
                current: None,
                ..(*inventory).clone()
            },
            BranchInventory {
                head: Some("c".repeat(40)),
                ..(*inventory).clone()
            },
        ] {
            let invalid = Arc::new(invalid);
            session.screen = open(Arc::clone(&invalid));
            session.act(RepositoryAction::PushBranch {
                checkout: checkout.clone(),
                inventory: invalid,
            });
            assert!(session.branch_mutation.is_none());
        }

        for result in [
            Ok(None),
            Err(DocumentTransportError::Io(std::io::Error::other("refused"))),
        ] {
            session.screen = open(Arc::clone(&inventory));
            session.source_request = None;
            let succeeded = result.is_ok();
            session.act(action());
            assert!(session.mutating_repository_file());
            let request = session.branch_mutation.take().expect("queued push");
            assert_eq!(
                request,
                BranchMutation::Push(PushBranchRequest {
                    checkout: checkout.clone(),
                    expected_head: branch.commit.clone(),
                    expected_branch: branch.name.clone(),
                })
            );
            session.finish_branch_mutation(&request, result);
            assert!(matches!(
                session.source_request,
                Some(SourceRequest::Branches)
            ));
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("expected an open repository");
            };
            assert_eq!(snapshot.comparison, Comparison::Staged);
            assert!(!snapshot.branch_mutating);
            if succeeded {
                assert_eq!(snapshot.branch_notice.as_deref(), Some("Push completed."));
                assert!(snapshot.branch_error.is_none());
            } else {
                assert!(snapshot.branch_notice.is_none());
                assert!(snapshot.branch_error.as_deref().is_some_and(|message| {
                    message.starts_with("Push failed.") && message.contains("refused")
                }));
            }
        }
    }

    #[test]
    fn merge_binds_the_displayed_local_source_and_attached_destination() {
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let destination = Branch {
            name: FilePath::Utf8("refs/heads/linked".into()),
            commit: "b".repeat(40),
            remote: false,
        };
        let source = Branch {
            name: FilePath::Utf8("refs/heads/topic".into()),
            commit: "c".repeat(40),
            remote: false,
        };
        let remote = Branch {
            name: FilePath::Utf8("refs/remotes/origin/topic".into()),
            commit: source.commit.clone(),
            remote: true,
        };
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(destination.name.clone()),
            head: Some(destination.commit.clone()),
            branches: vec![destination.clone(), source.clone(), remote.clone()],
        });
        let open = |inventory| {
            RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout: checkout.clone(),
                comparison: Comparison::Staged,
                sources: Some(RepositorySources::Branches(inventory)),
                ..RepositorySnapshot::default()
            }))
        };
        let action = |checkout, inventory, source| RepositoryAction::MergeBranchFastForward {
            checkout,
            inventory,
            source,
        };
        let detached = Arc::new(BranchInventory {
            current: None,
            ..(*inventory).clone()
        });
        let mut session = RepositorySession {
            screen: open(Arc::clone(&detached)),
            ..RepositorySession::default()
        };
        session.act(action(checkout.clone(), detached, source.clone()));
        assert!(session.branch_mutation.is_none());

        session.screen = open(Arc::clone(&inventory));
        for denied in [
            action(None, Arc::clone(&inventory), source.clone()),
            action(
                checkout.clone(),
                Arc::new((*inventory).clone()),
                source.clone(),
            ),
            action(
                checkout.clone(),
                Arc::clone(&inventory),
                destination.clone(),
            ),
            action(checkout.clone(), Arc::clone(&inventory), remote),
            action(
                checkout.clone(),
                Arc::clone(&inventory),
                Branch {
                    commit: "d".repeat(40),
                    ..source.clone()
                },
            ),
        ] {
            session.act(denied);
            assert!(session.branch_mutation.is_none());
        }

        for result in [
            Ok(None),
            Err(DocumentTransportError::Io(std::io::Error::other("refused"))),
        ] {
            session.screen = open(Arc::clone(&inventory));
            session.source_request = None;
            let succeeded = result.is_ok();
            session.act(action(
                checkout.clone(),
                Arc::clone(&inventory),
                source.clone(),
            ));
            assert!(session.mutating_repository_file());
            let request = session.branch_mutation.take().expect("queued merge");
            assert_eq!(
                request,
                BranchMutation::Merge(MergeBranchFastForwardRequest {
                    checkout: checkout.clone(),
                    source: source.clone(),
                    expected_head: destination.commit.clone(),
                    expected_branch: destination.name.clone(),
                })
            );
            session.finish_branch_mutation(&request, result);
            assert!(matches!(
                session.source_request,
                Some(SourceRequest::Branches)
            ));
            let RepositoryScreen::Open(snapshot) = session.screen() else {
                panic!("expected an open repository");
            };
            assert_eq!(snapshot.comparison, Comparison::Working);
            assert!(!snapshot.branch_mutating);
            if succeeded {
                assert_eq!(
                    snapshot.branch_notice.as_deref(),
                    Some("Fast-forward merge completed.")
                );
                assert!(snapshot.branch_error.is_none());
            } else {
                assert!(snapshot.branch_notice.is_none());
                assert!(snapshot.branch_error.as_deref().is_some_and(|message| {
                    message.starts_with("Fast-forward merge failed.") && message.contains("refused")
                }));
            }
        }
    }

    #[test]
    fn stash_operations_bind_the_displayed_checkout_and_observation() {
        use cate_protocol::repository_rpc::{StashOperation, StashState};

        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        let observation = Arc::new(StashState {
            checkout: checkout.clone(),
            head: Some("b".repeat(40)),
            branch: Some(FilePath::Utf8("refs/heads/linked".into())),
            top: None,
        });
        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                checkout,
                sources: Some(RepositorySources::Stash(Arc::clone(&observation))),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        session.act(RepositoryAction::ApplyStash {
            observation: Arc::clone(&observation),
            operation: StashOperation::Pop,
        });
        session.act(RepositoryAction::ApplyStash {
            observation: Arc::new((*observation).clone()),
            operation: StashOperation::Save { message: None },
        });
        assert!(session.stash_apply.is_none());

        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("expected an open repository");
        };
        Arc::make_mut(snapshot).checkout = None;
        session.act(RepositoryAction::ApplyStash {
            observation: Arc::clone(&observation),
            operation: StashOperation::Save { message: None },
        });
        assert!(session.stash_apply.is_none());
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("expected an open repository");
        };
        Arc::make_mut(snapshot).checkout = observation.checkout.clone();

        session.act(RepositoryAction::Stash);
        session.act(RepositoryAction::ApplyStash {
            observation: Arc::clone(&observation),
            operation: StashOperation::Save { message: None },
        });
        assert!(session.stash_apply.is_none());
        assert!(matches!(session.source_request, Some(SourceRequest::Stash)));

        let fresh = Arc::new(StashState {
            top: Some("c".repeat(40)),
            ..(*observation).clone()
        });
        session.source_request = None;
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("expected an open repository");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Stash(Arc::clone(&fresh)));
        session.act(RepositoryAction::ApplyStash {
            observation,
            operation: StashOperation::Save { message: None },
        });
        assert!(session.stash_apply.is_none());

        session.act(RepositoryAction::ApplyStash {
            observation: Arc::clone(&fresh),
            operation: StashOperation::Pop,
        });
        assert_eq!(
            session.stash_apply,
            Some(StashRequest {
                observation: (*fresh).clone(),
                operation: StashOperation::Pop,
            })
        );
        assert!(session.mutating_repository_file());
        assert!(
            matches!(&session.screen, RepositoryScreen::Open(snapshot) if snapshot.stash_mutating)
        );
        session.close();
        assert!(session.stash_apply.is_none());
    }

    #[test]
    fn branch_worktree_creation_requires_the_current_checkout_and_inventory() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let checkout = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "linked observation".into(),
        });
        session.select_checkout(checkout.clone());
        let commit = "a".repeat(40);
        let name = FilePath::Utf8("refs/heads/main".into());
        let inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: Some(name.clone()),
            head: Some(commit.clone()),
            branches: vec![Branch {
                name: name.clone(),
                commit: commit.clone(),
                remote: false,
            }],
        });
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Branches(Arc::clone(&inventory)));
        assert!(matches!(
            session.branch_source((*inventory).clone()),
            RepositorySources::Branches(current) if Arc::ptr_eq(&current, &inventory)
        ));

        for action in [
            RepositoryAction::PrepareWorktreeFromBranch {
                checkout: None,
                inventory: Arc::clone(&inventory),
                name: name.clone(),
            },
            RepositoryAction::PrepareWorktreeFromBranch {
                checkout: checkout.clone(),
                inventory: Arc::new((*inventory).clone()),
                name: name.clone(),
            },
            RepositoryAction::PrepareWorktreeFromBranch {
                checkout: checkout.clone(),
                inventory: Arc::clone(&inventory),
                name: FilePath::Utf8("refs/heads/unknown".into()),
            },
        ] {
            session.act(action);
            assert!(session.worktree_request.is_none());
        }

        let action = || RepositoryAction::PrepareWorktreeFromBranch {
            checkout: checkout.clone(),
            inventory: Arc::clone(&inventory),
            name: name.clone(),
        };
        session.act(RepositoryAction::Branches);
        session.act(action());
        assert!(session.worktree_request.is_none());
        session.source_request = None;

        session.act(action());
        assert!(matches!(
            session.screen(),
            RepositoryScreen::Open(snapshot)
                if snapshot.checkout.is_none()
                    && snapshot.comparison == Comparison::Working
                    && matches!(&snapshot.sources, Some(RepositorySources::Worktrees(view))
                        if view.captured_head.as_ref() == Some(&commit))
        ));
        assert!(matches!(
            session.worktree_request,
            Some(WorktreeRequest::List(None))
        ));
    }

    #[test]
    fn history_actions_bind_the_displayed_page_and_checkout() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let head = "b".repeat(40);
        let shallow = "c".repeat(40);
        let commit = |hash: &str, shallow| HistoryCommit {
            hash: hash.into(),
            parents: vec![],
            title: "Commit".into(),
            author_name: String::new(),
            author_email: String::new(),
            author_seconds: 0,
            author_offset_seconds: 0,
            shallow,
        };
        let old = Arc::new(HistoryPage {
            repository_present: true,
            head: Some(head.clone()),
            commits: vec![commit(&head, false), commit(&shallow, true)],
            next: Some(HistoryCursor {
                head: head.clone(),
                shallow: "a".repeat(64),
                offset: 24,
            }),
            truncated: false,
        });
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::History(Arc::clone(&old)));
        let mut refreshed = old.as_ref().clone();
        refreshed.next.as_mut().unwrap().offset = 48;
        let RepositorySources::History(current) = session.history_source(refreshed.clone()) else {
            panic!("history refresh should return a page");
        };
        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "linked observation".into(),
        };
        session.select_checkout(Some(checkout.clone()));
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::History(Arc::clone(&current)));
        assert!(matches!(
            session.history_source(refreshed),
            RepositorySources::History(page) if Arc::ptr_eq(&page, &current)
        ));
        let compare = |checkout, history, hash| RepositoryAction::CompareCommit {
            checkout,
            history,
            hash,
        };
        let older = |checkout, history| RepositoryAction::OlderCommits { checkout, history };
        let current_checkout = Some(checkout);
        for action in [
            compare(current_checkout.clone(), Arc::clone(&old), head.clone()),
            compare(None, Arc::clone(&current), head.clone()),
            compare(current_checkout.clone(), Arc::clone(&current), shallow),
            compare(
                current_checkout.clone(),
                Arc::clone(&current),
                "d".repeat(40),
            ),
            older(current_checkout.clone(), old),
            older(None, Arc::clone(&current)),
        ] {
            session.act(action);
            assert!(session.source_request.is_none());
            assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
                if snapshot.comparison == Comparison::Working));
        }
        session.act(RepositoryAction::History);
        session.act(older(current_checkout.clone(), Arc::clone(&current)));
        session.act(compare(
            current_checkout.clone(),
            Arc::clone(&current),
            head.clone(),
        ));
        assert!(matches!(
            session.source_request,
            Some(SourceRequest::History(None))
        ));
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.comparison == Comparison::Working));
        session.source_request = None;

        session.act(older(current_checkout.clone(), Arc::clone(&current)));
        assert!(
            matches!(&session.source_request, Some(SourceRequest::History(Some(cursor)))
            if Some(cursor) == current.next.as_ref())
        );
        session.source_request = None;
        session.act(compare(current_checkout, current, head.clone()));
        let comparison = Comparison::Commit { id: head };
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.comparison == comparison));
    }

    #[test]
    fn branch_actions_bind_the_displayed_immutable_commit_ids() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let head = "b".repeat(40);
        let target = "c".repeat(40);

        let branch = FilePath::Utf8("refs/heads/target".into());
        let old_inventory = Arc::new(BranchInventory {
            repository_present: true,
            current: None,
            head: Some(head.clone()),
            branches: vec![Branch {
                name: branch.clone(),
                commit: target,
                remote: false,
            }],
        });
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources =
            Some(RepositorySources::Branches(Arc::clone(&old_inventory)));

        let new_head = "d".repeat(40);
        let new_target = "e".repeat(40);
        let mut refreshed = old_inventory.as_ref().clone();
        refreshed.head = Some(new_head.clone());
        refreshed.branches[0].commit = new_target.clone();
        let RepositorySources::Branches(current) = session.branch_source(refreshed.clone()) else {
            panic!("branch refresh should return a branch inventory");
        };
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("repository should be open");
        };
        Arc::make_mut(snapshot).sources = Some(RepositorySources::Branches(Arc::clone(&current)));
        assert!(matches!(
            session.branch_source(refreshed),
            RepositorySources::Branches(inventory) if Arc::ptr_eq(&inventory, &current)
        ));

        let checkout = WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "linked observation".into(),
        };
        for action in [
            RepositoryAction::CompareBranch {
                checkout: None,
                inventory: old_inventory,
                name: branch.clone(),
            },
            RepositoryAction::CompareBranch {
                checkout: Some(checkout.clone()),
                inventory: Arc::clone(&current),
                name: branch.clone(),
            },
            RepositoryAction::CompareBranch {
                checkout: None,
                inventory: Arc::clone(&current),
                name: FilePath::Utf8("unknown".into()),
            },
        ] {
            session.act(action);
            assert!(session.source_request.is_none());
        }

        let action = || RepositoryAction::CompareBranch {
            checkout: None,
            inventory: Arc::clone(&current),
            name: branch.clone(),
        };
        session.act(RepositoryAction::Branches);
        session.act(action());
        assert!(matches!(
            session.source_request,
            Some(SourceRequest::Branches)
        ));
        session.source_request = None;
        session.act(action());
        assert!(
            matches!(&session.source_request, Some(SourceRequest::CompareBranch(request)) if request.base == new_head && request.target == new_target)
        );

        session.select_checkout(Some(checkout.clone()));
        assert!(session.source_request.is_none());
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.sources.is_none() && snapshot.comparison == Comparison::Working));
        session.act(RepositoryAction::History);
        assert!(matches!(
            session.source_request,
            Some(SourceRequest::History(None))
        ));
        assert_eq!(session.checkout(), Some(&checkout));
        session.select_checkout(None);
        assert!(session.source_request.is_none());
    }

    #[test]
    fn preserves_a_warm_diff_until_the_selected_rename_changes_identity() {
        let epoch = EpochId::new("fixture").unwrap();
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            epoch: Some(epoch.clone()),
            ..RepositorySession::default()
        };
        let path = FilePath::Utf8("new.txt".into());
        let renamed = |previous_path: &str| ChangedFile {
            path: path.clone(),
            previous_path: Some(FilePath::Utf8(previous_path.into())),
            kind: ChangeKind::Renamed,
        };
        let revision = |number| RepositoryRevision {
            epoch: epoch.clone(),
            status: number,
            content: number,
        };
        let display_inventory = |session: &mut RepositorySession, file: ChangedFile| {
            let Some(RepositoryReviewRequest::ChangedFiles { id, .. }) =
                session.review.take_request()
            else {
                panic!("expected changed files request");
            };
            assert!(session.review.complete_changed_files(id, vec![file]));
            session.publish();
        };
        session.open();
        assert!(session.review.observe_revision(revision(1)));
        display_inventory(&mut session, renamed("old.txt"));
        session.act(RepositoryAction::Select(path.clone()));
        let Some(RepositoryReviewRequest::Diff { id, .. }) = session.review.take_request() else {
            panic!("expected selected file diff");
        };
        assert!(session.review.complete_diff(
            id,
            FileDiff {
                old: DiffSide::Text {
                    text: "before".into()
                },
                new: DiffSide::Text {
                    text: "after".into()
                },
                hunks: None,
            },
        ));
        session.publish();

        assert!(session.review.observe_revision(revision(2)));
        display_inventory(&mut session, renamed("old.txt"));
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.diff.is_some()));

        assert!(session.review.observe_revision(revision(3)));
        display_inventory(&mut session, renamed("other.txt"));
        assert!(matches!(session.screen(), RepositoryScreen::Open(snapshot)
            if snapshot.selected.as_ref() == Some(&path) && snapshot.diff.is_none()));
        let Some(RepositoryReviewRequest::Diff { request, .. }) = session.review.take_request()
        else {
            panic!("expected a diff for the new rename");
        };
        assert_eq!(request.previous_path, renamed("other.txt").previous_path);
    }
}
