use cate_protocol::terminal_screen::{MAX_CELLS, Size};
use gpui_kit::{Bounds, Pixels};

// The screen protocol validates these axis limits in Size::cells.
const MAX_ROWS: u16 = 256;
const MAX_COLUMNS: u16 = 512;

/// Fit whole cells inside the pane's padded bounds and report their device pixels.
pub(super) fn fit_size(
    bounds: Bounds<Pixels>,
    advance: Pixels,
    row_height: Pixels,
    padding: Pixels,
    scale_factor: f32,
) -> Option<Size> {
    let padding = f64::from(padding.as_f32());
    let scale = f64::from(scale_factor);
    let advance = f64::from(advance.as_f32());
    let row_height = f64::from(row_height.as_f32());
    let width = f64::from(bounds.size.width.as_f32()) - 2.0 * padding;
    let height = f64::from(bounds.size.height.as_f32()) - 2.0 * padding;
    if !padding.is_finite()
        || padding < 0.0
        || [width, height, advance, row_height, scale]
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
    {
        return None;
    }

    let cols = fit_axis(width, advance, scale, MAX_COLUMNS)?;
    // Keep the fitted width when the total cell limit constrains the height.
    let row_limit = usize::from(MAX_ROWS).min(MAX_CELLS / usize::from(cols));
    let rows = fit_axis(height, row_height, scale, row_limit as u16)?;
    let pixel_width = (f64::from(cols) * advance * scale).round() as u16;
    let pixel_height = (f64::from(rows) * row_height * scale).round() as u16;
    let size = Size {
        rows,
        cols,
        pixel_width,
        pixel_height,
    };
    (pixel_width > 0 && pixel_height > 0 && size.cells().is_some()).then_some(size)
}

fn fit_axis(available: f64, cell: f64, scale: f64, limit: u16) -> Option<u16> {
    let count = (available / cell)
        .min(f64::from(u16::MAX) / (cell * scale))
        .min(f64::from(limit))
        .floor() as u16;
    (count > 0).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, px, size};

    fn pane(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(24.0), px(37.0)), size(px(width), px(height)))
    }

    #[test]
    fn fits_whole_cells_and_reports_only_the_grid_in_device_pixels() {
        assert_eq!(
            fit_size(pane(137.0, 79.0), px(8.5), px(17.0), px(5.0), 2.0),
            Some(Size {
                rows: 4,
                cols: 14,
                pixel_width: 238,
                pixel_height: 136,
            })
        );
    }

    #[test]
    fn a_hidden_or_too_small_pane_does_not_produce_a_resize() {
        assert!(fit_size(pane(19.0, 300.0), px(8.0), px(17.0), px(6.0), 1.0).is_none());
        assert!(fit_size(pane(100.0, 0.0), px(8.0), px(17.0), px(6.0), 1.0).is_none());
        assert!(fit_size(pane(100.0, 80.0), px(8.0), px(17.0), px(6.0), f32::NAN).is_none());
    }

    #[test]
    fn caps_fits_by_axis_cells_and_representable_pixels() {
        let fitted = fit_size(pane(10_000.0, 10_000.0), px(8.0), px(16.0), px(0.0), 1.0).unwrap();
        assert_eq!((fitted.rows, fitted.cols), (32, 512));
        assert_eq!(fitted.cells(), Some(MAX_CELLS));

        let fitted = fit_size(pane(1_000.0, 30_000.0), px(8.0), px(16.0), px(0.0), 1.0).unwrap();
        assert_eq!((fitted.rows, fitted.cols), (131, 125));

        let fitted = fit_size(pane(1_000.0, 30_000.0), px(80.0), px(16.0), px(0.0), 32.0).unwrap();
        assert_eq!((fitted.rows, fitted.cols), (127, 12));
        assert_eq!((fitted.pixel_width, fitted.pixel_height), (30_720, 65_024));

        let fitted = fit_size(pane(10.0, 30_000.0), px(8.0), px(16.0), px(0.0), 1.0).unwrap();
        assert_eq!((fitted.rows, fitted.cols), (256, 1));
    }
}
