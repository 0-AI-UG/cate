use cate_model::{
    PanelSize, Point, Rect,
    canvas::{
        self, CANVAS_GRID_SIZE, CanvasSpace, MAX_PLACEMENTS, PlacementContext, PlacementPlan,
    },
};

fn plan_placement(
    nodes: &[Rect],
    size: PanelSize,
    context: PlacementContext,
    spots: usize,
) -> PlacementPlan {
    canvas::plan_placement(&CanvasSpace::of(nodes), size, &context, spots)
}

fn recommend_placements(
    nodes: &[Rect],
    size: PanelSize,
    context: PlacementContext,
    max: usize,
) -> Vec<Rect> {
    let spots = canvas::recommend_placements(&CanvasSpace::of(nodes), size, &context, max);
    spots.into_iter().map(|spot| spot.rect).collect()
}

fn find_free_position(nodes: &[Rect], beside: Option<Rect>, size: PanelSize) -> Point {
    canvas::find_free_position(&CanvasSpace::of(nodes), beside, size, None)
}

fn nudge_to_free(nodes: &[Rect], size: PanelSize, desired: Point) -> Point {
    canvas::nudge_to_free(&CanvasSpace::of(nodes), size, desired)
}

const TERMINAL: PanelSize = size(640.0, 400.0);
const EDITOR: PanelSize = size(600.0, 500.0);
const VIEW: Rect = rect(0.0, 0.0, 1200.0, 800.0);
const LARGE_VIEW: Rect = rect(0.0, 0.0, 4000.0, 4000.0);

const fn size(width: f64, height: f64) -> PanelSize {
    PanelSize { width, height }
}

const fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn origin(rect: Rect) -> Point {
    point(rect.x, rect.y)
}

fn center(rect: Rect) -> Point {
    point(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
}

fn dimensions(rect: Rect) -> PanelSize {
    size(rect.width, rect.height)
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn inflated(rect: Rect, margin: f64) -> Rect {
    Rect {
        x: rect.x - margin,
        y: rect.y - margin,
        width: rect.width + 2.0 * margin,
        height: rect.height + 2.0 * margin,
    }
}

fn assert_grid(point: Point) {
    assert_eq!(point.x % CANVAS_GRID_SIZE, 0.0, "{point:?}");
    assert_eq!(point.y % CANVAS_GRID_SIZE, 0.0, "{point:?}");
}

fn assert_clear(results: &[Rect], nodes: &[Rect], margin: f64) {
    for (index, &result) in results.iter().enumerate() {
        for &other in nodes.iter().chain(&results[..index]) {
            assert!(
                !intersects(inflated(result, margin), other),
                "{result:?} intersects {other:?}"
            );
        }
    }
}

fn anchored(view: Rect, x: f64, y: f64) -> PlacementContext {
    PlacementContext {
        view: Some(view),
        anchor: Some(point(x, y)),
        ..Default::default()
    }
}

#[test]
fn placement_plan_centers_empty_canvases_and_uses_the_fixed_unmeasured_origin() {
    for spots in [6, 1] {
        let context = PlacementContext {
            view: Some(VIEW),
            ..Default::default()
        };
        assert_eq!(
            plan_placement(&[], TERMINAL, context.clone(), spots),
            PlacementPlan::Place(rect(280.0, 200.0, 640.0, 400.0).into()),
        );
        let unmeasured = PlacementContext {
            view: Some(rect(0.0, 0.0, 0.0, 0.0)),
            ..context
        };
        assert_eq!(
            plan_placement(&[], TERMINAL, unmeasured, spots),
            PlacementPlan::Place(rect(100.0, 100.0, 640.0, 400.0).into()),
        );
    }
}

#[test]
fn placement_plan_offers_ranked_choices_or_places_directly() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(VIEW),
        ..Default::default()
    };
    assert_eq!(
        plan_placement(&nodes, TERMINAL, context.clone(), 6),
        PlacementPlan::Pick(
            recommend_placements(&nodes, TERMINAL, context.clone(), MAX_PLACEMENTS)
                .into_iter()
                .map(Into::into)
                .collect()
        ),
    );
    assert_eq!(
        plan_placement(&nodes, TERMINAL, context, 1),
        PlacementPlan::Place(rect(0.0, 440.0, 640.0, 400.0).into()),
    );
}

