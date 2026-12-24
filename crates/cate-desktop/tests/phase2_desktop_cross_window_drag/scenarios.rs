use super::*;

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_claimed_cross_window_drop_commits_one_destination_edit() {
    let result = dock();
    assert_eq!(result["existingDockReceivedPanel"], true, "{result}");
    assert_eq!(
        result["sourceWindowClosedAfterCrossWindowDrop"], true,
        "{result}"
    );
    assert_eq!(result["oneDestinationRevision"], true, "{result}");
}

#[test]
#[cfg_attr(
    not(feature = "signed-native-tests"),
    ignore = "requires the signed desktop fixture and the macOS console"
)]
fn signed_cross_window_terminal_drag_survives_an_unrelated_button_release() {
    let result = run(
        "canvas-move-cross-window-unrelated-release",
        "unrelatedReleasePreservedHeldSource",
    )
    .unwrap();
    assert_eq!(
        result["unrelatedReleasePreservedHeldSource"], true,
        "{result}"
    );
    assert_eq!(result["existingDockReceivedPanel"], true, "{result}");
    assert_eq!(result["oneDestinationRevision"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_lone_tab_previews_its_own_stack_without_a_durable_edit() {
    let result = tabs();
    assert_eq!(result["sameStackPreview"], true, "{result}");
    assert_eq!(result["sameStackNoMutation"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_tab_drop_splits_its_own_stack_at_the_right_edge() {
    let result = tabs();
    assert_eq!(result["splitRightOfSourceStack"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_tab_drop_joins_an_existing_stack_and_activates_the_moved_tab() {
    let result = tabs();
    assert_eq!(result["joinedExistingRightStack"], true, "{result}");
    assert_eq!(result["joinedTabActive"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_dock_tab_released_on_blank_canvas_creates_a_node() {
    assert_eq!(canvas()["dockTabAddedCanvasNode"], true);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_dock_tab_dropped_on_an_existing_mini_dock_joins_its_node() {
    assert_eq!(canvas()["dockTabJoinedCanvasMiniDock"], true);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_canvas_tab_cannot_enter_either_a_mini_dock_or_blank_canvas() {
    let result = run(
        "nested-reject-canvas",
        "canvasRejectedBothMiniDockAndBlankArea",
    )
    .unwrap();
    assert_eq!(
        result["canvasRejectedBothMiniDockAndBlankArea"], true,
        "{result}"
    );
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_three_point_canvas_nudge_has_no_layout_revision() {
    assert_eq!(unit()["exactThreePointNudge"], true);
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_canvas_unit_zoom_drag_writes_one_exact_layout_revision_on_release() {
    let result = unit();
    assert_eq!(result["unitZoomSingleCommit"], true, "{result}");
    assert_eq!(result["zoom"], 1.0, "{result}");
    assert_eq!(result["worldX"], 200.0, "{result}");
    assert_eq!(result["worldY"], 150.0, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_canvas_blur_cancels_the_held_node_and_a_new_drag_recovers() {
    let result = run("canvas-move-legacy-lifecycle", "nativeBlurRestoredNode").unwrap();
    assert_eq!(result["nativeBlurRestoredNode"], true, "{result}");
    assert_eq!(result["nativeButtonlessDragRecovered"], true, "{result}");
    assert_eq!(result["unitZoomSingleCommit"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_grabbing_a_selected_node_moves_the_group_one_offset() {
    let result = group();
    assert_eq!(result["physicalGroupMovedTogether"], true, "{result}");
}

#[test]
#[ignore = "drives a signed app that takes the focus; a driver test replaces it"]
fn signed_selected_nodes_stay_in_their_window_after_release_outside() {
    let result = group();
    assert_eq!(
        result["physicalGroupStayedInOriginalWindow"], true,
        "{result}"
    );
    assert_eq!(result["noFloatingGroupDragSurface"], true, "{result}");
}

#[test]
#[ignore = "gap: signed-cross-window-floating-drag-ghost"]
fn signed_canvas_node_shows_an_outside_ghost_then_detaches_on_release() {
    let result = run("canvas-move-detach", "outsideNodeFloatingGhost").unwrap();
    assert_eq!(result["windowsAfterDetach"], 2, "{result}");
    assert_eq!(result["nodesAfterDetach"], 0, "{result}");
    assert_eq!(result["outsideNodeFloatingGhost"], true, "{result}");
}

#[test]
#[ignore = "gap: signed-cross-window-floating-drag-ghost"]
fn signed_canvas_node_hides_its_outside_ghost_when_the_held_pointer_reenters() {
    let result = run(
        "canvas-move-return-from-outside",
        "outsideGhostClearedOnReturn",
    )
    .unwrap();
    assert_eq!(result["outsideNodeFloatingGhost"], true, "{result}");
    assert_eq!(result["outsideGhostClearedOnReturn"], true, "{result}");
    assert_eq!(result["returnReleaseKeptSource"], true, "{result}");
}

#[test]
#[ignore = "gap: signed-fullscreen-cross-window-drag-retains-source"]
fn signed_fullscreen_canvas_drag_cannot_detach_onto_another_display() {
    let result = run(
        "canvas-move-fullscreen-cross-display",
        "fullscreenCrossDisplayKeptSource",
    )
    .unwrap();
    assert_eq!(result["fullscreenCrossDisplayKeptSource"], true, "{result}");
}

fn tabs() -> &'static Value {
    static WITNESS: OnceLock<Result<Value, String>> = OnceLock::new();
    WITNESS
        .get_or_init(|| run("legacy-dock-tab-gestures", "sameStackPreview"))
        .as_ref()
        .unwrap_or_else(|error| panic!("{error}"))
}

fn canvas() -> &'static Value {
    static WITNESS: OnceLock<Result<Value, String>> = OnceLock::new();
    WITNESS
        .get_or_init(|| run("nested-legacy-canvas-drop", "dockTabAddedCanvasNode"))
        .as_ref()
        .unwrap_or_else(|error| panic!("{error}"))
}

fn unit() -> &'static Value {
    static WITNESS: OnceLock<Result<Value, String>> = OnceLock::new();
    WITNESS
        .get_or_init(|| run("canvas-move-unit", "exactThreePointNudge"))
        .as_ref()
        .unwrap_or_else(|error| panic!("{error}"))
}

fn group() -> &'static Value {
    static WITNESS: OnceLock<Result<Value, String>> = OnceLock::new();
    WITNESS
        .get_or_init(|| run("nested-legacy-group", "physicalGroupMovedTogether"))
        .as_ref()
        .unwrap_or_else(|error| panic!("{error}"))
}
