//! Which way lines between panels, notes, skills and areas run, and what
//! flows along them.

use cate_model::relations::{
    FlowContent, FlowDirection, context_flow, context_receivers, context_sources,
    relation_highlight, relation_targets,
};
use cate_model::{
    AreaId, AreaPort, Canvas, CanvasArea, CanvasId, CanvasNode, CanvasNote, CanvasSkill,
    CanvasSkillId, Dock, DockId, Document, NodeId, NoteId, Panel, PanelId, PanelKind, Rect,
    Relation, RelationEnd, RelationId,
};

/// `t1` a terminal, `e1` an editor, `s1` a Surface, `n1` a note, `k1` a
/// skill, `a1.in` and `a1.out` the ports of an area.
fn end(name: &str) -> RelationEnd {
    let (id, port) = name.split_once('.').unwrap_or((name, ""));
    match &id[..1] {
        "a" => RelationEnd::Area {
            id: AreaId::new(id).unwrap(),
            port: match port {
                "in" => AreaPort::In,
                _ => AreaPort::Out,
            },
        },
        "n" => RelationEnd::Note {
            id: NoteId::new(id).unwrap(),
        },
        "k" => RelationEnd::Skill {
            id: CanvasSkillId::new(id).unwrap(),
        },
        _ => PanelId::new(id).unwrap().into(),
    }
}