#[test]
fn empty_picker_ranks_centered_default_compact_and_large_sizes() {
    let options = recommend_placements(&[], TERMINAL, anchored(VIEW, 600.0, 400.0), 6);
    assert_eq!(
        options,
        [
            rect(280.0, 200.0, 640.0, 400.0),
            rect(280.0, 640.0, 420.0, 260.0),
            rect(960.0, 200.0, 900.0, 560.0),
        ]
    );
}

#[test]
fn empty_picker_falls_back_to_view_center_or_fixed_origin() {
    for (view, expected) in [
        (Some(VIEW), point(280.0, 200.0)),
        (Some(rect(0.0, 0.0, 0.0, 0.0)), point(100.0, 100.0)),
        (None, point(100.0, 100.0)),
    ] {
        let context = PlacementContext {
            view,
            ..Default::default()
        };
        let options = recommend_placements(&[], TERMINAL, context, 6);
        assert_eq!(origin(options[0]), expected);
    }
}

#[test]
fn focused_picker_keeps_grid_spacing_and_ranks_nearest_first() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(rect(-1500.0, -1200.0, 4000.0, 3000.0)),
        ..Default::default()
    };
    let options = recommend_placements(&nodes, TERMINAL, context, 6);
    assert!((3..=6).contains(&options.len()));
    assert_clear(&options, &nodes, 39.0);
    let distance = |option| {
        let center = center(option);
        (center.x - 320.0).hypot(center.y - 200.0)
    };
    for &option in &options {
        assert_grid(origin(option));
    }
    for pair in options.windows(2) {
        assert!(distance(pair[0]) <= distance(pair[1]));
    }
}

#[test]
fn unfocused_picker_ranks_the_central_hole_by_cursor_anchor() {
    let nodes = [
        rect(0.0, 0.0, 640.0, 400.0),
        rect(1360.0, 0.0, 640.0, 400.0),
        rect(0.0, 880.0, 640.0, 400.0),
        rect(1360.0, 880.0, 640.0, 400.0),
    ];
    let context = anchored(rect(0.0, 0.0, 2200.0, 1400.0), 1000.0, 640.0);
    let options = recommend_placements(&nodes, TERMINAL, context, 6);
    let closest = center(options[0]);
    assert!((closest.x - 1000.0).abs() < 0.5);
    assert!((closest.y - 640.0).abs() < 0.5);
    assert_clear(&options, &nodes, 0.0);
}

#[test]
fn crowded_grid_spills_into_open_space_without_collisions() {
    let nodes = [0.0, 480.0]
        .into_iter()
        .flat_map(|y| {
            [0.0, 720.0, 1440.0]
                .into_iter()
                .map(move |x| rect(x, y, 640.0, 400.0))
        })
        .collect::<Vec<_>>();
    let context = anchored(rect(0.0, 0.0, 2200.0, 1000.0), 1100.0, 500.0);
    let options = recommend_placements(&nodes, TERMINAL, context, 6);
    assert!(!options.is_empty());
    assert_clear(&options, &nodes, 0.0);
    for option in options {
        assert_grid(origin(option));
    }
}

#[test]
fn panning_away_recommends_at_the_new_view_center() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(rect(10000.0, 0.0, 1200.0, 800.0)),
        ..Default::default()
    };
    let options = recommend_placements(&nodes, TERMINAL, context, 6);
    assert_eq!(origin(options[0]), point(10280.0, 200.0));
    assert_clear(&options, &nodes, 0.0);
}

