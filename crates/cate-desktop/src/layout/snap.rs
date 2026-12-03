use cate_model::Rect;

const GRID: f64 = 20.0;

pub fn snap_node_origin(rect: Rect) -> Option<Rect> {
    let snapped = Rect {
        x: grid_coordinate(rect.x),
        y: grid_coordinate(rect.y),
        ..rect
    };
    snapped.is_valid().then_some(snapped)
}

pub(super) fn grid_coordinate(value: f64) -> f64 {
    let units = value / GRID;
    let lower = units.floor();
    // The canvas grid uses ties toward positive infinity, including for
    // negative coordinates.
    (if units - lower >= 0.5 {
        lower + 1.0
    } else {
        lower
    }) * GRID
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_origin_snaps_to_the_nearest_twenty_unit_grid() {
        let rect = Rect {
            x: 11.0,
            y: 9.0,
            width: 125.0,
            height: 55.0,
        };
        assert_eq!(
            snap_node_origin(rect),
            Some(Rect {
                x: 20.0,
                y: 0.0,
                ..rect
            })
        );
        assert_eq!(
            snap_node_origin(Rect {
                x: 250.0,
                y: 175.0,
                ..rect
            }),
            Some(Rect {
                x: 260.0,
                y: 180.0,
                ..rect
            })
        );
    }

    #[test]
    fn negative_grid_coordinates_and_ties_match_the_canvas_grid() {
        let rect = Rect {
            x: -25.0,
            y: -31.0,
            width: 125.0,
            height: 55.0,
        };
        assert_eq!(
            snap_node_origin(rect),
            Some(Rect {
                x: -20.0,
                y: -40.0,
                ..rect
            })
        );
        assert_eq!(grid_coordinate(-30.0), -20.0);
    }
}
