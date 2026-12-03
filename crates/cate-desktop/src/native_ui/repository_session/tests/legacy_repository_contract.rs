use super::*;
use cate_protocol::RpcError;

#[test]
fn stale_linked_selection_resets_repository_review_to_the_primary_checkout() {
    for code in [RpcErrorCode::Gone, RpcErrorCode::Conflict] {
        let mut session = RepositorySession {
            epoch: Some(EpochId::new("workspace").unwrap()),
            screen: RepositoryScreen::Closed,
            ..RepositorySession::default()
        };
        session.open();
        let linked = WorktreeRepositorySelection {
            registration: FilePath::Utf8("linked".into()),
            observation: "a".repeat(64),
        };
        session.select_checkout(Some(linked.clone()));
        assert_eq!(session.checkout(), Some(&linked));

        let denial = |code| {
            DocumentTransportError::Controller(DocumentConnectionIssue::Remote(RpcError {
                code,
                message: "fixture checkout recovery".into(),
            }))
        };
        assert!(!session.selected_checkout_changed(&denial(RpcErrorCode::Unauthorized)));
        assert_eq!(session.checkout(), Some(&linked));

        assert!(session.selected_checkout_changed(&denial(code)));
        assert!(session.checkout().is_none());
        assert!(matches!(
            session.worktree_request,
            Some(WorktreeRequest::List(Some(_)))
        ));
    }
}