#[test]
fn placement_limit_is_observed() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(VIEW),
        ..Default::default()
    };
    assert!((1..=2).contains(&recommend_placements(&nodes, TERMINAL, context, 2).len()));
}

#[test]
fn neighbors_override_requested_size_at_adjacent_spots() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(VIEW),
        ..Default::default()
    };
    let requested = size(400.0, 300.0);
    let options = recommend_placements(&nodes, requested, context, 6);
    let mut found_mirror = false;
    for (index, &option) in options.iter().enumerate() {
        assert_ne!(dimensions(option), requested);
        assert_eq!(option.width, 640.0);
        if dimensions(option) == TERMINAL {
            assert!(
                intersects(inflated(option, 41.0), nodes[0])
                    || options.iter().enumerate().any(|(other, &candidate)| {
                        index != other && intersects(inflated(option, 41.0), candidate)
                    })
            );
            found_mirror = true;
        }
    }
    assert!(found_mirror);
}

#[test]
fn requested_size_is_first_and_distinct_on_an_empty_canvas() {
    let requested = size(400.0, 300.0);
    let options = recommend_placements(&[], requested, anchored(VIEW, 600.0, 400.0), 6);
    assert_eq!(dimensions(options[0]), requested);
    for (index, &option) in options.iter().enumerate() {
        assert!(
            options[..index]
                .iter()
                .all(|other| dimensions(*other) != dimensions(option))
        );
    }
}

#[test]
fn wide_gap_continues_the_neighbors_uniform_size() {
    let nodes = [
        rect(0.0, 0.0, 400.0, 300.0),
        rect(1200.0, 0.0, 400.0, 300.0),
    ];
    let context = anchored(rect(0.0, 0.0, 2400.0, 1200.0), 800.0, 150.0);
    let options = recommend_placements(&nodes, TERMINAL, context, 6);
    assert!(
        options
            .iter()
            .any(|option| option.x >= 400.0 && option.x + option.width <= 1200.0)
    );
    assert!(
        options
            .iter()
            .all(|option| dimensions(*option) == size(400.0, 300.0)),
        "{options:?}"
    );
}

#[test]
fn open_space_does_not_inflate_default_sized_candidates() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(VIEW),
        ..Default::default()
    };
    let options = recommend_placements(&nodes, TERMINAL, context, 6);
    assert!(!options.is_empty());
    assert!(options.iter().all(|option| dimensions(*option) == TERMINAL));
}

#[test]
fn placement_order_is_deterministic() {
    let nodes = [
        rect(0.0, 0.0, 640.0, 400.0),
        rect(900.0, 300.0, 300.0, 250.0),
    ];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        ..anchored(VIEW, 777.0, 333.0)
    };
    let initial = recommend_placements(&nodes, TERMINAL, context.clone(), 6);
    assert!(!initial.is_empty());
    assert_eq!(recommend_placements(&nodes, TERMINAL, context, 6), initial);
}

#[test]
fn zero_size_input_still_produces_finite_nonnegative_candidates() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    for (existing, context) in [
        (&[][..], anchored(VIEW, 600.0, 400.0)),
        (
            &nodes[..],
            PlacementContext {
                focused: Some(nodes[0]),
                view: Some(VIEW),
                ..Default::default()
            },
        ),
    ] {
        let options = recommend_placements(existing, size(0.0, 0.0), context, 6);
        assert!(!options.is_empty());
        for option in options {
            assert!(option.x.is_finite() && option.y.is_finite());
            assert!(option.width >= 0.0 && option.height >= 0.0);
        }
    }
}

