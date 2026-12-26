use cate_model::{
    Batch, CanvasId, Dock, DockId, Document, DocumentError, NodeId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, Rect, TERMINAL_DEFINITION, WindowId,
    canvas::{CanvasSpace, MAX_PLACEMENTS, PlacementContext, PlacementPlan, plan_placement},
};

const VISIBLE: Rect = Rect {
    x: 0.0,
    y: 0.0,
    width: 1200.0,
    height: 800.0,
};
const OCCUPIED: Rect = Rect {
    width: 400.0,
    height: 300.0,
    ..VISIBLE
};
const PLANNED: Rect = Rect {
    x: 810.0,
    y: 355.0,
    ..OCCUPIED
};

fn create(
    document: &mut Document,
    name: &str,
    kind: PanelKind,
    canvas: Option<CanvasId>,
    target: PlacementTarget,
) -> Result<(), DocumentError> {
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::CreatePanel {
                    id: PanelId::new(name).unwrap(),
                    panel: Panel {
                        kind,
                        title: name.into(),
                        canvas,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target,
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .map(|_| ())
}

fn canvas_target(canvas: CanvasId, rect: Rect) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas,
        node: NodeId::new("terminal-node").unwrap(),
        stack: DockId::new("terminal-stack").unwrap(),
        rect,
    }
}

fn default_dock() -> PlacementTarget {
    PlacementTarget::window(WindowId::main())
}

#[test]
fn explicit_default_dock_placement_creates_no_canvas_node() {
    let mut document = Document::default();
    create(
        &mut document,
        "terminal",
        PanelKind::Terminal,
        None,
        default_dock(),
    )
    .unwrap();

    assert!(document.canvases.is_empty());
    assert_eq!(
        document.window_panels(&WindowId::main()),
        [PanelId::new("terminal").unwrap()]
    );
}

#[test]
fn placement_without_a_pick_uses_the_next_free_spot_beside_the_focused_node() {
    let size = TERMINAL_DEFINITION.default_size;
    let plan = plan_placement(
        &CanvasSpace::of([OCCUPIED]),
        size,
        &PlacementContext {
            focused: Some(OCCUPIED),
            view: Some(VISIBLE),
            ..Default::default()
        },
        1,
    );
    let PlacementPlan::Place(spot) = plan else {
        panic!("direct placement should choose one free spot");
    };
    let rect = spot.rect;

    // As large as the panel it is beside.
    assert_eq!((rect.width, rect.height), (OCCUPIED.width, OCCUPIED.height));
    assert!(
        rect.x >= OCCUPIED.x + OCCUPIED.width
            || rect.x + rect.width <= OCCUPIED.x
            || rect.y >= OCCUPIED.y + OCCUPIED.height
            || rect.y + rect.height <= OCCUPIED.y
    );
    assert!((rect.x - OCCUPIED.x).abs() <= size.width + OCCUPIED.width);
    assert!((rect.y - OCCUPIED.y).abs() <= size.height + OCCUPIED.height);
}

#[test]
fn an_explicit_planned_rectangle_is_preserved_in_the_created_canvas_node() {
    let canvas = CanvasId::new("selected-canvas").unwrap();
    let mut document = Document::default();
    create(
        &mut document,
        "canvas",
        PanelKind::Canvas,
        Some(canvas.clone()),
        default_dock(),
    )
    .unwrap();
    create(
        &mut document,
        "terminal",
        PanelKind::Terminal,
        None,
        canvas_target(canvas.clone(), PLANNED),
    )
    .unwrap();

    let nodes = &document.canvases[&canvas].nodes;
    assert_eq!(nodes.len(), 1);
    let node = &nodes[&NodeId::new("terminal-node").unwrap()];
    assert_eq!(node.rect, PLANNED);
    assert_eq!(
        node.dock,
        Dock::Stack {
            id: DockId::new("terminal-stack").unwrap(),
            panels: vec![PanelId::new("terminal").unwrap()],
        }
    );
}

#[test]
fn an_empty_visible_canvas_centers_a_terminal_even_when_the_picker_is_enabled() {
    let size = TERMINAL_DEFINITION.default_size;
    let plan = plan_placement(
        &CanvasSpace::default(),
        size,
        &PlacementContext {
            view: Some(VISIBLE),
            ..Default::default()
        },
        MAX_PLACEMENTS,
    );
    assert_eq!(
        plan,
        PlacementPlan::Place(
            Rect {
                x: 600.0 - size.width / 2.0,
                y: 400.0 - size.height / 2.0,
                width: size.width,
                height: size.height,
            }
            .into()
        )
    );
}

#[test]
fn an_occupied_canvas_offers_free_picker_spots_adjacent_to_its_node() {
    let plan = plan_placement(
        &CanvasSpace::of([OCCUPIED]),
        TERMINAL_DEFINITION.default_size,
        &PlacementContext {
            view: Some(VISIBLE),
            ..Default::default()
        },
        MAX_PLACEMENTS,
    );
    let PlacementPlan::Pick(spots) = plan else {
        panic!("occupied canvas should offer a spot picker");
    };

    assert!(!spots.is_empty());
    assert!(spots.iter().map(|spot| spot.rect).all(|spot| {
        spot.x >= OCCUPIED.x + OCCUPIED.width
            || spot.x + spot.width <= OCCUPIED.x
            || spot.y >= OCCUPIED.y + OCCUPIED.height
            || spot.y + spot.height <= OCCUPIED.y
    }));
}

#[test]
fn a_missing_canvas_rejects_the_placement_without_creating_a_panel() {
    let mut document = Document::default();
    let before = document.clone();

    let result = create(
        &mut document,
        "terminal",
        PanelKind::Terminal,
        None,
        canvas_target(CanvasId::new("missing").unwrap(), PLANNED),
    );
    assert_eq!(result, Err(DocumentError::Gone("canvas does not exist")));
    assert_eq!(document, before);
}
