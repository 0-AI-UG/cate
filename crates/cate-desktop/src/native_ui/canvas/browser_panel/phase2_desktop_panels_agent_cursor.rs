use super::*;
use gpui_kit::point;

#[test]
fn a_half_scale_browser_frame_maps_the_cursor_point_to_the_exact_guest_pixel() {
    let page = PageGeometry::fitted(
        Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(100.0), px(60.0)),
        },
        size(160, 120),
    );
    let origin = page.bounds.origin;
    assert_eq!(origin, point(px(20.0), px(20.0)));
    assert_eq!(page.bounds.size, size(px(80.0), px(60.0)));
    assert_eq!(
        page.position(origin + point(px(40.0), px(30.0))),
        Some((80, 60))
    );
}