#[test]
fn extreme_zoom_viewports_produce_bounded_collision_free_options() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    // Canvas-space rectangles for the legacy zoomed-out and zoomed-in views.
    for view in [
        rect(-40000.0, -30000.0, 120000.0, 80000.0),
        rect(100.0 / 3.0, 100.0 / 3.0, 400.0, 800.0 / 3.0),
    ] {
        let context = PlacementContext {
            focused: Some(nodes[0]),
            view: Some(view),
            ..Default::default()
        };
        let options = recommend_placements(&nodes, TERMINAL, context, 6);
        assert!((1..=6).contains(&options.len()));
        assert_clear(&options, &nodes, 0.0);
    }
}

#[test]
fn empty_canvas_automatic_placement_uses_the_fixed_default() {
    assert_eq!(find_free_position(&[], None, TERMINAL), point(100.0, 100.0));
}

#[test]
fn nudging_keeps_a_grid_aligned_free_point_and_moves_off_a_collision() {
    let occupied = rect(0.0, 0.0, TERMINAL.width, TERMINAL.height);
    let nodes = [occupied];
    let free = point(1000.0, 1000.0);
    assert_eq!(nudge_to_free(&nodes, TERMINAL, free), free);
    let preferred = point(100.0, 100.0);
    let placed = nudge_to_free(&nodes, TERMINAL, preferred);
    assert_ne!(placed, preferred);
    assert_grid(placed);
    assert_clear(
        &[rect(placed.x, placed.y, TERMINAL.width, TERMINAL.height)],
        &nodes,
        0.0,
    );
}

#[test]
fn automatic_placement_selects_the_closest_cardinal_slot() {
    let nodes = [rect(0.0, 0.0, 640.0, 400.0), rect(0.0, 440.0, 640.0, 400.0)];
    assert_eq!(
        find_free_position(&nodes[..1], Some(nodes[0]), TERMINAL),
        point(0.0, 440.0)
    );
    assert_eq!(
        find_free_position(&nodes, Some(nodes[0]), TERMINAL),
        point(0.0, -440.0)
    );
}

#[test]
fn automatic_placement_defaults_to_the_newest_node() {
    let nodes = [
        rect(0.0, 0.0, 640.0, 400.0),
        rect(2200.0, 800.0, 640.0, 400.0),
    ];
    let hint = find_free_position(&nodes, None, TERMINAL);
    assert_eq!(hint, point(2200.0, 1240.0));
    assert_clear(&[rect(hint.x, hint.y, 640.0, 400.0)], &nodes, 0.0);
}

#[test]
fn manual_placement_snaps_moves_around_obstacles_and_has_a_bounded_fallback() {
    let desired = point(333.0, 287.0);
    let snapped = point(340.0, 280.0);
    let remote = rect(9000.0, 9000.0, TERMINAL.width, TERMINAL.height);
    assert_eq!(nudge_to_free(&[], TERMINAL, desired), snapped);
    assert_eq!(nudge_to_free(&[remote], TERMINAL, desired), snapped);

    let nodes = [rect(0.0, 0.0, 640.0, 400.0)];
    assert_eq!(
        nudge_to_free(&nodes, size(200.0, 200.0), point(1007.0, 993.0)),
        point(1000.0, 1000.0)
    );
    let relocated = nudge_to_free(&nodes, size(200.0, 200.0), point(100.0, 100.0));
    assert_grid(relocated);
    assert_clear(&[rect(relocated.x, relocated.y, 200.0, 200.0)], &nodes, 0.0);
    let blanket = [rect(-2000.0, -2000.0, 4000.0, 4000.0)];
    let fallback = nudge_to_free(&blanket, size(100.0, 100.0), point(0.0, 0.0));
    assert_eq!(fallback, point(0.0, 0.0));
    assert!(intersects(
        blanket[0],
        rect(fallback.x, fallback.y, 100.0, 100.0)
    ));
}

