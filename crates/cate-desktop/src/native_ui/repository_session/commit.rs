use super::{RepositoryScreen, RepositorySession, access_withdrawn};
use crate::native_ui::repository::{RepositoryCommit, RepositorySnapshot, RepositorySources};
use cate_desktop::LocalReconnectSession;
use cate_protocol::{
    file_rpc::FilePath,
    repository_rpc::{
        CommitPreparation, CommitPreparationRequest, Comparison, CreateCommitRequest,
        MAX_COMMIT_MESSAGE_BYTES, WorktreeRepositorySelection,
    },
};
use std::{collections::BTreeMap, sync::Arc};

type Checkout = Option<WorktreeRepositorySelection>;

#[derive(Default)]
pub(super) struct CommitController {
    drafts: BTreeMap<Option<(FilePath, String)>, String>,
    refresh: bool,
    create: Option<CreateCommitRequest>,
}

impl CommitController {
    pub(super) fn close(&mut self) {
        self.refresh = false;
        self.create = None;
    }

    pub(super) fn creating(&self) -> bool {
        self.create.is_some()
    }
}

fn draft_key(checkout: &Checkout) -> Option<(FilePath, String)> {
    checkout
        .as_ref()
        .map(|checkout| (checkout.registration.clone(), checkout.observation.clone()))
}

fn shows_commit(snapshot: &RepositorySnapshot) -> bool {
    !snapshot.ignore_whitespace
        && match &snapshot.sources {
            None => snapshot.combined.is_some() || snapshot.comparison == Comparison::Staged,
            // Like legacy, the composer stays while History inspects a commit.
            Some(RepositorySources::History(_)) => {
                matches!(snapshot.comparison, Comparison::Commit { .. })
            }
            Some(_) => false,
        }
}

