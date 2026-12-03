use super::intersecting_cells;

#[test]
#[ignore = "gap: terminal-grid-shrink-to-panel"]
fn oversized_terminal_grid_keeps_all_rows_and_columns_in_the_painted_panel() {
    let rows = 24;
    let columns = 80;
    let advance = 8.0;
    let row_height = 16.0;
    let paint = |width, height| {
        (
            intersecting_cells(0.0, width, advance, columns),
            intersecting_cells(0.0, height, row_height, rows),
        )
    };

    let width_bound = paint(320.0, 384.0);
    let height_bound = paint(640.0, 192.0);
    assert_eq!(
        [width_bound, height_bound],
        [(0..80, 0..24), (0..80, 0..24)],
        "the existing grid needs proportional scaling; clipping hides whole rows or columns"
    );
}

#[test]
fn a_small_terminal_grid_paints_only_its_existing_rows_and_columns() {
    let rows = intersecting_cells(0.0, 384.0, 16.0, 12);
    let columns = intersecting_cells(0.0, 640.0, 8.0, 40);
    assert_eq!((columns, rows), (0..40, 0..12));
}
