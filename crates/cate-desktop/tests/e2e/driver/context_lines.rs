//! Lines that carry context to and from notes and areas, and what an agent's
//! footer says about them.

use super::{
    App, Element, MouseButton, MousePhase,
    areas::{area, note, rect},
    zoom::empty_canvas,
};
use cate_model::{
    AreaId, AreaPort, CanvasItem, CanvasSkill, CanvasSkillId, DockId, NodeId, NoteId, Operation,
    Panel, PanelId, PanelKind, PlacementTarget, Rect, Relation, RelationEnd, RelationId,
};
use serde_json::json;

const NOTE_PORT: &str = "Drag to a terminal or an area to give it this note";
const IN: &str = "Context into this area. Drag to or from it to connect";
const OUT: &str = "Context out of this area. Drag to or from it to connect";

type At = (f64, f64);

fn note_end(id: &str) -> RelationEnd {
    RelationEnd::Note {
        id: NoteId::new(id).unwrap(),
    }
}

fn port_end(id: &str, port: AreaPort) -> RelationEnd {
    RelationEnd::Area {
        id: AreaId::new(id).unwrap(),
        port,
    }
}

fn panel_end(id: &str) -> RelationEnd {
    PanelId::new(id).unwrap().into()
}

fn line(id: &str, from: RelationEnd, to: RelationEnd) -> Operation {
    Operation::AddRelation {
        id: RelationId::new(id).unwrap(),
        relation: Relation {
            from,
            to,
            from_side: None,
            to_side: None,
            waypoint: None,
        },
    }
}

impl App {
    fn put_terminal(&mut self, id: &str, rect: Rect) {
        let canvas = self.only_canvas();
        self.edit_document(vec![Operation::CreatePanel {
            id: PanelId::new(id).unwrap(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "Worker".into(),
                fields: Default::default(),
                canvas: None,
                worktree: None,
            },
            target: PlacementTarget::CanvasNode {
                canvas,
                node: NodeId::new(format!("{id}-node")).unwrap(),
                stack: DockId::new(format!("{id}-stack")).unwrap(),
                rect,
            },
        }]);
    }

    fn put_items(&mut self, items: Vec<CanvasItem>) {
        self.put_on_canvas(items);
    }

    fn lines(&self) -> Vec<(RelationEnd, RelationEnd)> {
        let relations = self.document().relations.into_values();
        relations.map(|line| (line.from, line.to)).collect()
    }

    fn wait_line_between(&mut self, from: &RelationEnd, to: &RelationEnd) {
        self.wait_for(&format!("a line from {from:?} to {to:?}"), |app| {
            let line = (from.clone(), to.clone());
            app.lines().contains(&line).then_some(())
        });
    }

    fn let_go(&mut self, at: At) {
        self.mouse(MousePhase::Up, MouseButton::Left, at, 1);
    }

    /// The mark that a line shows under the pointer.
    fn mark(&mut self, zoom: f64) -> Option<Element> {
        let mark = self.find("AXButton", "Remove connection")?;
        let (x, y) = mark.center();
        let shapes = self.shapes().into_iter();
        let mut drawn = shapes.filter(|shape| {
            (shape.width - 16.0 * zoom).abs() < 0.6
                && shape.color.ends_with("ff")
                && (shape.x + shape.width / 2.0 - x).abs() < 0.6
                && (shape.y + shape.height / 2.0 - y).abs() < 0.6
        });
        drawn.next().map(|_| mark)
    }
}

#[test]
fn lines_to_notes_and_area_ports_scale_as_a_whole_with_the_canvas() {
    let mut app = App::start("context-zoom", &[], None);
    let chrome = empty_canvas(&mut app);
    app.put_items(vec![
        area("api", "API", rect(260.0, 60.0, 240.0, 380.0)),
        note("rule", "Use pnpm", rect(20.0, 110.0, 160.0, 110.0), None),
        note("inner", "Inside", rect(290.0, 120.0, 130.0, 80.0), None),
    ]);
    app.edit_document(vec![
        line("in", note_end("rule"), port_end("api", AreaPort::In)),
        line("out", note_end("inner"), port_end("api", AreaPort::Out)),
    ]);
    app.wait_element("AXButton", IN);
    app.wait_element("AXButton", OUT);
    app.wait_for("both lines", |app| {
        let elements = app.elements().into_iter();
        let marks = elements.filter(|element| element.label == "Remove connection");
        (marks.count() == 2).then_some(())
    });
    app.scales_as_a_whole(("AXGroup", "Area API"), &chrome);
}

