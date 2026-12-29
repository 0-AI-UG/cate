//! Pure dock geometry and drag-and-drop rules shared by the canvas and window
//! docks. Rectangles here are in whatever space the caller lays out in; the
//! desktop passes logical screen points.

mod areas;
mod curve;
mod dock_frames;
mod drop;
mod geometry;
mod minimap;
mod model;
mod placement;
mod terminal_grid;

pub use areas::{area_at, area_chain, area_of_rect, is_within_area, largest_first, parent_area};
pub use curve::{ConnectionCurve, PAIR_BEND, area_port, beside, normal, opposite};
pub use dock_frames::{
    DockFrames, SPLIT_DIVIDER, SplitHandle, StackFrame, can_split_stack, dock_frames,
    dock_frames_with, resize_split,
};
pub use drop::{
    DockDropTarget, DropEdge, DropSource, DropStack, TAB_BAR_DROP_HINT, WINDOW_EDGE_STRIP,
    drop_indicator, drop_placement, resolve_dock_drop, resolve_drop_edge, resolve_window_edge,
    window_edge_drop,
};
pub use minimap::Minimap;
pub use model::PlacementSource;
pub use placement::{
    CanvasSpace, MAX_PLACEMENTS, PLACEMENT_GAP, PlacementContext, PlacementHints, PlacementPlan,
    RegionGrowth, Spot, best_spot, find_free_position, new_node_spot, nudge_to_free,
    plan_placement, recommend_placements,
};
pub use terminal_grid::{NODE_GRAB_STRIP, NODE_TAB_BAR, canvas_grid};

/// Distance between canvas grid lines, in canvas units.
pub const CANVAS_GRID_SIZE: f64 = 20.0;
/// The smallest on-screen grid step before the step doubles.
const MIN_SCREEN_GRID_STEP: f64 = 16.0;

/// The on-screen grid step at `zoom`: the canvas step doubles while it would
/// draw closer than 16 points, so a distant zoom keeps a readable grid.
pub fn grid_screen_step(zoom: f64) -> Option<f64> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let mut step = CANVAS_GRID_SIZE;
    while step * zoom < MIN_SCREEN_GRID_STEP {
        step *= 2.0;
    }
    Some(step * zoom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_step_doubles_until_readable() {
        assert_eq!(grid_screen_step(1.0), Some(20.0));
        assert_eq!(grid_screen_step(2.0), Some(40.0));
        // 20 * 0.5 = 10 < 16, so 40 * 0.5 = 20.
        assert_eq!(grid_screen_step(0.5), Some(20.0));
        assert_eq!(grid_screen_step(0.1), Some(16.0));
        assert_eq!(grid_screen_step(0.0), None);
        assert_eq!(grid_screen_step(f64::NAN), None);
    }
}
