use super::{DockDropTarget, DockId, PanelDrop, Rect, dock_drop_indicator_rect, intersect};
use cate_model::Side;

#[test]
fn the_left_split_indicator_cannot_paint_on_the_sidebars_side_of_the_canvas_boundary() {
    let target = Rect {
        x: 110.0,
        y: 420.0,
        width: 640.0,
        height: 400.0,
    };
    let canvas = Rect {
        x: 260.0,
        y: 0.0,
        width: 1140.0,
        height: 850.0,
    };
    let mut drop = PanelDrop {
        stack_rect: target,
        clip: Some(canvas),
        target: DockDropTarget::Split {
            stack: DockId::new("target-stack").unwrap(),
            side: Side::Left,
        },
        panels: vec![],
        window: None,
    };
    let indicator = dock_drop_indicator_rect(&drop, 26.0)
        .expect("the visible part of the left split still paints");
    assert_eq!(
        indicator,
        Rect {
            x: 260.0,
            y: 420.0,
            width: 170.0,
            height: 400.0
        }
    );

    // Hit testing already trims a partly covered target. Its indicator also
    // stays within the Canvas when the stack starts at the sidebar boundary.
    drop.stack_rect = intersect(target, canvas).unwrap();
    let indicator = dock_drop_indicator_rect(&drop, 26.0).unwrap();
    assert_eq!(indicator.x, canvas.x);
    assert!(indicator.x + indicator.width <= canvas.x + canvas.width);
}