/// A drag starts at any end, and context flows the way the ends allow.
#[test]
fn notes_ports_and_terminals_are_connected_by_dragging() {
    let mut app = App::start("context-drag", &[], None);
    empty_canvas(&mut app);
    app.put_items(vec![
        area("api", "API", rect(20.0, 60.0, 300.0, 360.0)),
        note("rule", "Use pnpm", rect(60.0, 140.0, 160.0, 110.0), None),
    ]);
    app.put_terminal("worker", rect(460.0, 60.0, 300.0, 260.0));
    app.settled("Worker");
    let (rule, worker) = (note_end("rule"), panel_end("worker"));
    let (into, out) = (
        port_end("api", AreaPort::In),
        port_end("api", AreaPort::Out),
    );

    // The port of a note comes with the pointer.
    let on_note = app.wait_element("AXGroup", "Note").center();
    app.move_to(on_note);
    let from = app.wait_element("AXButton", NOTE_PORT).center();
    let at = app.wait_element("AXButton", OUT).center();
    app.drag_and_hold(from, at);
    app.wait_for("the dragged curve", |app| app.curves("cc").pop());
    assert!(
        app.outlined().is_empty(),
        "only the port stands out, not its area"
    );
    app.let_go(at);
    app.wait_line_between(&rule, &out);

    let tab = app.wait_element("AXRadioButton", "Worker").center();
    let over = (tab.0 + 30.0, tab.1 + 60.0);
    app.drag_and_hold(at, over);
    app.wait_for("one outlined panel", |app| {
        (app.outlined().len() == 1).then_some(())
    });
    app.let_go(over);
    app.wait_line_between(&out, &worker);

    // Into the area flows what is dropped on or dragged from its other port.
    let port = app.wait_element("AXButton", IN).center();
    app.drag_and_hold(port, over);
    app.let_go(over);
    app.wait_line_between(&worker, &into);
    assert_eq!(app.lines().len(), 3);

    // Selecting the note lights up its way to the terminal and no other line.
    app.press_at(MouseButton::Left, on_note);
    app.wait_for("one lit way and one idle line", |app| {
        let paths = app.curves("");
        let mut colors: Vec<_> = paths.into_iter().map(|path| path.color).collect();
        colors.sort();
        colors.dedup();
        (colors.len() == 2).then_some(())
    });

    // Dropped on empty canvas it opens a surface that gives into the area.
    let empty = (port.0 + 200.0, port.1 + 260.0);
    app.drag_and_hold(port, empty);
    app.let_go(empty);
    app.wait_element("AXGroup", "Open a surface");
    app.wait_for("the surface's line into the area", |app| {
        let mut lines = app.lines().into_iter();
        let surface = |end: &RelationEnd| {
            let panel = end.panel();
            panel.is_some_and(|panel| panel.as_str().starts_with("surface"))
        };
        lines.find(|(from, to)| surface(from) && to == &into)
    });
}

