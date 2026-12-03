use super::{TabContext, TabMenuItem, menu_groups};
use cate_model::PanelKind;

#[test]
#[ignore = "gap: canvas-close-confirmation"]
fn the_only_canvas_has_a_close_command_available_from_its_native_tab() {
    let canvas = TabContext {
        kind: PanelKind::Canvas,
        editable: true,
        placed: true,
        on_canvas: false,
        dock_beside_canvas: true,
        in_multi_selection: false,
    };
    let commands = menu_groups(canvas)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    assert!(
        commands.contains(&TabMenuItem::Rename),
        "the canvas tab is live"
    );
    assert!(
        commands.contains(&TabMenuItem::Close),
        "the last canvas's tab does not expose a Close action to start single-destination confirmation"
    );
}
