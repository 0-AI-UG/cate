use super::{PADDING, grid_scale, intersecting_cells};

#[test]
fn oversized_terminal_grid_keeps_all_rows_and_columns_in_the_painted_panel() {
    let rows = 24;
    let columns = 80;
    let advance = 8.0;
    let row_height = 16.0;
    let paint = |width: f32, height: f32| {
        let (scale, down) = grid_scale(
            (width + 2.0 * PADDING, height + 2.0 * PADDING),
            (columns, rows),
            (advance, row_height),
            1.0,
            false,
        );
        assert_eq!(scale, down);
        (
            scale,
            intersecting_cells(0.0, width, advance * scale, columns),
            intersecting_cells(0.0, height, row_height * scale, rows),
        )
    };

    let width_bound = paint(320.0, 384.0);
    let height_bound = paint(640.0, 192.0);
    assert_eq!(
        [width_bound, height_bound],
        [(0.5, 0..80, 0..24), (0.5, 0..80, 0..24)],
        "the existing grid scales down proportionally instead of clipping rows or columns"
    );
}

#[test]
fn a_small_terminal_grid_paints_only_its_existing_rows_and_columns() {
    let scale = |zoom| grid_scale((652.0, 396.0), (40, 12), (8.0, 16.0), zoom, false);
    assert_eq!(scale(1.0), (1.0, 1.0));
    assert_eq!(scale(0.5), (0.5, 0.5), "the canvas zoom scales it");
    let rows = intersecting_cells(0.0, 384.0, 16.0, 12);
    let columns = intersecting_cells(0.0, 640.0, 8.0, 40);
    assert_eq!((columns, rows), (0..40, 0..12));
}

#[test]
fn a_status_line_squeezes_only_the_rows_of_a_grid_fitted_to_the_panel() {
    // 80 by 24 cells with two rows of height taken from the screen.
    let room = (640.0 + 2.0 * PADDING, 352.0 + 2.0 * PADDING);
    let scale = |fitted| grid_scale(room, (80, 24), (8.0, 16.0), 1.0, fitted);
    let (across, down) = scale(true);
    assert_eq!(across, 1.0);
    assert!((down - 22.0 / 24.0).abs() < 1e-6);
    assert_eq!(scale(false), (down, down));
}