#[test]
fn a_line_is_removed_where_it_is_clicked_and_bends_where_it_is_dragged() {
    let mut app = App::start("context-line", &[], None);
    empty_canvas(&mut app);
    // Low enough that no bar covers the line at 200%.
    app.put_items(vec![
        area("api", "API", rect(360.0, 200.0, 120.0, 200.0)),
        note("rule", "Use pnpm", rect(80.0, 250.0, 120.0, 100.0), None),
    ]);
    let ends = (note_end("rule"), port_end("api", AreaPort::In));
    app.edit_document(vec![line("in", ends.0.clone(), ends.1.clone())]);
    let waypoint = |app: &App| {
        let relations = app.document().relations.into_values();
        relations.map(|line| line.waypoint).next().flatten()
    };
    for percent in [50, 100, 200] {
        app.zoom_to(percent);
        let zoom = f64::from(percent) / 100.0;
        let note = app.wait_element("AXGroup", "Note");
        let port = app.wait_element("AXButton", IN).center();
        assert!(
            (port.1 - note.center().1).abs() < 1.0,
            "the line is straight"
        );
        let start = note.x + note.width;
        let quarter = (start + (port.0 - start) / 4.0, port.1);
        app.move_to((quarter.0, quarter.1 + 10.0 * zoom));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(app.mark(zoom).is_none(), "off the line at {percent}%");
        app.move_to((quarter.0, quarter.1 + 7.0 * zoom));
        let mark = app.wait_for("the mark on the line", |app| app.mark(zoom));
        assert_eq!(mark.help, "Click to remove, drag to bend");
        let (x, y) = mark.center();
        assert!(
            (x - quarter.0).abs() < 1.0 && (y - quarter.1).abs() < 1.0,
            "{mark:?} is not nearest to the pointer at {quarter:?}"
        );
        if percent == 200 {
            app.picture("context-line-mark.png");
        }

        let to = (quarter.0, quarter.1 + 50.0 * zoom);
        app.drag_and_hold(quarter, to);
        app.wait_for("no mark while it bends", |app| {
            app.mark(zoom).is_none().then_some(())
        });
        app.let_go(to);
        let bent = app.wait_for("the bent line", |app| waypoint(app));
        // Its middle went as far as the pointer: 50 down on the canvas.
        assert!((bent.x - 280.0).abs() < 2.0, "{bent:?}");
        assert!((bent.y - 350.0).abs() < 2.0, "{bent:?}");
        app.key("cmd-z");
        app.wait_for("the straight line", |app| {
            waypoint(app).is_none().then_some(())
        });

        app.move_to((quarter.0 + 1.0, quarter.1));
        app.wait_for("the mark again", |app| app.mark(zoom));
        app.mouse(MousePhase::Down, MouseButton::Left, quarter, 1);
        // The canvas follows a press on it from the next frame on.
        app.wait_for("the press to be taken", |app| {
            app.mark(zoom).is_none().then_some(())
        });
        app.let_go(quarter);
        app.wait_for("the line to go", |app| app.lines().is_empty().then_some(()));
        app.key("cmd-z");
        app.wait_line_between(&ends.0, &ends.1);
    }

    // The line follows a note while it moves.
    app.zoom_to(100);
    let starts_at_note = |app: &mut App| {
        let note = app.find("AXGroup", "Note")?;
        let edge = note.x + note.width;
        let mut paths = app.curves("").into_iter();
        paths.find(|path| (path.x - edge).abs() < 3.0)?;
        Some(note)
    };
    let note = app.wait_for("a line at the note", starts_at_note);
    let grip = (note.x + 30.0, note.y + 12.0);
    app.drag_and_hold(grip, (grip.0, grip.1 + 80.0));
    app.wait_for("the line at the moving note", |app| {
        starts_at_note(app).filter(|moved| moved.y > note.y + 60.0)
    });
    app.let_go((grip.0, grip.1 + 80.0));
    app.key("cmd-z");
    app.wait_for("the note back", |app| {
        let now = app.find("AXGroup", "Note")?;
        ((now.y - note.y).abs() < 1.0).then_some(())
    });

    // The right button moves the canvas there as everywhere.
    app.zoom_to(100);
    let before = app.wait_element("AXGroup", "Note").center();
    let port = app.wait_element("AXButton", IN).center();
    let on_line = (port.0 - 60.0, port.1);
    let to = (on_line.0 + 40.0, on_line.1 + 30.0);
    app.move_to(on_line);
    app.mouse(MousePhase::Down, MouseButton::Right, on_line, 1);
    // A drag follows a press the canvas has drawn after.
    std::thread::sleep(std::time::Duration::from_millis(200));
    app.mouse(MousePhase::Drag, MouseButton::Right, to, 1);
    app.wait_for("the canvas to move", |app| {
        let now = app.find("AXGroup", "Note")?.center();
        ((now.0 - before.0 - 40.0).abs() < 1.0 && (now.1 - before.1 - 30.0).abs() < 1.0)
            .then_some(())
    });
    app.mouse(MousePhase::Up, MouseButton::Right, to, 1);
    assert_eq!(app.lines().len(), 1);
}