#[test]
fn mirrored_placements_continue_rows_and_columns() {
    let nodes = [rect(1000.0, 1000.0, 600.0, 400.0)];
    for (anchor, expected) in [
        (point(1300.0, 1600.0), rect(1000.0, 1440.0, 600.0, 400.0)),
        (point(1900.0, 1200.0), rect(1640.0, 1000.0, 600.0, 400.0)),
        (point(1900.0, 1320.0), rect(1640.0, 1000.0, 600.0, 400.0)),
    ] {
        let context = anchored(LARGE_VIEW, anchor.x, anchor.y);
        assert_eq!(
            recommend_placements(&nodes, EDITOR, context, 1)[0],
            expected
        );
    }
}

#[test]
fn small_interior_gaps_do_not_shrink_mirrored_widths_into_slivers() {
    let nodes = [
        rect(1000.0, 1000.0, 600.0, 400.0),
        rect(2000.0, 1000.0, 600.0, 400.0),
    ];
    let options = recommend_placements(&nodes, EDITOR, anchored(LARGE_VIEW, 1800.0, 1200.0), 6);
    assert!(!options.is_empty());
    assert!(options.iter().all(|option| option.width == 600.0));
}

#[test]
fn the_empty_editor_picker_keeps_the_default_size() {
    let options = recommend_placements(&[], EDITOR, anchored(LARGE_VIEW, 500.0, 500.0), 6);
    assert_eq!(dimensions(options[0]), EDITOR);
}

#[test]
fn placed_options_anchor_further_mirrored_tiles() {
    let nodes = [rect(0.0, 0.0, 600.0, 400.0)];
    let context = anchored(rect(0.0, 0.0, 4000.0, 3000.0), 300.0, 200.0);
    let options = recommend_placements(&nodes, EDITOR, context, 8);
    assert!(options.len() >= 6);
    assert!(
        options
            .iter()
            .all(|option| dimensions(*option) == size(600.0, 400.0)),
        "{options:?}"
    );
    assert!(
        options.iter().any(|option| option.y >= 880.0),
        "{options:?}"
    );
}

#[test]
fn fractional_guide_coordinates_survive_candidate_selection() {
    let nodes = [
        rect(1000.0, 1000.0, 640.0, 402.5),
        rect(820.0, 1480.0, 1000.0, 640.0),
    ];
    let context = PlacementContext {
        focused: Some(nodes[1]),
        view: Some(rect(0.0, 0.0, 3000.0, 2500.0)),
        ..Default::default()
    };
    let options = recommend_placements(&nodes, size(800.0, 600.0), context, 6);
    assert_eq!(options.len(), 6);
    let mirrors = options
        .iter()
        .filter(|option| dimensions(**option) == size(640.0, 402.5))
        .collect::<Vec<_>>();
    assert_eq!(mirrors.len(), 3, "{options:?}");
    assert!(
        mirrors
            .iter()
            .any(|option| option.y == 557.5 || option.y == 1037.5)
    );
}

#[test]
fn mirror_grid_does_not_offer_an_overwide_tile() {
    let nodes = [
        rect(1000.0, 1500.0, 600.0, 400.0),
        rect(200.0, 700.0, 400.0, 400.0),
        rect(1800.0, 700.0, 400.0, 400.0),
    ];
    let context = PlacementContext {
        focused: Some(nodes[0]),
        view: Some(LARGE_VIEW),
        ..Default::default()
    };
    let options = recommend_placements(&nodes, size(600.0, 400.0), context, 8);
    assert!(!options.is_empty());
    for option in options {
        assert!(option.width <= 600.0, "{option:?}");
        assert!(
            nodes
                .iter()
                .any(|&node| dimensions(node) == dimensions(option)),
            "{option:?}"
        );
    }
}

#[test]
fn the_next_smaller_aligned_neighbor_wins_when_the_largest_does_not_fit() {
    let nodes = [
        rect(0.0, 0.0, 1500.0, 200.0),
        rect(0.0, 240.0, 300.0, 600.0),
        rect(1200.0, 240.0, 300.0, 600.0),
        rect(0.0, 880.0, 1500.0, 200.0),
    ];
    let context = anchored(rect(0.0, 0.0, 1500.0, 1080.0), 750.0, 540.0);
    assert_eq!(
        recommend_placements(&nodes, EDITOR, context, 1)[0],
        rect(340.0, 240.0, 300.0, 600.0)
    );
}

