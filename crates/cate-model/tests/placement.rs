//! Where something new goes near notes, skills and areas, and for what is
//! selected or opens it: the area it stays in, the side, the line it joins.

use cate_model::{
    AreaId, AreaPort, Batch, CanvasArea, CanvasId, CanvasItem, CanvasNote, DockId, Document,
    NodeId, NoteId, Operation, Panel, PanelId, PanelKind, PanelSize, PlacementSubject,
    PlacementTarget, Point, Rect, Relation, RelationEnd, RelationId, Side, WindowId,
    canvas::{
        CanvasSpace, PlacementContext, PlacementHints, PlacementPlan, PlacementSource,
        RegionGrowth, Spot, area_of_rect, find_free_position, new_node_spot, nudge_to_free,
        plan_placement, recommend_placements,
    },
};
use std::collections::BTreeMap;

const TERMINAL: PanelSize = PanelSize {
    width: 640.0,
    height: 400.0,
};
const NOTE: PanelSize = PanelSize {
    width: 240.0,
    height: 160.0,
};
const VIEW: Rect = rect(0.0, 0.0, 1200.0, 800.0);
const NODE: Rect = rect(0.0, 0.0, 640.0, 400.0);

const fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn at(rect: Rect) -> (f64, f64) {
    (rect.x, rect.y)
}

fn space(nodes: &[Rect], solids: &[Rect], regions: &[Rect]) -> CanvasSpace {
    CanvasSpace {
        nodes: nodes.into(),
        solids: solids.into(),
        regions: regions.into(),
        lines: Vec::new(),
    }
}

fn focused(on: Rect) -> PlacementContext {
    PlacementContext {
        focused: Some(on),
        view: Some(VIEW),
        ..Default::default()
    }
}

fn picks(space: &CanvasSpace, size: PanelSize, context: &PlacementContext) -> Vec<Spot> {
    match plan_placement(space, size, context, 6) {
        PlacementPlan::Pick(spots) => spots,
        PlacementPlan::Place(spot) => panic!("nothing to pick: {spot:?}"),
    }
}

#[test]
fn as_many_spots_as_asked_for_are_offered_the_best_ones() {
    let (space, context) = (space(&[NODE], &[], &[]), focused(NODE));
    let all = picks(&space, TERMINAL, &context);
    assert!(all.len() > 3);
    let plan = |spots| plan_placement(&space, TERMINAL, &context, spots);
    assert_eq!(plan(3), PlacementPlan::Pick(all[..3].to_vec()));
    assert_eq!(plan(1), PlacementPlan::Place(all[0].clone()));
    assert_eq!(plan(0), PlacementPlan::Pick(Vec::new()));
}

#[test]
fn panels_opened_one_after_another_stay_clear_of_each_other() {
    let mut taken = CanvasSpace::of([NODE]);
    for _ in 0..12 {
        let spot = new_node_spot(&taken, TERMINAL, Some(NODE), None).rect;
        assert!(!taken.nodes.iter().any(|node| node.overlaps(spot)));
        taken.nodes.push(spot);
    }
}

#[test]
fn spots_keep_clear_of_a_note_and_never_take_its_size() {
    let big = rect(680.0, 0.0, 400.0, 300.0);
    for spot in picks(&space(&[NODE], &[big], &[]), TERMINAL, &focused(NODE)) {
        assert!(!spot.rect.overlaps(big.inflate(39.0)));
        assert_ne!((spot.rect.width, spot.rect.height), (400.0, 300.0));
    }
    let note = rect(680.0, 0.0, 240.0, 160.0);
    let space = space(&[NODE], &[note], &[]);
    let sized = |at: Point| rect(at.x, at.y, TERMINAL.width, TERMINAL.height);
    let free = find_free_position(&space, Some(NODE), TERMINAL, None);
    let nudged = nudge_to_free(&space, TERMINAL, Point { x: 700.0, y: 20.0 });
    let opened = new_node_spot(&space, TERMINAL, Some(NODE), None).rect;
    for spot in [sized(free), sized(nudged), opened] {
        assert!(!spot.overlaps(note), "{spot:?}");
    }
}

