//! What an area holds, what moves with it and whose color it draws in.

use cate_model::{
    AreaId, Batch, CanvasArea, CanvasId, CanvasItem, CanvasItemId, CanvasNote, CanvasSkill,
    CanvasSkillId, CanvasThings, DockId, Document, NodeId, NoteId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, Point, Rect, WindowId, Worktree, WorktreeId, WorktreeStatus,
};
use std::collections::BTreeMap;

fn cv() -> CanvasId {
    CanvasId::new("cv").unwrap()
}
fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}
fn ok(mut document: Document, operations: Vec<Operation>) -> Document {
    let batch = Batch {
        operations,
        discard: BTreeMap::new(),
    };
    document.apply_batch(&batch, |_| Ok(())).unwrap();
    document
}
fn area_id(id: &str) -> CanvasItemId {
    CanvasItemId::Area {
        id: AreaId::new(id).unwrap(),
    }
}
fn note_id(id: &str) -> CanvasItemId {
    CanvasItemId::Note {
        id: NoteId::new(id).unwrap(),
    }
}
fn add(item: CanvasItem) -> Operation {
    Operation::AddItem { canvas: cv(), item }
}
fn area_item(id: &str, rect: Rect, worktree: Option<&str>) -> CanvasItem {
    CanvasItem::Area {
        id: AreaId::new(id).unwrap(),
        area: CanvasArea {
            rect,
            title: id.into(),
            worktree: worktree.map(|id| WorktreeId::new(id).unwrap()),
            creation: 0,
        },
    }
}
fn area(id: &str, x: f64, y: f64, width: f64, height: f64) -> Operation {
    add(area_item(id, rect(x, y, width, height), None))
}
fn note(id: &str, x: f64, y: f64) -> Operation {
    add(CanvasItem::Note {
        id: NoteId::new(id).unwrap(),
        note: CanvasNote {
            rect: rect(x, y, 100.0, 100.0),
            text: id.into(),
            author: None,
        },
    })
}
fn skill(id: &str, x: f64, y: f64) -> Operation {
    add(CanvasItem::Skill {
        id: CanvasSkillId::new(id).unwrap(),
        skill: CanvasSkill {
            rect: rect(x, y, 240.0, 40.0),
            names: vec!["pdf".into()],
        },
    })
}
fn panel(id: &str, kind: PanelKind, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind,
            title: id.into(),
            canvas: (kind == PanelKind::Canvas).then(cv),
            worktree: None,
            fields: BTreeMap::new(),
        },
        target,
    }
}

/// Terminals t1 at (100, 100) and t2 at (1100, 100) on the canvas `cv`.
fn document() -> Document {
    let terminal = |id: &str, node: &str, x| {
        let target = serde_json::from_value(serde_json::json!({
            "kind": "canvasNode", "canvas": "cv", "node": node, "stack": format!("k-{node}"),
            "rect": rect(x, 100.0, 200.0, 100.0),
        }))
        .unwrap();
        panel(id, PanelKind::Terminal, target)
    };
    ok(
        Document::default(),
        vec![
            panel(
                "canvas",
                PanelKind::Canvas,
                PlacementTarget::window(WindowId::main()),
            ),
            terminal("t1", "n1", 100.0),
            terminal("t2", "n2", 1100.0),
        ],
    )
}
fn things(nodes: &[&str], items: &[CanvasItemId]) -> CanvasThings {
    CanvasThings {
        nodes: nodes.iter().map(|id| NodeId::new(*id).unwrap()).collect(),
        items: items.iter().cloned().collect(),
    }
}
fn x_of(document: &Document, item: &CanvasItemId) -> (f64, f64) {
    let rect = document.canvases[&cv()].item(item).unwrap().rect();
    (rect.x, rect.y)
}

