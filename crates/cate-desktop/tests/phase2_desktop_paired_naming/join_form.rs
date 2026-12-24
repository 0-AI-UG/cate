use super::*;

#[tokio::test]
#[ignore = "gap: signed-inline-join-prefill"]
async fn signed_join_form_uses_prefilled_code_and_selects_the_exact_workspace() {
    let result = run_native("join-success").await;
    assert_eq!(result["joined"], true, "{result}");
    assert_eq!(result["pickerClosed"], true, "{result}");
    assert_eq!(result["initialFieldPrefilled"], true, "{result}");
}

#[tokio::test]
#[ignore = "gap: signed-inline-join-pending-code-retention"]
async fn signed_join_form_keeps_pending_and_failed_code_available_for_retry() {
    let result = run_native("join-pending").await;
    assert_eq!(result["malformedErrorVisible"], true, "{result}");
    assert_eq!(result["failureErrorVisible"], true, "{result}");
    assert_eq!(result["sameRowWhilePending"], true, "{result}");
    assert_eq!(result["pendingFieldDisabled"], true, "{result}");
    assert_eq!(result["retainedCodeAfterFailure"], true, "{result}");
}

#[tokio::test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
async fn signed_join_form_back_closes_join_and_leaves_the_workspace_picker_available() {
    let result = run_native("join-cancel").await;
    assert_eq!(result["pickerRestored"], true, "{result}");
    assert_eq!(result["samePickerWindow"], true, "{result}");
    assert_eq!(result["joinStillVisible"], false, "{result}");
}