#[test]
fn an_agents_footer_shows_what_flows_in_what_was_sent_and_where_it_goes() {
    let mut app = App::start_for_review("context-footer", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    let document = app.document();
    let mut nodes = document.canvases.values().next().unwrap().nodes.values();
    let beside = nodes.next().unwrap().rect;
    let mut panels = document.panels.iter();
    let (panel, _) = panels
        .find(|(_, record)| record.kind == PanelKind::Terminal)
        .unwrap();
    let agent_end = RelationEnd::from(panel.clone());
    let left = rect(beside.x - 260.0, beside.y, 200.0, 120.0);
    app.put_items(vec![note("rule", "Use pnpm\nhere", left, None)]);
    app.put_terminal(
        "worker",
        rect(
            beside.x + beside.width + 60.0,
            beside.y,
            beside.width,
            beside.height,
        ),
    );
    app.edit_document(vec![
        line("in", note_end("rule"), agent_end.clone()),
        line("out", agent_end, panel_end("worker")),
    ]);
    app.wait_element("AXButton", "Connected context: Next message");
    let gives = app.wait_element("AXButton", "Insert note Use pnpm");
    let arrow = app.wait_element("AXImage", "Flows to");
    let gets = app.wait_element("AXButton", "Insert reference to Worker");
    assert!(gives.x < arrow.x && arrow.x < gets.x);
    app.picture("context-footer.png");

    // It goes with the next prompt, and the footer says so for a while.
    agent.report(&mut app, "UserPromptSubmit", json!({"prompt": "Go on."}));
    app.wait_element("AXButton", "Connected context: Sent");
    app.wait_element("AXButton", "Connected context: Auto");

    // What the runtime would send opens in an editor of its own.
    app.click_at_rest("AXButton", "Connected context: Auto");
    app.wait_element("AXRadioButton", "Context.md");
    app.wait_for("the text of the preview", |app| {
        let text = app.find("AXTextArea", "File contents")?;
        (text.value.contains("<cate-context>") && text.value.contains("Use pnpm")).then_some(())
    });

    // As text to read and change, without the file tree beside it.
    assert!(app.find("AXTextField", "Filter files").is_none());

    let chip = app.standing_still("AXButton", "Insert note Use pnpm");
    // A click pastes the note's text on one line, which sends nothing.
    app.press_at(MouseButton::Left, chip);
    let asked = agent.folder.join("asked");
    app.wait_for("the note at the prompt", |_| {
        let typed = std::fs::read_to_string(&asked).unwrap_or_default();
        typed.contains("Use pnpm here ").then_some(())
    });
    app.press_at(MouseButton::Right, chip);
    app.wait_element("AXMenuItem", "Insert text");
    assert!(app.find("AXMenuItem", "Reveal panel").is_none());
    app.click("AXMenuItem", "Disconnect");
    app.wait_gone("AXButton", "Insert note Use pnpm");
    app.wait_for("the line to be gone", |app| {
        (app.lines().len() == 1).then_some(())
    });
    // A skill list shows each of its skills, and one line brings them all.
    let below = rect(beside.x - 260.0, beside.y + 200.0, 200.0, 120.0);
    let id = CanvasSkillId::new("docs").unwrap();
    app.put_items(vec![CanvasItem::Skill {
        id: id.clone(),
        skill: CanvasSkill {
            rect: below,
            names: vec!["docx".into(), "xlsx".into()],
        },
    }]);
    let agent_end = RelationEnd::from(panel.clone());
    app.edit_document(vec![line("list", RelationEnd::Skill { id }, agent_end)]);
    app.wait_element("AXButton", "Insert reference to skill xlsx");
    let chip = app.standing_still("AXButton", "Insert reference to skill docx");
    app.press_at(MouseButton::Right, chip);
    app.click("AXMenuItem", "Disconnect the Whole List");
    app.wait_gone("AXButton", "Insert reference to skill docx");
    app.wait_gone("AXButton", "Insert reference to skill xlsx");
    assert_eq!(app.lines().len(), 1);

    // What only receives from this panel has no line to take away here.
    let chip = app.standing_still("AXButton", "Insert reference to Worker");
    app.press_at(MouseButton::Right, chip);
    app.wait_element("AXMenuItem", "Reveal panel");
    assert!(app.find("AXMenuItem", "Disconnect").is_none());
}
