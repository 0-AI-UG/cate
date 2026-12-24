use super::*;

fn control(x: f32, y: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(28.0), px(28.0)))
}

fn placed(at: (f32, f32), label: (f32, f32), side: Side) -> (f32, f32) {
    let label = size(px(label.0), px(label.1));
    let window = size(px(800.0), px(600.0));
    let at = place(control(at.0, at.1), label, side, window, 1.0);
    (at.x.as_f32(), at.y.as_f32())
}

#[test]
fn a_label_is_centred_beside_its_control() {
    let label = (60.0, 20.0);
    for (side, at) in [
        (Side::Top, (384.0, 276.0)),
        (Side::Bottom, (384.0, 332.0)),
        (Side::Left, (334.0, 304.0)),
        (Side::Right, (434.0, 304.0)),
    ] {
        assert_eq!(placed((400.0, 300.0), label, side), at, "{side:?}");
    }
}

#[test]
fn a_label_takes_the_other_side_only_where_that_one_has_room() {
    let label = (60.0, 20.0);
    assert_eq!(placed((400.0, 4.0), label, Side::Top), (384.0, 36.0));
    assert_eq!(placed((400.0, 570.0), label, Side::Bottom), (384.0, 546.0));
    assert_eq!(placed((4.0, 300.0), label, Side::Left), (38.0, 304.0));
    assert_eq!(placed((768.0, 300.0), label, Side::Right), (702.0, 304.0));
    // Room on neither side: it stays, moved into the window.
    assert_eq!(
        placed((400.0, 300.0), (60.0, 400.0), Side::Top),
        (384.0, 8.0)
    );
}

#[test]
fn a_label_stays_inside_every_edge_of_the_window() {
    let label = (300.0, 20.0);
    for x in [0.0, 400.0, 772.0] {
        for y in [0.0, 300.0, 572.0] {
            for side in [Side::Top, Side::Bottom, Side::Left, Side::Right] {
                let (left, top) = placed((x, y), label, side);
                assert!(left >= 8.0 && left + 300.0 <= 792.0, "{x} {y} {side:?}");
                assert!(top >= 8.0 && top + 20.0 <= 592.0, "{x} {y} {side:?}");
            }
        }
    }
}
