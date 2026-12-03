use super::Workspace;
use crate::native_ui::{
    repository::{RepositoryAction, RepositorySources, worktrees::WorktreeView},
    repository_session::{RepositoryScreen, RepositorySession},
};

fn worktrees(repository: &RepositorySession) -> &WorktreeView {
    let RepositoryScreen::Open(snapshot) = repository.screen() else {
        panic!("Repository should be shown for the admitted workspace");
    };
    let Some(RepositorySources::Worktrees(view)) = &snapshot.sources else {
        panic!("the Worktrees action did not expose a Worktrees view");
    };
    view
}

#[tokio::test]
async fn worktree_inventory_keeps_creation_blocked_while_loading_and_after_no_repository() {
    let workspace = Workspace::start(&[("plain.txt", b"standalone\n")]).await;
    let (mut client, _) = workspace.open(true).await;
    let mut repository = RepositorySession::default();
    repository.reconcile(Some(&client));
    repository.open();
    repository.act(RepositoryAction::Worktrees);

    let loading = worktrees(&repository);
    assert!(loading.busy && loading.inventory.is_none());
    assert_eq!(loading.status.as_deref(), Some("Loading worktrees…"));
    repository.act(RepositoryAction::PrepareWorktreeCreation);
    assert!(worktrees(&repository).captured_head.is_none());

    repository.step(&mut client).await;
    let confirmed = worktrees(&repository);
    let inventory = confirmed.inventory.as_ref().unwrap();
    assert!(!confirmed.busy);
    assert!(!inventory.repository_present);
    assert!(inventory.linked.is_empty() && inventory.records.is_empty());
    repository.act(RepositoryAction::PrepareWorktreeCreation);
    let ready = worktrees(&repository);
    assert!(!ready.busy && ready.captured_head.is_none());
    workspace.stop(client).await;
}
