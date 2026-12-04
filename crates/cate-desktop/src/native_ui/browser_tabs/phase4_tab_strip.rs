use super::tab_strip_gap_can_start_drag;
use gpui_kit::{Bounds, point, px, size};

#[test]
fn pressing_the_nested_close_control_does_not_arm_overflow_drag() {
    let chip = Bounds {
        origin: point(px(150.0), px(0.0)),
        size: size(px(120.0), px(24.0)),
    };
    let close_icon = point(px(255.0), px(12.0));
    let offset = point(px(-40.0), px(0.0));

    assert!(chip.contains(&close_icon));
    assert!(!tab_strip_gap_can_start_drag(
        close_icon + offset,
        offset,
        px(300.0),
        [Some(chip)].into_iter(),
    ));
}
