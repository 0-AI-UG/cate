//! Changes to the repository. They can run the person's hooks, so one runs
//! beside the workspace's other work until its answer is settled here.

use super::{
    BranchMutation, RepositorySession, SourceRequest, WorktreeRequest, access_withdrawn,
    file_path_label,
};
use crate::native_ui::{
    RepositoryScreen,
    background::Background,
    repository::{RepositoryDiscard, RepositoryIndexEdit, RepositorySources},
};
use cate_desktop::{DocumentTransportError, LocalReconnectSession, RepositoryRequests};
use cate_protocol::{
    RpcMethod,
    repository_rpc::{self as rpc, WorktreeRepositorySelection},
};
use std::{pin::Pin, sync::Arc};
use tokio::sync::Notify;

type Outcome<T> = Result<T, DocumentTransportError>;

enum Answer {
    /// None when there was nothing to stash or pop.
    Stash(Outcome<Option<()>>),
    Branch(BranchMutation, Outcome<Option<rpc::BranchCleanupReceipt>>),
    Commit(Box<rpc::CreateCommitRequest>, Outcome<rpc::CommitReceipt>),
    Index(Outcome<()>),
    /// The file that changed or that Git refused, and why.
    IndexAll(Outcome<Option<String>>),
    PrepareDiscard(rpc::DiscardRequest, Outcome<rpc::DiscardPlan>),
    Discard(Outcome<()>),
    Adopt(Box<rpc::LinkedWorktree>, Outcome<rpc::LinkedWorktree>),
    Open(
        rpc::InspectPullRequestRequest,
        Outcome<Box<rpc::OpenedPullRequest>>,
    ),
    Checkout(
        rpc::CheckoutPullRequestRequest,
        Outcome<rpc::LinkedWorktree>,
    ),
}

impl Answer {
    /// The others only read, or show another checkout or the list of
    /// worktrees next.
    fn changes_shown(&self) -> bool {
        !matches!(
            self,
            Self::PrepareDiscard(..) | Self::Adopt(..) | Self::Open(..) | Self::Checkout(..)
        )
    }

    fn withdrawn(&self) -> bool {
        match self {
            Self::Stash(result) => result.as_ref().is_err_and(access_withdrawn),
            Self::Branch(_, result) => result.as_ref().is_err_and(access_withdrawn),
            Self::Commit(_, result) => result.as_ref().is_err_and(access_withdrawn),
            Self::Index(result) | Self::Discard(result) => {
                result.as_ref().is_err_and(access_withdrawn)
            }
            Self::IndexAll(result) => result.as_ref().is_err_and(access_withdrawn),
            Self::PrepareDiscard(_, result) => result.as_ref().is_err_and(access_withdrawn),
            Self::Adopt(_, result) | Self::Checkout(_, result) => {
                result.as_ref().is_err_and(access_withdrawn)
            }
            Self::Open(_, result) => result.as_ref().is_err_and(access_withdrawn),
        }
    }
}

#[derive(Default)]
pub(super) struct RunningChange {
    work: Background<Answer>,
    /// Another part of the workspace runs Git.
    other: bool,
}

impl RunningChange {
    pub(super) fn running(&self) -> bool {
        self.work.running()
    }

    /// Whether the runtime is busy with a change of this or another part.
    pub(super) fn holds(&self) -> bool {
        self.running() || self.other
    }
}

impl RepositorySession {
    /// Settles a change that ended and starts the one a person asked for.
    /// `other` says that another part of the workspace runs Git.
    /// `ended` wakes the worker for the next call.
    pub fn drive(&mut self, client: &mut LocalReconnectSession, other: bool, ended: &Arc<Notify>) {
        self.change.other = other;
        self.read_checkouts(client, ended);
        if let Some(answer) = self.change.work.take() {
            self.settle(client, answer);
        }
        let discard = matches!(self.discard_state(), Some(RepositoryDiscard::Preparing(_)));
        if !self.change.running()
            && (discard || self.mutating_repository_file() || self.mutating_worktree())
        {
            if self.current_connection(client) {
                if let Some(work) = self.begin(client.repository_requests()) {
                    self.change.work.start(ended, work);
                }
            } else {
                self.reconcile(Some(client));
            }
        }
    }

