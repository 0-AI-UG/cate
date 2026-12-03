use super::{
    Operation, Placement, PlacementTarget, Rect, WindowId, apply, canvas, dock, node, panel,
    terminals_on_canvas,
};

#[test]
fn detaching_a_terminal_retires_its_canvas_node_and_creates_only_its_new_window() {
    let mut document = terminals_on_canvas();
    let terminal = panel("a");
    let host = WindowId::new("detached-terminal").unwrap();
    let stack = dock("detached-stack");
    let original = document.clone();
    apply(
        &mut document,
        Operation::MovePanel {
            id: terminal.clone(),
            target: PlacementTarget::Window {
                window: host.clone(),
                stack: stack.clone(),
            },
        },
    );

    assert_eq!(
        document.placements().unwrap()[&terminal],
        Placement::Window {
            window: host.clone(),
            stack,
            index: 0,
        }
    );
    assert_eq!(document.windows.len(), original.windows.len() + 1);
    assert_eq!(
        document.windows[&WindowId::main()],
        original.windows[&WindowId::main()]
    );
    assert!(document.windows[&host].dock.is_some());
    assert_eq!(document.panels, original.panels);
    assert!(
        !document.canvases[&canvas()]
            .nodes
            .contains_key(&node("source"))
    );
    assert_eq!(
        document.canvases[&canvas()].nodes[&node("target")],
        original.canvases[&canvas()].nodes[&node("target")]
    );
}

#[test]
fn a_canvas_geometry_edit_leaves_the_terminal_in_its_original_host() {
    let mut document = terminals_on_canvas();
    let original = document.clone();
    let source = node("source");
    let original_rect = document.canvases[&canvas()].nodes[&source].rect;
    let moved = Rect {
        x: original_rect.x + 200.0,
        y: original_rect.y + 150.0,
        ..original_rect
    };
    apply(
        &mut document,
        Operation::CompareNodeRect {
            canvas: canvas(),
            node: source.clone(),
            expected: original_rect,
            replacement: moved,
        },
    );
    assert_eq!(document.windows, original.windows);
    assert_eq!(
        document.placements().unwrap(),
        original.placements().unwrap()
    );
    assert_eq!(document.canvases[&canvas()].nodes[&source].rect, moved);
}
