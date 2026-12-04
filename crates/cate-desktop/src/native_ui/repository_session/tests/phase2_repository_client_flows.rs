use super::*;

#[test]
#[ignore = "gap: repository-pr-checkout-panel-placement"]
fn a_confirmed_pull_request_checkout_starts_terminal_placement_for_that_checkout() {
    let mut session = RepositorySession {
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    session.open();
    let request = CheckoutPullRequestRequest {
        name: "review-pr-42".into(),
        repository: "owner/repo".into(),
        number: 42,
        expected_head: "a".repeat(40),
    };
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("expected the open Repository view");
    };
    Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
        pull_request: Some(PullRequestForm::Review(Box::new(request.clone()))),
        ..WorktreeView::default()
    }));
    session.act(RepositoryAction::CheckoutPullRequest(request.clone()));
    assert!(matches!(session.worktree_request.as_ref(),
        Some(WorktreeRequest::CheckoutPullRequest(queued)) if queued == &request));
    let checkout = LinkedWorktree {
        registration: FilePath::Utf8(request.name.clone()),
        locked: false,
        checkout: LinkedCheckout::Ready {
            path: FilePath::Utf8(format!(
                "/fixture/workspace/.cate/worktrees/{}",
                request.name
            )),
        },
        observation: Some("b".repeat(64)),
    };

    session.finish_pull_request_checkout(&request, Ok(checkout.clone()));

    assert!(session.pull_request_intent.is_none());
    let only_refreshes_list = matches!(session.worktree_request.as_ref(),
        Some(WorktreeRequest::List(Some(status))) if status == "Pull request checked out.");
    assert!(
        matches!(session.worktree_request.as_ref(),
        Some(WorktreeRequest::OpenTerminal(queued)) if queued.as_ref() == &checkout),
        "no terminal placement was queued for the confirmed PR checkout. List refresh queued = {only_refreshes_list}"
    );
}

#[test]
fn closing_the_inspected_pull_request_does_not_queue_checkout_terminal_or_review() {
    let mut session = RepositorySession {
        screen: RepositoryScreen::Closed,
        ..RepositorySession::default()
    };
    session.open();
    let request = CheckoutPullRequestRequest {
        name: "review-pr-42".into(),
        repository: "owner/repo".into(),
        number: 42,
        expected_head: "a".repeat(40),
    };
    let RepositoryScreen::Open(snapshot) = &mut session.screen else {
        panic!("expected the open Repository view");
    };
    Arc::make_mut(snapshot).sources = Some(RepositorySources::Worktrees(WorktreeView {
        pull_request: Some(PullRequestForm::Review(Box::new(request.clone()))),
        ..WorktreeView::default()
    }));
    let review = snapshot.comparison.clone();
    session.act(RepositoryAction::DismissPullRequestCheckout);

    let RepositoryScreen::Open(snapshot) = session.screen() else {
        panic!("dismissing the selected pull request closed Repository");
    };
    let Some(RepositorySources::Worktrees(worktrees)) = &snapshot.sources else {
        panic!("dismissing the selected pull request closed Worktrees");
    };
    assert!(worktrees.pull_request.is_none());
    assert_eq!(snapshot.comparison, review);
    assert!(session.pull_request_intent.is_none());
    assert!(session.worktree_request.is_none());
    assert!(session.terminal_opening.is_none());
    // Confirmation from the retired form cannot restart the action.
    session.act(RepositoryAction::CheckoutPullRequest(request));
    assert!(session.worktree_request.is_none());
}
