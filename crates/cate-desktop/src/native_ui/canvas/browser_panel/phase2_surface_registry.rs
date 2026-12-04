use super::*;
use crate::native_ui::canvas::scene_rect;
use cate_desktop::CanvasViewport;
use cate_model::{Point as CanvasPoint, Rect};
use gpui_kit::point;

#[test]
fn browser_geometry_follows_repeated_canvas_pan_and_zoom_with_a_fixed_guest_viewport() {
    let origin = CanvasPoint { x: 0.0, y: 0.0 };
    let camera = CanvasViewport::new(origin, 1.0, 200.0, 150.0).unwrap();
    let half = camera.zoom_at(origin, 0.5).unwrap();
    let panned = half.pan_by(CanvasPoint { x: -25.0, y: 5.0 }).unwrap();
    let zoomed = panned.zoom_at(origin, 2.0).unwrap();
    let node = Rect {
        x: 40.0,
        y: 30.0,
        width: 80.0,
        height: 40.0,
    };
    let target = BrowserTarget {
        attachment: 4,
        panel: PanelId::new("canvas-browser").unwrap(),
        tab: 1,
        navigation: 1,
        viewport: BrowserViewport::Custom {
            width: 800,
            height: 400,
        },
    };
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let demand = visual.measure(&target, Some((800, 400))).unwrap();
    for (camera, expected) in [
        (camera, (40.0, 30.0, 80.0, 40.0)),
        (half, (20.0, 15.0, 40.0, 20.0)),
        (panned, (-5.0, 20.0, 40.0, 20.0)),
        (zoomed, (-20.0, 80.0, 160.0, 80.0)),
    ] {
        let scene = scene_rect(camera, node, 200.0, 150.0).unwrap();
        assert_eq!((scene.x, scene.y, scene.width, scene.height), expected);
        let (x, y, width, height) = expected;
        let measured = physical_viewport(
            target.viewport,
            width as f32,
            height as f32,
            2.0,
            (0.0, 0.0),
        );
        assert_eq!(visual.measure(&target, measured).as_ref(), Some(&demand));
        let page = PageGeometry::fitted(
            Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(width as f32), px(height as f32)),
            },
            size(demand.width, demand.height),
        );
        let middle = point(px((x + width / 2.0) as f32), px((y + height / 2.0) as f32));
        assert_eq!(page.position(middle), Some((400, 200)));
        assert_eq!(page.position(point(px((x + width) as f32), middle.y)), None);
        assert_eq!(page.position(point(middle.x, px((y - 1.0) as f32))), None);
    }
}

#[test]
fn hiding_a_focused_browser_retires_its_input_before_remounting_the_same_guest_size() {
    let target = BrowserTarget {
        attachment: 5,
        panel: PanelId::new("focused-browser").unwrap(),
        tab: 3,
        navigation: 7,
        viewport: BrowserViewport::Mobile,
    };
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let fixed = |width, height| physical_viewport(target.viewport, width, height, 2.0, (0.0, 0.0));
    let original = visual.measure(&target, fixed(120.0, 210.0)).unwrap();
    visual.focused_generation = Some(original.generation);
    visual.pressed_generation = Some(original.generation);
    visual.keyboard_focus = Some(Arc::new(BrowserKeyboardFocus::new()));
    assert!(visual.measure(&target, fixed(0.0, 210.0)).is_none());
    assert!(visual.focused_generation.is_none());
    assert!(visual.keyboard_focus.is_none());
    assert!(!visual.take_primary_press(original.generation));
    let restored = visual.measure(&target, fixed(500.0, 600.0)).unwrap();
    assert_ne!(original.generation, restored.generation);
    assert_eq!(
        BrowserCanvasDemand {
            generation: restored.generation,
            ..original
        },
        restored
    );
    assert_eq!((restored.width, restored.height), (390, 844));
    assert!(visual.focused_generation.is_none());
}