#[test]
fn no_spot_lies_across_the_edge_of_an_area() {
    let area = rect(-40.0, -40.0, 720.0, 480.0);
    let spots = picks(&space(&[NODE], &[], &[area]), TERMINAL, &focused(NODE));
    assert!(spots.len() > 1);
    for spot in spots {
        assert!(!spot.rect.overlaps(area) || area.contains(spot.rect));
    }
    // One that has room holds it.
    let roomy = rect(-40.0, -40.0, 1400.0, 480.0);
    let spot = new_node_spot(&space(&[NODE], &[], &[roomy]), TERMINAL, Some(NODE), None);
    assert_eq!(spot.rect, rect(680.0, 0.0, 640.0, 400.0));
    // Where a person points, the edge does not push it out.
    let pointed = nudge_to_free(
        &space(&[], &[], &[area]),
        TERMINAL,
        Point { x: 300.0, y: 0.0 },
    );
    assert_eq!((pointed.x, pointed.y), (300.0, 0.0));
}

#[test]
fn a_note_or_an_area_keeps_its_own_size_right_beside_a_node() {
    let nodes = [NODE, rect(680.0, 0.0, 500.0, 700.0)];
    for (width, height) in [(240.0, 160.0), (1200.0, 800.0)] {
        let size = PanelSize { width, height };
        let context = PlacementContext {
            fixed_size: true,
            ..focused(NODE)
        };
        let spots = picks(&space(&nodes, &[], &[]), size, &context);
        assert!(spots.len() > 1);
        for spot in &spots {
            assert_eq!((spot.rect.width, spot.rect.height), (width, height));
            assert!(
                !nodes
                    .iter()
                    .any(|node| node.inflate(39.0).overlaps(spot.rect))
            );
        }
        let best = spots[0].rect;
        assert!(nodes.iter().any(|node| node.inflate(41.0).overlaps(best)));
    }
}

