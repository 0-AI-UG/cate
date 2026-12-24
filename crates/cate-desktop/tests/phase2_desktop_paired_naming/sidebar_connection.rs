use super::*;
use cate_desktop::{DesktopWorkspaces, SelectedWorkspaceProgress};
use cate_protocol::pairing::DirectInvitation;
use std::num::NonZeroU64;
use tokio::sync::OnceCell;

pub(super) async fn open_saved_sidebar_fixture(
    workspaces: &DesktopWorkspaces,
    invitation: &DirectInvitation,
    expected: &DesktopWorkspace,
) {
    let mut navigation = workspaces.navigation().await.unwrap();
    let window = NonZeroU64::MIN;
    navigation.open_window(window, None).unwrap();
    let opening = navigation.begin_workspace_open(window).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut opening = opening
        .join_direct(workspaces, invitation.clone(), deadline)
        .await
        .unwrap();
    timeout(Duration::from_secs(8), async {
        loop {
            if let Some(prompt) = opening.trust_prompt() {
                opening.answer_trust(prompt, false).unwrap();
            }
            if let SelectedWorkspaceProgress::HistoryRecorded(result) =
                opening.step(workspaces.host()).await.unwrap().unwrap()
            {
                result.unwrap();
                let connection = opening.take_connection().unwrap();
                assert_eq!(&connection.location(), expected);
                return;
            }
        }
    })
    .await
    .expect("the private Direct target must synchronize before taking it offline");
    assert_eq!(
        workspaces.history().list().await.unwrap().sidebar,
        std::slice::from_ref(expected)
    );
    assert!(navigation.close_window(window));
}

pub(super) async fn remember_local(workspaces: &DesktopWorkspaces, folder: &Path) {
    let mut opening = Box::pin(workspaces.open(folder)).await.unwrap();
    timeout(Duration::from_secs(8), async {
        loop {
            let client = opening.client_mut().unwrap();
            if client
                .session()
                .trust()
                .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            {
                client.decide_trust(false).unwrap();
            }
            if let SelectedWorkspaceProgress::HistoryRecorded(result) =
                opening.step(workspaces.host()).await.unwrap()
            {
                assert!(result.unwrap());
                return;
            }
        }
    })
    .await
    .expect("the private local sidebar fixture must synchronize before starting the desktop");
}

#[tokio::test]
#[ignore = "gap: desktop-sidebar-delete-selected-workspaces"]
async fn signed_sidebar_delete_closes_only_the_selected_rows_and_shows_the_next_workspace() {
    let result = run_native("sidebar-bulk-delete").await;
    assert_eq!(result["closedSelectedRows"], true, "{result}");
    assert_eq!(result["selectedNextWorkspace"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-sidebar-connected-expand-toggle"]
async fn signed_connected_sidebar_workspace_has_an_expand_toggle() {
    let result = observe_sidebar().await;
    assert_eq!(result["connectedTreeVisible"], true, "{result}");
    assert_eq!(result["expandRevealsCanvas"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-sidebar-offline-status-dot"]
async fn signed_offline_sidebar_status_button_opens_the_saved_workspace() {
    let result = observe_sidebar().await;
    assert_eq!(result["offlineRowOpensTarget"], true, "{result}");
    assert_eq!(result["offlineStatusDot"], true, "{result}");
    assert_eq!(result["offlineStatusHelp"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-sidebar-connecting-only-status-pulse"]
async fn signed_sidebar_connection_indicator_distinguishes_connecting_from_offline_retry() {
    let result = observe_sidebar().await;
    assert_eq!(result["connectingScreenVisible"], true, "{result}");
    assert_eq!(result["retryReopensConnection"], true, "{result}");
    assert_eq!(result["openingSidebarVisible"], true, "{result}");
    assert_eq!(result["connectingStatusDot"], true, "{result}");
    assert_eq!(result["offlineStatusDot"], true, "{result}");
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn signed_sidebar_row_opens_an_unreachable_paired_workspace_and_retry_reopens_it() {
    let result = observe_sidebar().await;
    assert_eq!(result["connectedTreeVisible"], true, "{result}");
    assert_eq!(result["offlineRowOpensTarget"], true, "{result}");
    assert_eq!(result["connectingScreenVisible"], true, "{result}");
    assert_eq!(result["retryReopensConnection"], true, "{result}");
}

async fn observe_sidebar() -> &'static Value {
    static RESULT: OnceCell<Result<Value, tokio::task::JoinError>> = OnceCell::const_new();
    RESULT
        .get_or_init(|| async {
            tokio::task::spawn_blocking(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(run_native("sidebar-connection"))
            })
            .await
        })
        .await
        .as_ref()
        .expect("the shared signed sidebar scenario failed")
}
