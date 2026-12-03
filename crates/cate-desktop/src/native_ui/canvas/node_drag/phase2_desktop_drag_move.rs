use super::{
    CanvasViewport, DragPreview, Point, Rect, Request, point, px, tests::single_node_drag,
};

fn assert_move(zoom: f64, screen: (f32, f32), world: (f64, f64)) {
    let mut drag = single_node_drag();
    drag.expected = Rect {
        x: 400.0,
        y: 300.0,
        ..drag.expected
    };
    drag.viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, zoom, 1040.0, 700.0).unwrap();
    let expected = drag.expected;
    let cursor = drag.start + point(px(screen.0), px(screen.1));
    let preview = drag
        .target(cursor, false)
        .expect("motion exceeds the drag slop");
    let DragPreview::Single(replacement) = preview else {
        panic!("one terminal node should move");
    };
    assert_eq!(
        replacement,
        Rect {
            x: expected.x + world.0,
            y: expected.y + world.1,
            ..expected
        }
    );
    let folder = cate_desktop::DesktopWorkspace::Direct { scope: [1; 32] };
    let Request::EditCanvasGeometry { change, .. } = drag.request(folder, preview) else {
        panic!("one terminal move should publish one geometry change");
    };
    assert_eq!(change.expected, expected);
    assert_eq!(change.replacement, replacement);
    assert!(change.resize.is_none());
}

#[test]
fn terminal_node_drag_at_unit_zoom_commits_the_screen_delta() {
    assert_move(1.0, (200.0, 150.0), (200.0, 150.0));
}

#[test]
fn terminal_node_drag_at_half_zoom_doubles_the_screen_delta() {
    assert_move(0.5, (100.0, 60.0), (200.0, 120.0));
}

#[test]
fn terminal_node_drag_at_double_zoom_halves_the_negative_screen_delta() {
    assert_move(2.0, (-200.0, -100.0), (-100.0, -50.0));
}

#[test]
fn two_points_right_and_one_point_down_remain_inside_the_node_drag_dead_zone() {
    let mut drag = single_node_drag();
    let cursor = drag.start + point(px(2.0), px(1.0));
    assert!(drag.target(cursor, false).is_none());
    assert!(!drag.started);
    assert!(drag.replacement.is_none());
}