    /// A worktree came or went, here or in a terminal.
    pub fn refresh_checkouts(&mut self) {
        self.checkouts_due |= self.active();
    }

    /// Reads which checkouts there are, beside everything else. Without an
    /// answer only the one that is shown is known.
    fn read_checkouts(&mut self, client: &mut LocalReconnectSession, ended: &Arc<Notify>) {
        if let Some(result) = self.checkouts.take() {
            if !self.current_connection(client) {
                self.checkouts_due = true;
            } else if let (Ok(inventory), RepositoryScreen::Open(snapshot)) =
                (result, &mut self.screen)
            {
                Arc::make_mut(snapshot).checkouts = Some(Arc::new(inventory));
            }
        }
        if self.checkouts_due && !self.checkouts.running() && self.current_connection(client) {
            self.checkouts_due = false;
            let requests = client.repository_requests();
            self.checkouts.start(
                ended,
                async move { requests.call::<rpc::Worktrees>(&()).await },
            );
        }
    }

    fn begin(
        &mut self,
        requests: RepositoryRequests,
    ) -> Option<Pin<Box<dyn Future<Output = Answer> + Send>>> {
        if let Some(operation) = self.stash_apply.take() {
            let checkout = self.checkout().cloned();
            return Some(Box::pin(async move {
                Answer::Stash(stash(&requests, checkout, operation).await)
            }));
        }
        if let Some(mutation) = self.branch_mutation.take() {
            return Some(Box::pin(async move {
                let result = change_branches(&requests, &mutation).await;
                Answer::Branch(mutation, result)
            }));
        }
        if let Some(request) = self.commit.take() {
            return Some(Box::pin(async move {
                let result = requests.call::<rpc::CreateCommit>(&request).await;
                Answer::Commit(Box::new(request), result)
            }));
        }
        if let Some(plan) = self.index_apply.take() {
            if self.index_request().as_ref() != Some(&plan.request)
                || self.review.diff(&plan.request.path) != Some(&plan.diff)
            {
                self.set_index_state(None);
                return None;
            }
            return Some(Box::pin(async move {
                Answer::Index(requests.call::<rpc::ApplyIndexEdit>(&plan).await)
            }));
        }
        if let Some(edits) = self.index_all.take() {
            return Some(Box::pin(async move {
                Answer::IndexAll(change_index(&requests, &edits).await)
            }));
        }
        if let Some(RepositoryDiscard::Applying(plan)) = self.discard_state().cloned() {
            self.set_discard_state(None);
            return Some(Box::pin(async move {
                Answer::Discard(requests.call::<rpc::ApplyDiscard>(&plan).await)
            }));
        }
        if let Some(RepositoryDiscard::Preparing(request)) = self.discard_state().cloned() {
            return Some(Box::pin(async move {
                let result = requests.call::<rpc::PrepareDiscard>(&request).await;
                Answer::PrepareDiscard(request, result)
            }));
        }
        match self.worktree_request.clone()? {
            // A checkout Cate does not own yet is adopted for the observed
            // registration, then shown.
            WorktreeRequest::Adopt(selected) => {
                let Some(observation) = selected.observation.clone() else {
                    self.request_worktrees(WorktreeRequest::List(None), "Refreshing worktrees…");
                    return None;
                };
                let request = rpc::AdoptWorktreeRequest {
                    registration: selected.registration.clone(),
                    observation,
                };
                Some(Box::pin(async move {
                    let result = requests.call::<rpc::AdoptWorktree>(&request).await;
                    Answer::Adopt(selected, result)
                }))
            }
            WorktreeRequest::OpenPullRequest(request) => Some(Box::pin(async move {
                let result = requests
                    .call::<rpc::OpenPullRequestWorktree>(&request)
                    .await;
                Answer::Open(request, result.map(Box::new))
            })),
            WorktreeRequest::CheckoutPullRequest(request) => Some(Box::pin(async move {
                let result = requests.call::<rpc::CheckoutPullRequest>(&request).await;
                Answer::Checkout(request, result)
            })),
            WorktreeRequest::List(_) | WorktreeRequest::InspectPullRequest(_) => None,
        }
    }