fn from(side: Side) -> PlacementContext {
    PlacementContext {
        view: Some(VIEW),
        hints: PlacementHints {
            from: Some(PlacementSource {
                rect: NODE,
                side,
                kin: Vec::new(),
            }),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn it_goes_on_its_side_of_what_it_comes_from_else_on_the_next_free_one() {
    let alone = space(&[NODE], &[], &[]);
    let note = |side| PlacementContext {
        fixed_size: true,
        ..from(side)
    };
    let best = |space: &CanvasSpace, size, context: PlacementContext| {
        at(picks(space, size, &context)[0].rect)
    };
    assert_eq!(best(&alone, TERMINAL, from(Side::Right)), (680.0, 0.0));
    assert_eq!(best(&alone, NOTE, note(Side::Left)), (-280.0, 0.0));
    assert_eq!(best(&alone, NOTE, note(Side::Bottom)), (0.0, 440.0));
    let taken = space(&[NODE, rect(680.0, 0.0, 640.0, 400.0)], &[], &[]);
    assert_eq!(best(&taken, TERMINAL, from(Side::Right)), (0.0, 440.0));
    // It stays with its source when another panel is focused.
    let far = rect(5000.0, 5000.0, 640.0, 400.0);
    let context = PlacementContext {
        focused: Some(far),
        ..from(Side::Right)
    };
    let both = space(&[NODE, far], &[], &[]);
    assert_eq!(best(&both, TERMINAL, context), (680.0, 0.0));
    // It covers a line only when nothing near is free.
    let mut lined = alone;
    lined.lines.push(Point { x: 900.0, y: 200.0 });
    assert_eq!(best(&lined, TERMINAL, from(Side::Right)), (0.0, 440.0));
}

#[test]
fn an_areas_name_stays_clear_however_tight_the_panels_are() {
    let area = rect(-40.0, -500.0, 1400.0, 1000.0);
    let nodes = [NODE, rect(650.0, 0.0, 640.0, 400.0)];
    let size = PanelSize {
        width: 640.0,
        height: 440.0,
    };
    let header = rect(-40.0, -500.0, 1400.0, 36.0);
    for spot in picks(&space(&nodes, &[], &[area]), size, &focused(NODE)) {
        assert!(!spot.rect.overlaps(header));
    }
}

#[test]
fn it_goes_into_the_area_asked_for_out_of_view_or_not() {
    let area = rect(4000.0, 0.0, 1600.0, 1000.0);
    let context = PlacementContext {
        view: Some(VIEW),
        hints: PlacementHints {
            within: Some(area),
            grow: true,
            from: None,
        },
        ..Default::default()
    };
    for spot in picks(&space(&[NODE], &[], &[area]), TERMINAL, &context) {
        assert!(area.contains(spot.rect));
        assert!(spot.grows.is_empty());
    }
}

#[test]
fn a_full_area_grows_before_any_spot_outside_it_but_not_over_a_neighbor() {
    let area = rect(-40.0, -40.0, 720.0, 480.0);
    let grows = PlacementContext {
        hints: PlacementHints {
            grow: true,
            ..Default::default()
        },
        ..focused(NODE)
    };
    let alone = space(&[NODE], &[], &[area]);
    let spots = picks(&alone, TERMINAL, &grows);
    let grown = |rect, to| Spot {
        rect,
        grows: vec![RegionGrowth { region: area, to }],
    };
    let right = grown(
        rect(680.0, 0.0, 640.0, 400.0),
        rect(-40.0, -40.0, 1400.0, 480.0),
    );
    let below = grown(
        rect(0.0, 440.0, 640.0, 400.0),
        rect(-40.0, -40.0, 720.0, 920.0),
    );
    assert_eq!(spots[..2], [right, below]);
    // Whoever cannot grow it is not offered to.
    let without = picks(&alone, TERMINAL, &focused(NODE));
    assert!(without.iter().all(|spot| spot.grows.is_empty()));
    let crowded = space(&[rect(760.0, 0.0, 640.0, 400.0), NODE], &[], &[area]);
    let grown: Vec<_> = picks(&crowded, TERMINAL, &grows)
        .into_iter()
        .filter(|spot| !spot.grows.is_empty())
        .map(|spot| at(spot.rect))
        .collect();
    assert_eq!(grown, [(0.0, 440.0)]);
}

#[test]
fn with_only_notes_and_areas_it_goes_near_the_middle_of_the_view() {
    let context = PlacementContext {
        view: Some(VIEW),
        ..Default::default()
    };
    let place = |space: CanvasSpace| match plan_placement(&space, TERMINAL, &context, 6) {
        PlacementPlan::Place(spot) => spot.rect,
        PlacementPlan::Pick(spots) => panic!("nothing to choose between: {spots:?}"),
    };
    let middle = rect(500.0, 350.0, 200.0, 100.0);
    assert!(!place(space(&[], &[middle], &[])).overlaps(middle));
    // An area it fits into holds it.
    assert_eq!(
        place(space(&[], &[], &[VIEW])),
        place(CanvasSpace::default())
    );
}

// Over documents.

fn cv() -> CanvasId {
    CanvasId::new("cv").unwrap()
}

fn panel_of(id: &str, x: f64, y: f64, kind: PanelKind) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind,
            title: id.into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::CanvasNode {
            canvas: cv(),
            node: NodeId::new(format!("n-{id}")).unwrap(),
            stack: DockId::new(format!("s-{id}")).unwrap(),
            rect: rect(x, y, 640.0, 400.0),
        },
    }
}

fn agent(id: &str, x: f64, y: f64) -> Operation {
    panel_of(id, x, y, PanelKind::Terminal)
}

fn note(id: &str, x: f64, y: f64) -> Operation {
    Operation::AddItem {
        canvas: cv(),
        item: CanvasItem::Note {
            id: NoteId::new(id).unwrap(),
            note: CanvasNote {
                rect: rect(x, y, NOTE.width, NOTE.height),
                text: String::new(),
                color: None,
                author: None,
            },
        },
    }
}

fn area(id: &str, x: f64, y: f64, width: f64, height: f64) -> Operation {
    Operation::AddItem {
        canvas: cv(),
        item: CanvasItem::Area {
            id: AreaId::new(id).unwrap(),
            area: CanvasArea {
                rect: rect(x, y, width, height),
                title: id.into(),
                color: None,
                worktree: None,
                creation: 0,
            },
        },
    }
}

fn p(id: &str) -> RelationEnd {
    PanelId::new(id).unwrap().into()
}

fn n(id: &str) -> RelationEnd {
    RelationEnd::Note {
        id: NoteId::new(id).unwrap(),
    }
}

fn a(id: &str, port: AreaPort) -> RelationEnd {
    RelationEnd::Area {
        id: AreaId::new(id).unwrap(),
        port,
    }
}

fn doc(operations: Vec<Operation>) -> Document {
    let mut document = Document::default();
    let host = Operation::CreatePanel {
        id: PanelId::new("host").unwrap(),
        panel: Panel {
            kind: PanelKind::Canvas,
            title: "host".into(),
            canvas: Some(cv()),
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::window(WindowId::new("main").unwrap()),
    };
    apply(
        &mut document,
        [host].into_iter().chain(operations).collect(),
    );
    document
}

fn apply(document: &mut Document, operations: Vec<Operation>) {
    let batch = Batch {
        operations,
        discard: BTreeMap::new(),
    };
    document.apply_batch(&batch, |_| Ok(())).unwrap();
}

/// Draws lines from the first to the second of each pair.
fn lined(mut document: Document, lines: &[(RelationEnd, RelationEnd)]) -> Document {
    for (index, (from, to)) in lines.iter().enumerate() {
        document.relations.insert(
            RelationId::new(format!("r{index}")).unwrap(),
            Relation {
                from: from.clone(),
                to: to.clone(),
                from_side: None,
                to_side: None,
                waypoint: None,
            },
        );
    }
    document
}

const BROWSER: PlacementSubject = PlacementSubject::Panel(PanelKind::Browser);
const AGENT: PlacementSubject = PlacementSubject::Panel(PanelKind::Terminal);

fn size_of(subject: PlacementSubject) -> PanelSize {
    match subject {
        PlacementSubject::Panel(_) => TERMINAL,
        PlacementSubject::Brief => NOTE,
        PlacementSubject::Area => PanelSize {
            width: 400.0,
            height: 300.0,
        },
    }
}

/// Every spot offered, with a view far away from all of it.
fn offered(document: &Document, subject: PlacementSubject, origins: &[RelationEnd]) -> Vec<Rect> {
    let placing = document.placing(&cv(), subject, origins);
    let context = PlacementContext {
        view: Some(rect(90_000.0, 0.0, 1200.0, 800.0)),
        hints: placing.hints,
        fixed_size: !matches!(subject, PlacementSubject::Panel(_)),
        ..Default::default()
    };
    recommend_placements(&placing.space, size_of(subject), &context, 6)
        .into_iter()
        .map(|spot| spot.rect)
        .collect()
}

fn best(document: &Document, subject: PlacementSubject, origin: RelationEnd) -> (f64, f64) {
    at(document
        .spot_for(&cv(), subject, size_of(subject), &[origin])
        .rect)
}

/// The document once the best spot has the room it needs, and that spot.
fn placed(document: &Document, origin: RelationEnd) -> (BTreeMap<AreaId, CanvasArea>, Rect) {
    let spot = document.spot_for(&cv(), BROWSER, TERMINAL, &[origin]);
    let mut grown = document.clone();
    apply(&mut grown, document.growth_changes(&cv(), &spot.grows));
    (grown.canvases[&cv()].areas.clone(), spot.rect)
}

fn areas(document: &Document) -> &BTreeMap<AreaId, CanvasArea> {
    &document.canvases[&cv()].areas
}

fn area_rect(areas: &BTreeMap<AreaId, CanvasArea>, id: &str) -> Rect {
    areas[&AreaId::new(id).unwrap()].rect
}

fn holder(areas: &BTreeMap<AreaId, CanvasArea>, spot: Rect) -> Option<&str> {
    area_of_rect(areas, spot).map(AreaId::as_str)
}

#[test]
fn what_is_selected_in_an_area_keeps_everything_new_in_it() {
    let roomy = || {
        vec![
            area("a", 0.0, 0.0, 2600.0, 1600.0),
            agent("t", 400.0, 100.0),
            note("n", 60.0, 100.0),
            panel_of("outside", 2700.0, 0.0, PanelKind::Browser),
        ]
    };
    let all_inside = |document: &Document, subject, origin: RelationEnd| {
        let spots = offered(document, subject, std::slice::from_ref(&origin));
        assert!(spots.len() > 1, "{subject:?} for {origin:?}");
        for spot in spots {
            let holds = area_rect(areas(document), "a").contains(spot);
            assert!(holds, "{subject:?} for {origin:?}: {spot:?}");
        }
    };
    let document = doc(roomy());
    for (subject, origin) in [
        (BROWSER, p("t")),
        (PlacementSubject::Brief, p("t")),
        (AGENT, n("n")),
        (PlacementSubject::Brief, n("n")),
        (PlacementSubject::Area, n("n")),
        (BROWSER, a("a", AreaPort::Out)),
        (PlacementSubject::Brief, a("a", AreaPort::Out)),
    ] {
        all_inside(&document, subject, origin);
    }
    // Also when the lines of what is selected leave the area.
    let document = lined(document, &[(p("outside"), p("t"))]);
    all_inside(&document, BROWSER, p("t"));
}

#[test]
fn a_full_area_grows_with_those_around_it_and_away_from_neighbors() {
    let document = doc(vec![
        area("outer", -40.0, -80.0, 800.0, 600.0),
        area("inner", 0.0, 0.0, 720.0, 480.0),
        agent("t", 40.0, 40.0),
    ]);
    let (areas, spot) = placed(&document, p("t"));
    assert_eq!(holder(&areas, spot), Some("inner"));
    assert!(area_rect(&areas, "inner").contains(spot));
    assert!(area_rect(&areas, "outer").contains(area_rect(&areas, "inner")));

    let document = doc(vec![
        area("a", 0.0, 0.0, 720.0, 480.0),
        agent("t", 40.0, 40.0),
        agent("right", 760.0, 40.0),
        agent("below", 40.0, 520.0),
    ]);
    let (areas, spot) = placed(&document, p("t"));
    let grown = area_rect(&areas, "a");
    assert!(grown.contains(spot));
    for other in [
        rect(760.0, 40.0, 640.0, 400.0),
        rect(40.0, 520.0, 640.0, 400.0),
    ] {
        assert!(!grown.overlaps(other));
    }
}

#[test]
fn nested_areas_keep_to_themselves() {
    let document = doc(vec![
        area("outer", 0.0, 0.0, 4000.0, 2000.0),
        area("inner", 2000.0, 100.0, 1800.0, 1200.0),
        agent("in", 2040.0, 140.0),
        agent("out", 100.0, 100.0),
    ]);
    for (origin, home) in [
        (p("in"), "inner"),
        (p("out"), "outer"),
        (a("outer", AreaPort::Out), "outer"),
    ] {
        for spot in offered(&document, BROWSER, &[origin]) {
            assert_eq!(holder(areas(&document), spot), Some(home));
        }
    }
    // Panels of two areas selected together: in the area around both.
    let document = doc(vec![
        area("outer", 0.0, 0.0, 4400.0, 2400.0),
        area("a", 100.0, 100.0, 800.0, 600.0),
        area("b", 2000.0, 100.0, 800.0, 600.0),
        agent("x", 140.0, 140.0),
        agent("y", 2040.0, 140.0),
    ]);
    for spot in offered(&document, BROWSER, &[p("x"), p("y")]) {
        assert_eq!(holder(areas(&document), spot), Some("outer"));
    }
}

#[test]
fn what_is_selected_outside_every_area_keeps_everything_new_outside() {
    let document = doc(vec![
        agent("t", 0.0, 0.0),
        area("a", 700.0, 0.0, 3000.0, 2000.0),
    ]);
    for spot in offered(&document, BROWSER, &[p("t")]) {
        assert!(!spot.overlaps(area_rect(areas(&document), "a")));
    }
    // A new area goes beside a selected one, not into it.
    let document = doc(vec![area("a", 0.0, 0.0, 1200.0, 800.0)]);
    for spot in offered(&document, PlacementSubject::Area, &[a("a", AreaPort::Out)]) {
        assert!(!spot.overlaps(area_rect(areas(&document), "a")));
    }
}

#[test]
fn without_connections_a_panel_goes_right_and_a_note_left() {
    let document = doc(vec![agent("t", 0.0, 0.0)]);
    assert_eq!(best(&document, BROWSER, p("t")), (680.0, 0.0));
    assert_eq!(
        best(&document, PlacementSubject::Brief, p("t")),
        (-280.0, 0.0)
    );
}

#[test]
fn what_an_agent_works_on_joins_the_line_of_what_it_works_on() {
    let work = |id: &str, x, y| panel_of(id, x, y, PanelKind::Browser);
    for (x, y, expected) in [
        (680.0, 0.0, (680.0, 440.0)),
        (-680.0, 0.0, (-680.0, 440.0)),
        (0.0, 440.0, (680.0, 440.0)),
    ] {
        let document = doc(vec![agent("t", 0.0, 0.0), work("a", x, y)]);
        let document = lined(document, &[(p("a"), p("t"))]);
        assert_eq!(best(&document, BROWSER, p("t")), expected, "{x} {y}");
    }
    // One more of a line goes on with it, whichever of them is selected.
    let document = doc(vec![
        agent("t", 0.0, 0.0),
        work("a", 680.0, 0.0),
        work("b", 680.0, 440.0),
    ]);
    let document = lined(document, &[(p("a"), p("t")), (p("b"), p("t"))]);
    for id in ["a", "b", "t"] {
        assert_eq!(best(&document, BROWSER, p(id)), (680.0, 880.0), "{id}");
    }
}

#[test]
fn a_note_joins_the_notes_an_agent_is_given() {
    let document = doc(vec![
        agent("t", 0.0, 0.0),
        note("n1", -280.0, 0.0),
        note("n2", -280.0, 200.0),
    ]);
    let document = lined(document, &[(n("n1"), p("t")), (n("n2"), p("t"))]);
    for origin in [p("t"), n("n1")] {
        assert_eq!(
            best(&document, PlacementSubject::Brief, origin),
            (-280.0, 400.0)
        );
    }
}

#[test]
fn an_agent_goes_onward_from_who_handed_on_or_the_way_the_canvas_does() {
    for x in [680.0, -680.0] {
        let document = doc(vec![agent("t", 0.0, 0.0), agent("u", x, 0.0)]);
        let document = lined(document, &[(p("t"), p("u"))]);
        assert_eq!(best(&document, AGENT, p("u")), (2.0 * x, 0.0));
    }
    let document = doc(vec![
        agent("x", 0.0, 0.0),
        panel_of("xw", -680.0, 0.0, PanelKind::Browser),
        agent("y", 0.0, 1000.0),
        panel_of("yw", -680.0, 1000.0, PanelKind::Browser),
        agent("new", 0.0, 2000.0),
    ]);
    let document = lined(document, &[(p("xw"), p("x")), (p("yw"), p("y"))]);
    assert_eq!(best(&document, BROWSER, p("new")), (-680.0, 2000.0));
}

#[test]
fn it_stays_off_a_line_that_runs_where_it_would_go() {
    let document = doc(vec![agent("t", 0.0, 0.0), agent("far", 1360.0, 0.0)]);
    let document = lined(document, &[(p("t"), p("far"))]);
    assert_eq!(best(&document, BROWSER, p("t")), (0.0, 440.0));
}

#[test]
fn on_an_areas_way_in_it_goes_beside_the_area_on_its_way_out_inside() {
    let document = doc(vec![
        area("a", 0.0, 0.0, 1600.0, 1000.0),
        agent("in", 400.0, 100.0),
    ]);
    let brief = PlacementSubject::Brief;
    assert!(best(&document, brief, a("a", AreaPort::In)).0 < 0.0);
    let spot = document.spot_for(&cv(), brief, NOTE, &[a("a", AreaPort::Out)]);
    assert!(area_rect(areas(&document), "a").contains(spot.rect));
}

#[test]
fn an_area_is_suggested_around_an_agent_with_all_it_is_connected_to() {
    let group = |more: Vec<Operation>| {
        let mut all = vec![agent("t", 0.0, 0.0), note("n", -280.0, 0.0)];
        all.extend(more);
        lined(doc(all), &[(n("n"), p("t"))])
    };
    let elsewhere = || area("a", -400.0, 2000.0, 2000.0, 800.0);
    let right = rect(680.0, 0.0, 640.0, 400.0);
    let suggested = |document: &Document, spot| document.suggest_area(&cv(), spot, &[p("t")]);
    // Where the canvas has areas.
    let document = group(vec![elsewhere(), agent("u", 0.0, 2100.0)]);
    let around = rect(-320.0, -40.0, 1680.0, 480.0);
    assert_eq!(suggested(&document, right), Some(around));
    assert_eq!(suggested(&group(Vec::new()), right), None);
    // Not inside an area, nor around something foreign.
    let inside = group(vec![area("b", -400.0, -100.0, 2000.0, 800.0)]);
    assert_eq!(suggested(&inside, right), None);
    let foreign = group(vec![elsewhere(), agent("foreign", 680.0, 0.0)]);
    let past = rect(1360.0, 0.0, 640.0, 400.0);
    assert_eq!(suggested(&foreign, past), None);
}