#[test]
fn useful_gap_is_filled_when_no_neighboring_size_fits() {
    let nodes = [
        rect(0.0, 0.0, 2700.0, 200.0),
        rect(0.0, 240.0, 900.0, 600.0),
        rect(1800.0, 240.0, 900.0, 600.0),
        rect(0.0, 880.0, 2700.0, 200.0),
    ];
    let context = anchored(rect(0.0, 0.0, 2700.0, 1080.0), 1350.0, 540.0);
    assert_eq!(
        recommend_placements(&nodes, EDITOR, context, 6)[0],
        rect(940.0, 240.0, 820.0, 600.0)
    );
}

#[test]
fn compact_grid_keeps_each_fractional_gutter() {
    let (x, y, width, height) = (500.5, 500.25, 333.5, 222.25);
    for gap in [8.0, 12.5, 24.0] {
        let (next_x, next_y) = (x + width + gap, y + height + gap);
        let nodes = [
            rect(x, y, width, height),
            rect(next_x, y, width, height),
            rect(x, next_y, width, height),
        ];
        let options = recommend_placements(
            &nodes,
            EDITOR,
            anchored(LARGE_VIEW, next_x + width / 2.0, next_y + height / 2.0),
            6,
        );
        assert_eq!(options[0], rect(next_x, next_y, width, height), "gap {gap}");
        assert_clear(&options, &nodes, gap - 0.01);
    }
}

#[test]
fn tightly_bounded_off_grid_hole_preserves_exact_dimensions() {
    let (x, y, width, height, gap) = (500.5, 500.25, 333.5, 222.25, 40.0);
    let nodes = [
        rect(x - width - gap, y, width, height),
        rect(x + width + gap, y, width, height),
        rect(x, y - height - gap, width, height),
        rect(x, y + height + gap, width, height),
    ];
    let options = recommend_placements(
        &nodes,
        EDITOR,
        anchored(LARGE_VIEW, x + width / 2.0, y + height / 2.0),
        6,
    );
    assert_eq!(options[0], rect(x, y, width, height));
}

#[test]
fn fill_skips_awkward_aspect_ratios_and_subminimum_slivers() {
    let narrow = [
        rect(0.0, 0.0, 1600.0, 200.0),
        rect(0.0, 240.0, 500.0, 900.0),
        rect(1040.0, 240.0, 500.0, 900.0),
        rect(0.0, 1180.0, 1600.0, 200.0),
    ];
    let options = recommend_placements(
        &narrow,
        TERMINAL,
        anchored(rect(0.0, 0.0, 1600.0, 1380.0), 770.0, 690.0),
        6,
    );
    assert!(
        !options.iter().any(|option| {
            option.x >= 500.0
                && option.x + option.width <= 1040.0
                && option.y >= 200.0
                && option.y + option.height <= 1180.0
        }),
        "{options:?}"
    );
    assert!(
        !options
            .iter()
            .any(|&option| dimensions(option) == size(460.0, 900.0))
    );

    let sliver = [
        rect(0.0, 0.0, 1500.0, 300.0),
        rect(0.0, 340.0, 500.0, 600.0),
        rect(900.0, 340.0, 500.0, 600.0),
        rect(0.0, 980.0, 1500.0, 300.0),
    ];
    let options = recommend_placements(
        &sliver,
        EDITOR,
        anchored(rect(0.0, 0.0, 1400.0, 1280.0), 700.0, 640.0),
        6,
    );
    assert!(
        !options.iter().any(|option| {
            option.x > 500.0
                && option.x + option.width < 900.0
                && option.y > 340.0
                && option.y + option.height < 940.0
        }),
        "{options:?}"
    );
}