    fn settle(&mut self, client: &mut LocalReconnectSession, answer: Answer) {
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if answer.withdrawn() {
            self.retire();
            client.refresh_trust();
            return;
        }
        if answer.changes_shown() {
            self.refresh_after_git();
        }
        match answer {
            Answer::Stash(result) => self.finish_stash(result),
            Answer::Branch(mutation, result) => self.finish_branch_mutation(&mutation, result),
            Answer::Commit(request, result) => self.finish_commit(&request, result),
            Answer::Index(result) => self.finish_index_edit(result),
            Answer::IndexAll(Ok(failure)) => self.finish_index_all(failure),
            Answer::IndexAll(Err(error)) => {
                self.finish_index_all(Some(format!("Could not update the index. {error}")));
            }
            Answer::PrepareDiscard(request, result) => self.accept_discard_plan(&request, result),
            Answer::Discard(result) => self.finish_discard(result),
            Answer::Adopt(selected, result) => self.finish_adoption(&selected, result),
            Answer::Open(request, result) => {
                self.finish_opening_pull_request(&request, result.map(|opened| *opened));
            }
            Answer::Checkout(request, result) => {
                self.finish_pull_request_checkout(&request, result);
            }
        }
    }

    /// Reads the shown checkout again. Git, or something beside it, may have
    /// changed it, also when Git refused.
    pub fn refresh_after_git(&mut self) {
        let RepositoryScreen::Open(snapshot) = &self.screen else {
            return;
        };
        let branches = matches!(snapshot.sources, Some(RepositorySources::Branches(_)));
        self.revision = None;
        self.set_worktree_cursor(None);
        self.retire_commit_preparation();
        if !self.invalidate_combined() {
            self.pending |= self.review.invalidate_working_comparison(true);
        }
        if branches && self.source_request.is_none() {
            self.request_source(SourceRequest::Branches);
        }
    }

    fn finish_stash(&mut self, result: Outcome<Option<()>>) {
        let error = match result {
            Ok(Some(())) => None,
            Ok(None) => Some("There is nothing to stash or pop.".to_owned()),
            Err(error) => Some(format!("Stash operation failed. {error}")),
        };
        self.set_index_state(None);
        self.set_discard_state(None);
        if let RepositoryScreen::Open(snapshot) = &mut self.screen {
            let snapshot = Arc::make_mut(snapshot);
            snapshot.stash_mutating = false;
            snapshot.stash_error = error;
        }
    }

    fn finish_index_edit(&mut self, result: Outcome<()>) {
        match result {
            Ok(()) => {
                if !self.shows_combined() {
                    self.set_index_state(None);
                }
            }
            Err(error) => {
                let message = format!("The runtime did not confirm the index edit. {error}");
                if self.shows_combined() {
                    self.fail(message);
                } else {
                    self.set_index_state(Some(RepositoryIndexEdit::Refused(message)));
                }
            }
        }
    }

    fn finish_discard(&mut self, result: Outcome<()>) {
        if !self.shows_combined() {
            self.set_index_state(None);
        }
        if let Err(error) = result {
            self.set_change_error(Some(format!(
                "The runtime did not confirm the discard. {error}"
            )));
        }
    }

    fn shows_combined(&self) -> bool {
        matches!(&self.screen, RepositoryScreen::Open(snapshot) if snapshot.combined.is_some())
    }

    fn finish_adoption(
        &mut self,
        selected: &rpc::LinkedWorktree,
        result: Outcome<rpc::LinkedWorktree>,
    ) {
        let status = match result {
            Ok(rpc::LinkedWorktree {
                registration,
                checkout,
                observation: Some(observation),
                ..
            }) if registration == selected.registration && checkout == selected.checkout => {
                self.select_checkout(Some(WorktreeRepositorySelection {
                    registration,
                    observation,
                }));
                self.compare_combined();
                return;
            }
            Ok(_) => "The worktree changed. Review the refreshed list.".into(),
            Err(error) => format!("Could not open the worktree. {error}"),
        };
        self.request_worktrees(WorktreeRequest::List(Some(status)), "Refreshing worktrees…");
    }
}

