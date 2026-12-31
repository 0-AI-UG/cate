use super::{super::camera::Camera, *};

#[test]
fn cancelling_placement_restores_the_original_camera_only_for_its_canvas() {
    let original = CanvasId::new("original-canvas").unwrap();
    let other = CanvasId::new("other-canvas").unwrap();
    let saved = Place::Camera(Camera {
        origin: Point { x: 33.0, y: 44.0 },
        zoom: 1.7,
    });
    let picker = || PendingPlacement {
        subject: Subject::Panel {
            definition: &cate_model::TERMINAL_DEFINITION,
            fields: BTreeMap::new(),
            worktree: StartsIn::Picked(None),
            submit: Box::new(|_, _| panic!("a cancelled picker must not create a panel")),
        },
        canvas: original.clone(),
        selected: CanvasThings::default(),
        scene: (800.0, 600.0),
        candidates: vec![
            Rect {
                x: 1000.0,
                y: 1200.0,
                width: 400.0,
                height: 300.0,
            }
            .into(),
        ],
        hovered: None,
        area_taken: false,
        existing: None,
        free: None,
        camera: saved,
        wants_keys: true,
        _keys: None,
    };

    assert_eq!(picker().cancelled_camera(Some(&original)), Some(saved));
    assert_eq!(picker().cancelled_camera(Some(&other)), None);
    assert_eq!(picker().cancelled_camera(None), None);
}