fn name(end: &RelationEnd) -> String {
    match end {
        RelationEnd::Panel { id } => id.as_str().into(),
        RelationEnd::Note { id } => id.as_str().into(),
        RelationEnd::Skill { id } => id.as_str().into(),
        RelationEnd::Area { id, port } => {
            format!("{}.{}", id.as_str(), format!("{port:?}").to_lowercase())
        }
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn canvas(document: &mut Document) -> &mut Canvas {
    document.canvases.values_mut().next().unwrap()
}

/// Area a1 (0 to 1000) holds t1, e1, n1, k1 and area a2 (with t3); the rest
/// is outside.
fn world() -> Document {
    let mut document = Document::default();
    let mut world = Canvas::default();
    let nodes = [
        ("t1", PanelKind::Terminal, 100.0, 100.0),
        ("e1", PanelKind::Editor, 300.0, 100.0),
        ("t2", PanelKind::Terminal, 2000.0, 0.0),
        ("e2", PanelKind::Editor, 2000.0, 300.0),
        ("s1", PanelKind::Surface, 2000.0, 600.0),
        ("t3", PanelKind::Terminal, 620.0, 620.0),
    ];
    for (id, kind, x, y) in nodes {
        let panel = Panel {
            kind,
            title: id.into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        };
        document.panels.insert(PanelId::new(id).unwrap(), panel);
        let node = CanvasNode {
            rect: rect(x, y, 100.0, 100.0),
            dock: Dock::Stack {
                id: DockId::new(format!("s-{id}")).unwrap(),
                panels: vec![PanelId::new(id).unwrap()],
            },
            creation: 0,
        };
        world.nodes.insert(NodeId::new(id).unwrap(), node);
    }
    for (id, at) in [
        ("a1", rect(0.0, 0.0, 1000.0, 1000.0)),
        ("a2", rect(600.0, 600.0, 300.0, 300.0)),
    ] {
        let area = CanvasArea {
            rect: at,
            title: id.into(),
            color: None,
            worktree: None,
            creation: 0,
        };
        world.areas.insert(AreaId::new(id).unwrap(), area);
    }
    for (id, x, y) in [("n1", 100.0, 400.0), ("n2", 3000.0, 0.0)] {
        let note = CanvasNote {
            rect: rect(x, y, 100.0, 100.0),
            text: id.into(),
            color: None,
            author: None,
        };
        world.notes.insert(NoteId::new(id).unwrap(), note);
    }
    document.canvases.insert(CanvasId::new("c").unwrap(), world);
    skill(&mut document, "k1", &["pdf"]);
    document
}

fn skill(document: &mut Document, id: &str, names: &[&str]) {
    let skill = CanvasSkill {
        rect: rect(100.0, 600.0, 100.0, 40.0),
        names: names.iter().map(|name| (*name).into()).collect(),
        color: None,
    };
    let id = CanvasSkillId::new(id).unwrap();
    canvas(document).skills.insert(id, skill);
}

/// `lines` replace the relations; they keep their order.
fn lines(document: &mut Document, lines: &[(&str, &str)]) {
    let lines = lines.iter().enumerate().map(|(index, (from, to))| {
        let relation = Relation {
            from: end(from),
            to: end(to),
            from_side: None,
            to_side: None,
            waypoint: None,
        };
        let id = RelationId::new(format!("{index:02}-{from}-{to}")).unwrap();
        (id, relation)
    });
    document.relations = lines.collect();
}

/// The ends of a walk; those only reached through an area with a star.
fn walk(start: &str, direction: FlowDirection, relations: &[(&str, &str)]) -> Vec<String> {
    let mut document = Document::default();
    lines(&mut document, relations);
    let flow = context_flow(&document, &end(start), direction);
    let star = |direct: bool| if direct { "" } else { "*" };
    let ends = flow.ends.iter();
    ends.map(|found| name(&found.end) + star(found.direct))
        .collect()
}

fn into(start: &str, relations: &[(&str, &str)]) -> Vec<String> {
    walk(start, FlowDirection::In, relations)
}

#[test]
fn a_walk_holds_what_points_at_a_panel_and_stops_at_an_agent() {
    let relations = [("e1", "t1"), ("t1", "t2"), ("n1", "t1")];
    assert_eq!(into("t1", &relations), ["e1", "n1"]);
    assert_eq!(walk("t1", FlowDirection::Out, &relations), ["t2"]);
    // The sources of t1 are not handed on.
    assert_eq!(into("t2", &relations), ["t1"]);
}

#[test]
fn an_area_passes_on_what_flows_into_it_also_through_other_areas() {
    let relations = [
        ("e2", "a1.in"),
        ("n2", "a1.in"),
        ("a1.in", "t1"),
        ("a1.in", "a2.in"),
        ("a2.in", "t3"),
    ];
    assert_eq!(into("t1", &relations), ["e2*", "n2*"]);
    assert_eq!(into("t3", &relations), ["e2*", "n2*"]);
    assert_eq!(walk("e2", FlowDirection::Out, &relations), ["t1*", "t3*"]);
    // The two ports of an area are apart.
    assert!(into("t1", &[("e1", "a1.out"), ("a1.in", "t1")]).is_empty());
}

#[test]
fn an_end_is_listed_once_and_areas_in_a_circle_end() {
    let relations = [
        ("e1", "a1.in"),
        ("a1.in", "a2.in"),
        ("a2.in", "a1.in"),
        ("a1.in", "t1"),
        ("e1", "t1"),
        ("t1", "a1.in"),
    ];
    assert_eq!(into("t1", &relations), ["e1"]);
}

#[test]
fn sources_are_what_still_exists_and_no_empty_note() {
    let mut document = world();
    let notes = &mut canvas(&mut document).notes;
    let first = notes.get_mut(&NoteId::new("n1").unwrap()).unwrap();
    first.text = " Use pnpm\nnot npm\n".into();
    first.author = Some("Anna".into());
    notes.get_mut(&NoteId::new("n2").unwrap()).unwrap().text = " \n".into();
    lines(
        &mut document,
        &[
            ("n1", "t1"),
            ("n2", "t1"),
            ("e9", "t1"),
            ("e2", "a1.in"),
            ("k1", "a1.in"),
            ("a1.in", "t1"),
        ],
    );
    let sources = context_sources(&document, &PanelId::new("t1").unwrap());
    let given: Vec<_> = sources
        .iter()
        .map(|source| (name(&source.end), source.name(), source.direct))
        .collect();
    assert_eq!(
        given,
        [
            ("n1".into(), "Use pnpm", true),
            ("e2".into(), "e2", false),
            ("k1".into(), "pdf", false),
        ]
    );
    let note = FlowContent::Note {
        text: "Use pnpm\nnot npm",
        author: Some("Anna"),
    };
    assert_eq!(sources[0].content, note);
}

#[test]
fn a_skill_reached_twice_is_given_once_by_its_own_line() {
    let mut document = world();
    skill(&mut document, "k1", &["pdf", "docx"]);
    skill(&mut document, "k2", &["pdf"]);
    let mut given = |relations: &[(&str, &str)]| {
        lines(&mut document, relations);
        let sources = context_sources(&document, &PanelId::new("t1").unwrap());
        let sources = sources.iter().map(|source| {
            let from = name(&source.end);
            (
                format!("{from} {}", source.name()),
                source.direct,
                source.shared,
            )
        });
        sources.collect::<Vec<_>>()
    };
    assert_eq!(
        given(&[("k1", "t1")]),
        [
            ("k1 pdf".into(), true, true),
            ("k1 docx".into(), true, true)
        ]
    );
    assert_eq!(
        given(&[("k1", "a1.in"), ("a1.in", "t1"), ("k2", "t1")]),
        [
            ("k1 docx".into(), false, false),
            ("k2 pdf".into(), true, false)
        ]
    );
}

#[test]
fn what_is_selected_lights_its_lines_and_the_far_ends() {
    let mut document = world();
    let relations = [
        ("e2", "a1.in"),
        ("a1.in", "t1"),
        ("t1", "t2"),
        ("t2", "t3"),
        ("n1", "a1.in"),
    ];
    lines(&mut document, &relations);
    let lit = |start: &str| {
        let lit = relation_highlight(&document, [end(start)]);
        let lines = lit.relations.iter().map(|id| id.as_str()[3..].to_owned());
        [
            lit.ends.iter().map(name).collect::<Vec<_>>().join(" "),
            lines.collect::<Vec<_>>().join(" "),
        ]
    };
    assert_eq!(lit("t1"), ["e2 t2 n1", "e2-a1.in a1.in-t1 t1-t2 n1-a1.in"]);
    assert_eq!(lit("n1"), ["t1", "a1.in-t1 n1-a1.in"]);
    let t1 = PanelId::new("t1").unwrap();
    assert_eq!(
        context_receivers(&document, &t1),
        [PanelId::new("t2").unwrap()]
    );
}

fn way(document: &Document, a: &str, b: &str) -> Option<String> {
    let (a, b) = (end(a), end(b));
    let (from, to) = document.relation_way(&a, &b)?;
    Some(format!("{} > {}", name(from), name(to)))
}

#[test]
fn context_flows_into_terminals_and_areas_only() {
    let document = world();
    let problem = |from: &str, to: &str| document.relation_problem(&end(from), &end(to));
    for (from, to) in [
        ("e1", "t1"),
        ("t1", "t2"),
        ("n1", "a1.in"),
        ("k1", "t1"),
        ("k1", "a1.in"),
    ] {
        assert_eq!(problem(from, to), None, "{from} > {to}");
    }
    let receives = Some("context flows into terminals and areas only");
    assert_eq!(problem("t1", "e1"), receives);
    assert_eq!(problem("n1", "e1"), receives);
    assert_eq!(problem("t1", "k1"), Some("nothing flows into a skill"));
    assert_eq!(problem("t1", "n1"), Some("nothing flows into a note"));
    assert_eq!(problem("t1", "t1"), Some("nothing can relate to itself"));
}

#[test]
fn a_line_runs_the_way_it_was_dragged_or_the_only_way_it_can() {
    let document = world();
    for (a, b, line) in [
        ("t1", "t2", Some("t1 > t2")),
        ("t2", "t1", Some("t2 > t1")),
        ("e1", "t1", Some("e1 > t1")),
        ("t1", "e1", Some("e1 > t1")),
        ("t1", "n1", Some("n1 > t1")),
        ("t1", "k1", Some("k1 > t1")),
        ("e1", "e2", None),
        ("n1", "n2", None),
    ] {
        assert_eq!(way(&document, a, b).as_deref(), line, "{a} to {b}");
    }
}

#[test]
fn a_line_passes_a_port_from_left_to_right_from_whichever_end_it_is_dragged() {
    let document = world();
    for (a, b, line) in [
        ("t2", "a1.in", "t2 > a1.in"),
        ("t1", "a1.in", "a1.in > t1"),
        ("t1", "a1.out", "t1 > a1.out"),
        ("t2", "a1.out", "a1.out > t2"),
        ("a1.in", "a2.in", "a1.in > a2.in"),
        ("a2.out", "a1.out", "a2.out > a1.out"),
    ] {
        assert_eq!(way(&document, a, b).as_deref(), Some(line), "{a} to {b}");
        assert_eq!(way(&document, b, a).as_deref(), Some(line), "{b} to {a}");
    }
}

#[test]
fn what_is_inside_a_port_follows_the_one_rule_for_areas() {
    let mut document = world();
    let a2 = AreaId::new("a2").unwrap();
    // Nested areas with one center.
    let areas = &mut canvas(&mut document).areas;
    areas.get_mut(&a2).unwrap().rect = rect(250.0, 250.0, 500.0, 500.0);
    let line = |document: &Document, a, b| way(document, a, b).unwrap();
    assert_eq!(line(&document, "a1.out", "a2.out"), "a2.out > a1.out");
    assert_eq!(line(&document, "a2.in", "a1.in"), "a1.in > a2.in");
    // t3 lies in both, so it is in the smaller one, which is not in the other.
    let canvas = canvas(&mut document);
    canvas.areas.get_mut(&a2).unwrap().rect = rect(600.0, 600.0, 900.0, 900.0);
    let t3 = canvas.nodes.get_mut(&NodeId::new("t3").unwrap()).unwrap();
    t3.rect = rect(700.0, 700.0, 100.0, 100.0);
    assert_eq!(line(&document, "t3", "a1.in"), "t3 > a1.in");
    assert_eq!(line(&document, "t3", "a2.in"), "a2.in > t3");
}

#[test]
fn a_connection_is_offered_to_what_has_none_yet_either_way() {
    let mut document = world();
    skill(&mut document, "k2", &["pdf"]);
    skill(&mut document, "k3", &["docx", "xlsx"]);
    let offered = |document: &Document, start: &str| {
        let targets = relation_targets(document, &end(start)).into_iter();
        targets.map(|target| target.label).collect::<Vec<_>>()
    };
    assert_eq!(
        offered(&document, "t1"),
        ["e1", "e2", "t2", "t3", "Skill pdf", "Skills docx, xlsx"]
    );
    assert_eq!(offered(&document, "e1"), ["t1", "t2", "t3"]);
    assert_eq!(offered(&document, "s1"), [""; 0]);
    lines(&mut document, &[("t2", "t1"), ("k1", "t1"), ("e1", "t1")]);
    assert_eq!(offered(&document, "t1"), ["e2", "t3", "Skills docx, xlsx"]);
    assert_eq!(offered(&document, "k2"), ["t1", "t2", "t3"]);
}