#[test]
fn an_area_holds_what_has_its_center_in_it_through_nested_areas() {
    let document = ok(
        document(),
        vec![
            area("outer", 0.0, 0.0, 800.0, 600.0),
            area("inner", 50.0, 50.0, 400.0, 300.0),
            area("apart", 3000.0, 0.0, 500.0, 500.0),
            note("n", 500.0, 400.0),
            note("far", 3100.0, 100.0),
        ],
    );
    let id = |id: &str| AreaId::new(id).unwrap();
    assert_eq!(
        document.area_holdings(&cv(), &id("outer")),
        things(&["n1"], &[area_id("inner"), note_id("n")])
    );
    assert_eq!(
        document.area_holdings(&cv(), &id("apart")),
        things(&[], &[note_id("far")])
    );
    assert!(document.area_holdings(&cv(), &id("gone")).is_empty());
    let panel = |id: &str| PanelId::new(id).unwrap();
    assert_eq!(document.area_of_panel(&panel("t1")), Some(&id("inner")));
    assert_eq!(document.area_of_panel(&panel("t2")), None);
    // A note goes to its area's panels, or to its whole canvas outside one.
    let note = |id: &str| NoteId::new(id).unwrap();
    assert_eq!(document.note_panels(&note("n")), [panel("t1")]);
    assert!(document.note_panels(&note("far")).is_empty());
    let free = ok(document, vec![self::note("free", 0.0, 2000.0)]);
    assert_eq!(free.note_panels(&note("free")), [panel("t1"), panel("t2")]);
}

#[test]
fn moving_an_area_moves_all_it_holds_once() {
    let document = ok(
        document(),
        vec![
            area("outer", 0.0, 0.0, 2000.0, 1000.0),
            area("inner", 50.0, 50.0, 400.0, 300.0),
            note("n", 1500.0, 500.0),
            note("far", 5000.0, 500.0),
            skill("s", 1000.0, 600.0),
        ],
    );
    let outer = things(
        &["n1", "gone"],
        &[area_id("outer"), note_id("n"), note_id("gone")],
    );
    let by = Point { x: 10.0, y: 20.0 };
    let changes = document.move_changes(&cv(), &outer, by, |node| node.as_str() == "n2");
    assert_eq!(changes.len(), 5);
    let moved = ok(document.clone(), changes);
    assert_eq!(x_of(&moved, &area_id("outer")), (10.0, 20.0));
    assert_eq!(x_of(&moved, &area_id("inner")), (60.0, 70.0));
    assert_eq!(x_of(&moved, &note_id("n")), (1510.0, 520.0));
    assert_eq!(x_of(&moved, &note_id("far")), (5000.0, 500.0));
    let skill = CanvasItemId::Skill {
        id: CanvasSkillId::new("s").unwrap(),
    };
    assert_eq!(x_of(&moved, &skill), (1010.0, 620.0));
    let node = |id: &str| {
        moved.canvases[&cv()].nodes[&NodeId::new(id).unwrap()]
            .rect
            .x
    };
    assert_eq!((node("n1"), node("n2")), (110.0, 1100.0));
    let still = Point { x: 0.0, y: 0.0 };
    assert!(
        document
            .move_changes(&cv(), &outer, still, |_| false)
            .is_empty()
    );
    // Arranged, an area takes one place for all it holds.
    let all = things(
        &["n1", "n2"],
        &[area_id("outer"), area_id("inner"), note_id("far")],
    );
    assert_eq!(
        document.without_holdings(&cv(), &all),
        things(&[], &[area_id("outer"), note_id("far")])
    );
}

fn linked(path: &str) -> Worktree {
    Worktree {
        path: path.into(),
        color: "green".into(),
        label: None,
        pr_number: None,
        status: WorktreeStatus::Ready,
    }
}

#[test]
fn a_bound_area_draws_in_its_worktrees_color_while_that_exists() {
    let worktree = WorktreeId::new("w1").unwrap();
    let mut document = document();
    let bound = area_item("a", rect(0.0, 0.0, 800.0, 600.0), Some("w1"));
    assert_eq!(document.item_color(&bound), None);
    document = ok(document, vec![add(bound.clone())]);
    assert_eq!(
        document.area_worktree_at(&cv(), rect(10.0, 10.0, 50.0, 50.0)),
        None
    );
    document.worktrees.insert(worktree.clone(), linked("/w1"));
    assert_eq!(document.item_color(&bound), Some("green"));
    let inside = document.area_worktree_at(&cv(), rect(10.0, 10.0, 50.0, 50.0));
    assert_eq!(inside, Some(&worktree));
    assert_eq!(
        document.area_worktree_at(&cv(), rect(900.0, 0.0, 50.0, 50.0)),
        None
    );
    let free = area_item("b", rect(0.0, 0.0, 10.0, 10.0), None);
    assert_eq!(document.item_color(&free), None);
}