impl RepositorySession {
    pub(super) fn reconcile_commit_view(&mut self) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        if !shows_commit(snapshot) || self.source_request.is_some() {
            if snapshot.commit.is_some() {
                Arc::make_mut(snapshot).commit = None;
            }
            self.commit.refresh = false;
        } else if snapshot.commit.is_none() {
            let draft = self
                .commit
                .drafts
                .get(&draft_key(&snapshot.checkout))
                .cloned()
                .unwrap_or_default();
            Arc::make_mut(snapshot).commit = Some(RepositoryCommit {
                preparation: None,
                draft,
                busy: false,
                message: None,
                preparation_error: None,
            });
            self.commit.refresh = true;
        }
    }

    pub(super) fn commit_preparation_pending(&self) -> bool {
        self.commit.refresh
            && self.source_request.is_none()
            && self.worktree_request.is_none()
            && matches!(&self.screen, RepositoryScreen::Open(snapshot)
                if shows_commit(snapshot)
                    && snapshot.inventory_ready
                    && snapshot.error.is_none()
                    && snapshot.refresh_error.is_none()
                    && snapshot.commit.is_some())
    }

    pub(super) fn retire_commit_preparation(&mut self) {
        if let RepositoryScreen::Open(snapshot) = &mut self.screen
            && snapshot.commit.is_some()
        {
            Arc::make_mut(snapshot)
                .commit
                .as_mut()
                .expect("visible commit")
                .preparation = None;
            self.commit.refresh = true;
        }
    }

    pub(super) fn retry_commit_preparation(&mut self, checkout: &Checkout) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        if &snapshot.checkout != checkout
            || !shows_commit(snapshot)
            || self.source_request.is_some()
            || self.worktree_request.is_some()
        {
            return;
        }
        if let Some(commit) = Arc::make_mut(snapshot).commit.as_mut()
            && !commit.busy
            && commit.preparation_error.take().is_some()
        {
            self.commit.refresh = true;
        }
    }

    pub(super) fn update_commit_draft(&mut self, checkout: &Checkout, value: String) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        if value.len() > MAX_COMMIT_MESSAGE_BYTES
            || !shows_commit(snapshot)
            || &snapshot.checkout != checkout
        {
            return;
        }
        let Some(commit) = Arc::make_mut(snapshot).commit.as_mut() else {
            return;
        };
        if commit.busy || commit.draft == value {
            return;
        }
        let key = draft_key(checkout);
        if value.is_empty() {
            self.commit.drafts.remove(&key);
        } else {
            self.commit.drafts.insert(key, value.clone());
        }
        commit.draft = value;
    }

    pub(super) fn queue_commit(&mut self, preparation: Arc<CommitPreparation>, message: String) {
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        if !shows_commit(snapshot)
            || snapshot.checkout != preparation.checkout
            || !snapshot.inventory_ready
            || snapshot.error.is_some()
            || snapshot.refresh_error.is_some()
            || self.source_request.is_some()
        {
            return;
        }
        let Some(commit) = Arc::make_mut(snapshot).commit.as_mut() else {
            return;
        };
        if commit.busy
            || commit.draft != message
            || !commit
                .preparation
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &preparation))
        {
            return;
        }
        let request = CreateCommitRequest {
            preparation: preparation.as_ref().clone(),
            message: message.trim().to_owned(),
        };
        if request.valid() {
            commit.busy = true;
            commit.message = None;
            self.commit.create = Some(request);
        }
    }

    pub(super) async fn prepare_commit(&mut self, client: &mut LocalReconnectSession) {
        let checkout = self.checkout().cloned();
        let request = CommitPreparationRequest { checkout };
        let result = client.repository_prepare_commit(&request).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        self.commit.refresh = false;
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        let Some(commit) = Arc::make_mut(snapshot).commit.as_mut() else {
            return;
        };
        match result {
            Ok(preparation) if preparation.checkout == request.checkout && preparation.valid() => {
                commit.preparation = Some(Arc::new(preparation));
                commit.preparation_error = None;
            }
            Ok(_) => {
                commit.preparation_error =
                    Some("The runtime returned an invalid commit preview.".into())
            }
            Err(error) if access_withdrawn(&error) => {
                self.close();
                client.refresh_trust();
            }
            Err(error) => {
                commit.preparation_error = Some(format!("Could not review staged changes. {error}"))
            }
        }
    }

    pub(super) async fn apply_commit(&mut self, client: &mut LocalReconnectSession) {
        let Some(request) = self.commit.create.take() else {
            return;
        };
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        let result = client.repository_create_commit(&request).await;
        if !self.current_connection(client) {
            self.reconcile(Some(client));
            return;
        }
        if matches!(&result, Err(error) if access_withdrawn(error)) {
            self.close();
            client.refresh_trust();
            return;
        }
        let RepositoryScreen::Open(snapshot) = &mut self.screen else {
            return;
        };
        let Some(commit) = Arc::make_mut(snapshot).commit.as_mut() else {
            return;
        };
        commit.busy = false;
        commit.message = Some(match result {
            Ok(receipt) if receipt.valid() => {
                self.commit
                    .drafts
                    .remove(&draft_key(&request.preparation.checkout));
                commit.draft.clear();
                let id = &receipt.commit[..12];
                let mut message = format!("Created commit {id}");
                if receipt.head_reflog_warning {
                    message.push_str(". Git could not record the HEAD reflog.");
                }
                if receipt.post_commit_hook_warning {
                    if !message.ends_with('.') {
                        message.push('.');
                    }
                    message.push_str(" The post-commit hook could not complete.");
                }
                message
            }
            Ok(_) => "The runtime returned an invalid commit receipt.".into(),
            Err(error) => format!("Could not commit staged changes. {error}"),
        });
        self.retire_commit_preparation();
        if !self.invalidate_combined() {
            self.pending |= self.review.invalidate_working_comparison(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_ui::repository::RepositoryAction;

    #[test]
    fn retry_staged_preview_keeps_the_draft_and_previous_commit_result() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        session.act(RepositoryAction::Compare(Comparison::Staged));
        session.reconcile_commit_view();
        session.update_commit_draft(&None, "next draft".into());
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("staged review");
        };
        let snapshot = Arc::make_mut(snapshot);
        snapshot.inventory_ready = true;
        let commit = snapshot.commit.as_mut().unwrap();
        commit.preparation_error = Some("Preview failed".into());
        commit.message = Some("Created commit 0123456789ab".into());
        session.commit.refresh = false;

        session.act(RepositoryAction::RetryCommitPreparation {
            checkout: Some(WorktreeRepositorySelection {
                registration: FilePath::Utf8("other".into()),
                observation: "a".repeat(64),
            }),
        });
        assert!(!session.commit_preparation_pending());
        session.act(RepositoryAction::RetryCommitPreparation { checkout: None });
        assert!(session.commit_preparation_pending());

        let RepositoryScreen::Open(snapshot) = session.screen() else {
            panic!("staged review");
        };
        let commit = snapshot.commit.as_ref().unwrap();
        assert_eq!(commit.draft, "next draft");
        assert_eq!(
            commit.message.as_deref(),
            Some("Created commit 0123456789ab")
        );
        assert!(commit.preparation_error.is_none());
    }

    #[test]
    fn commit_draft_and_admission_stay_with_the_observed_checkout() {
        let mut session = RepositorySession {
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        session.act(RepositoryAction::CompareCombined);
        session.reconcile_commit_view();
        let linked = Some(WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        });
        session.update_commit_draft(&None, "primary draft".into());
        session.select_checkout(linked.clone());
        session.act(RepositoryAction::Compare(Comparison::Staged));
        session.reconcile_commit_view();
        session.update_commit_draft(&None, "late edit from primary".into());
        session.update_commit_draft(&linked, " linked message ".into());
        let preparation = Arc::new(CommitPreparation {
            checkout: linked.clone(),
            head: Some("b".repeat(40)),
            staged_files: 1,
            observation: [4; 32],
        });
        let RepositoryScreen::Open(snapshot) = &mut session.screen else {
            panic!("staged review");
        };
        let snapshot = Arc::make_mut(snapshot);
        snapshot.inventory_ready = true;
        snapshot.commit.as_mut().unwrap().preparation = Some(Arc::clone(&preparation));

        session.queue_commit(Arc::new((*preparation).clone()), " linked message ".into());
        session.queue_commit(Arc::clone(&preparation), "stale draft".into());
        assert!(!session.mutating_repository_file());
        session.queue_commit(preparation, " linked message ".into());
        let request = session.commit.create.take().unwrap();
        assert_eq!(request.preparation.checkout, linked);
        assert_eq!(request.message, "linked message");

        session.select_checkout(None);
        session.act(RepositoryAction::CompareCombined);
        session.reconcile_commit_view();
        let RepositoryScreen::Open(snapshot) = session.screen() else {
            panic!("combined review");
        };
        assert_eq!(snapshot.commit.as_ref().unwrap().draft, "primary draft");
    }
}