/// Legacy `git stash` / `git stash pop` from the commit card: the runtime
/// binds the operation to the stash state it reports first.
async fn stash(
    requests: &RepositoryRequests,
    checkout: Option<WorktreeRepositorySelection>,
    operation: rpc::StashOperation,
) -> Outcome<Option<()>> {
    let observation = requests
        .call::<rpc::ReadStash>(&rpc::StashStateRequest { checkout })
        .await?;
    let request = rpc::StashRequest {
        observation,
        operation,
    };
    if !request.valid() {
        return Ok(None);
    }
    requests
        .call::<rpc::ApplyStash>(&request)
        .await
        .map(|_| Some(()))
}

async fn change_branches(
    requests: &RepositoryRequests,
    mutation: &BranchMutation,
) -> Outcome<Option<rpc::BranchCleanupReceipt>> {
    async fn quiet<M: RpcMethod<Output = ()>>(
        requests: &RepositoryRequests,
        params: &M::Params,
    ) -> Outcome<Option<rpc::BranchCleanupReceipt>> {
        requests.call::<M>(params).await.map(|()| None)
    }
    match mutation {
        BranchMutation::Create(request) => quiet::<rpc::CreateBranch>(requests, request).await,
        BranchMutation::Switch(request) => quiet::<rpc::SwitchBranch>(requests, request).await,
        BranchMutation::Delete(request) => quiet::<rpc::DeleteBranch>(requests, request).await,
        BranchMutation::Cleanup(request) => requests
            .call::<rpc::CleanupBranches>(request)
            .await
            .map(Some),
        BranchMutation::Fetch(request) => quiet::<rpc::FetchRemote>(requests, request).await,
        BranchMutation::Pull(request) => quiet::<rpc::PullFastForward>(requests, request).await,
        BranchMutation::Push(request) => quiet::<rpc::PushBranch>(requests, request).await,
    }
}

/// Prepare and apply each edit; the first refusal stops the run.
async fn change_index(
    requests: &RepositoryRequests,
    edits: &[rpc::IndexEditRequest],
) -> Outcome<Option<String>> {
    for edit in edits {
        let result = match requests.call::<rpc::PrepareIndexEdit>(edit).await {
            Ok(plan) if &plan.request == edit => requests.call::<rpc::ApplyIndexEdit>(&plan).await,
            Ok(_) => {
                return Ok(Some(format!(
                    "{} changed. Reload the changes and retry.",
                    file_path_label(&edit.path)
                )));
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {}
            Err(error) if access_withdrawn(&error) => return Err(error),
            Err(error) => {
                return Ok(Some(format!(
                    "Could not update {} in the index. {error}",
                    file_path_label(&edit.path)
                )));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::CombinedRepository;
    use super::*;
    use crate::native_ui::repository::RepositorySnapshot;

    #[test]
    fn git_that_ended_makes_the_shown_rows_and_branches_load_again() {
        let branches = rpc::BranchInventory {
            repository_present: true,
            head: None,
            current: None,
            branches: Vec::new(),
        };
        let mut session = RepositorySession {
            screen: RepositoryScreen::Open(Arc::new(RepositorySnapshot {
                inventory_ready: true,
                combined: Some(CombinedRepository::default()),
                sources: Some(RepositorySources::Branches(Arc::new(branches))),
                ..RepositorySnapshot::default()
            })),
            ..RepositorySession::default()
        };
        assert!(!session.pending());
        session.refresh_after_git();
        assert!(session.pending());
        assert!(matches!(
            session.source_request,
            Some(SourceRequest::Branches)
        ));
        assert!(matches!(&session.screen, RepositoryScreen::Open(snapshot)
            if !snapshot.inventory_ready));
    }
}