#[test]
fn work_in_a_nested_area_follows_the_nearest_bound_one() {
    let worktree = WorktreeId::new("w1").unwrap();
    let other = WorktreeId::new("w2").unwrap();
    let mut document = document();
    document.worktrees.insert(worktree.clone(), linked("/w1"));
    document.worktrees.insert(other.clone(), linked("/w2"));
    let outer = area_item("outer", rect(0.0, 0.0, 1000.0, 1000.0), Some("w1"));
    let plain = area_item("plain", rect(0.0, 0.0, 400.0, 400.0), None);
    let bound = area_item("bound", rect(500.0, 500.0, 400.0, 400.0), Some("w2"));
    let node = |id: &str, x: f64, y: f64| {
        panel(
            id,
            PanelKind::Terminal,
            PlacementTarget::CanvasNode {
                canvas: cv(),
                node: NodeId::new(format!("{id}-node")).unwrap(),
                stack: DockId::new(format!("{id}-stack")).unwrap(),
                rect: rect(x, y, 100.0, 100.0),
            },
        )
    };
    let document = ok(
        document,
        vec![
            add(outer),
            add(plain),
            add(bound),
            node("in-plain", 100.0, 100.0),
            node("in-bound", 600.0, 600.0),
        ],
    );
    let area = |id: &str| AreaId::new(id).unwrap();
    assert_eq!(
        document.area_checkout(&cv(), &area("plain")),
        Some(&worktree)
    );
    assert_eq!(document.area_checkout(&cv(), &area("bound")), Some(&other));
    let moving = document.area_worktree_panels(&cv(), &area("outer"), &worktree);
    // The panel of the fixture lies in the outer area too; the one under the
    // bound area keeps its worktree.
    assert_eq!(
        moving,
        [
            PanelId::new("t1").unwrap(),
            PanelId::new("in-plain").unwrap()
        ]
    );
}

#[test]
fn a_new_area_goes_around_what_is_selected() {
    let at = Point { x: 20.0, y: 40.0 };
    assert_eq!(
        CanvasArea::new_rect(at, []),
        rect(20.0, 40.0, 1200.0, 800.0)
    );
    let around = [
        rect(0.0, 0.0, 100.0, 100.0),
        rect(300.0, 200.0, 100.0, 100.0),
    ];
    assert_eq!(
        CanvasArea::new_rect(at, around),
        rect(-40.0, -40.0, 480.0, 380.0)
    );
    assert_eq!(CanvasNote::new_rect(at), rect(20.0, 40.0, 240.0, 160.0));
}

#[test]
fn a_review_of_an_area_shows_its_terminals_or_its_whole_checkout() {
    let worktree = WorktreeId::new("w").unwrap();
    let mut document = ok(
        document(),
        vec![
            area("free", 0.0, 0.0, 800.0, 600.0),
            add(area_item(
                "bound",
                rect(1000.0, 0.0, 800.0, 600.0),
                Some("w"),
            )),
        ],
    );
    document.worktrees.insert(worktree.clone(), linked("/w"));
    let review = |area: &str, worktree: Option<&WorktreeId>| Panel {
        kind: PanelKind::Review,
        title: "Review".into(),
        canvas: None,
        worktree: worktree.cloned(),
        fields: cate_model::review::area_review_fields(&AreaId::new(area).unwrap()),
    };
    let shown = |review: &Panel| document.reviewed_panels(review);
    let only = |id: &str| Some([PanelId::new(id).unwrap()].into());
    assert_eq!(shown(&review("free", None)), only("t1"));
    assert_eq!(shown(&review("bound", Some(&worktree))), None);
    assert_eq!(shown(&review("bound", None)), only("t2"));
    assert_eq!(shown(&review("gone", None)), Some(Default::default()));

    // Clearing its source, or picking another one, lets go of the area.
    for source in [None, Some(PanelId::new("t2").unwrap())] {
        let id = PanelId::new("review").unwrap();
        let document = ok(
            document.clone(),
            vec![
                Operation::CreatePanel {
                    id: id.clone(),
                    panel: review("free", None),
                    target: PlacementTarget::window(cate_model::WindowId::new("main").unwrap()),
                },
                Operation::SetReviewSource {
                    id: id.clone(),
                    worktree: None,
                    source,
                },
            ],
        );
        assert_eq!(document.reviewed_panels(&document.panels[&id]), None);
    }
}
