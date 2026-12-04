use super::*;
use cate_model::Dock;

#[test]
fn detached_tab_drop_appears_only_inside_the_current_destination_dock() {
    let destination = WindowId::new("destination-window").unwrap();
    let panel = PanelId::new("dragged-terminal").unwrap();
    let prior = DockId::new("source-stack").unwrap();
    let stack = DockId::new("destination-stack").unwrap();
    let existing = PanelId::new("destination-terminal").unwrap();
    let dock = Dock::Stack {
        id: stack.clone(),
        panels: vec![existing.clone()],
    };
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        width: 400.0,
        height: 600.0,
    };
    let source = DropSource {
        panel: &panel,
        stack: &prior,
        node: None,
        whole_node: false,
        canvas_panel: false,
    };

    let outside = Point { x: -50.0, y: 10.0 };
    let tab_bar = Point { x: 120.0, y: 15.0 };
    assert!(detached_dock_drop(&destination, Some(&dock), frame, outside, source).is_none());
    let entered = detached_dock_drop(&destination, Some(&dock), frame, tab_bar, source).unwrap();
    assert_eq!(entered.window, Some(destination.clone()));
    assert_eq!(entered.target, DockDropTarget::Tab { stack });
    assert_eq!(entered.panels, [existing]);
    assert_eq!(entered.stack_rect, frame);

    // The drop is resolved again on release; a retired dock cannot accept it.
    assert!(detached_dock_drop(&destination, None, frame, tab_bar, source).is_none());
    assert!(detached_dock_drop(&destination, Some(&dock), frame, outside, source).is_none());
}
