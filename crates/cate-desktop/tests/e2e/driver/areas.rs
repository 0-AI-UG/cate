//! Areas and notes on the canvas.

use super::{
    App, Element, MouseButton, MousePhase, artifact, open_worktrees_menu, questions::runs,
    zoom::empty_canvas,
};
use cate_model::{
    AreaId, Canvas, CanvasArea, CanvasId, CanvasItem, CanvasNote, NodeId, NoteId, Operation,
    PanelKind, Rect, Relation, RelationEnd, RelationId,
};
use serde_json::json;
use std::{fs, time::Duration};

const FRAMES: Duration = Duration::from_millis(100);

pub(super) fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

pub(super) fn area(id: &str, title: &str, rect: Rect) -> CanvasItem {
    CanvasItem::Area {
        id: AreaId::new(id).unwrap(),
        area: CanvasArea {
            rect,
            title: title.into(),
            worktree: None,
            creation: 0,
        },
    }
}

pub(super) fn note(id: &str, text: &str, rect: Rect, author: Option<&str>) -> CanvasItem {
    CanvasItem::Note {
        id: NoteId::new(id).unwrap(),
        note: CanvasNote {
            rect,
            text: text.into(),
            author: author.map(Into::into),
        },
    }
}

impl App {
    /// The only canvas of the workspace.
    pub(super) fn only_canvas(&self) -> CanvasId {
        let document = self.document();
        let mut canvases = document.canvases.into_keys();
        canvases.next().expect("a canvas")
    }

    /// Another client puts these on the canvas.
    pub(super) fn put_on_canvas(&mut self, items: Vec<CanvasItem>) {
        let canvas = self.only_canvas();
        let add = |item| Operation::AddItem {
            canvas: canvas.clone(),
            item,
        };
        self.edit_document(items.into_iter().map(add).collect());
    }

    fn canvas(&self) -> Canvas {
        let document = self.document();
        document.canvases.into_values().next().expect("a canvas")
    }

    fn wait_canvas(&mut self, what: &str, holds: impl Fn(&Canvas) -> bool) -> Canvas {
        self.wait_for(what, |app| Some(app.canvas()).filter(&holds))
    }

    fn carry(&mut self, from: (f64, f64), by: (f64, f64)) {
        self.drag(from, (from.0 + by.0, from.1 + by.1));
    }

    /// Opens the menu of what is at a point and picks a row.
    fn pick_at(&mut self, at: (f64, f64), row: &str) {
        self.mouse(MousePhase::Move, MouseButton::Right, at, 0);
        self.mouse(MousePhase::Down, MouseButton::Right, at, 1);
        // The canvas opens its menu when a press it has seen ends.
        std::thread::sleep(FRAMES);
        self.mouse(MousePhase::Up, MouseButton::Right, at, 1);
        self.click("AXMenuItem", row);
    }
}

/// On the title of an area.
fn header(area: &Element, zoom: f64) -> (f64, f64) {
    (area.x + 40.0 * zoom, area.y + 18.0 * zoom)
}

#[test]
fn areas_and_notes_scale_as_a_whole_with_the_canvas() {
    let mut app = App::start("areas-zoom", &[], None);
    let chrome = empty_canvas(&mut app);
    app.put_on_canvas(vec![
        area("api", "API", rect(40.0, 60.0, 460.0, 380.0)),
        area("nested", "Tests", rect(60.0, 240.0, 300.0, 180.0)),
        note(
            "todo",
            "- use pnpm\n- a line that is too long for the note, so it goes on below",
            rect(120.0, 110.0, 240.0, 110.0),
            Some("Another device"),
        ),
    ]);
    app.wait_element("AXGroup", "Area Tests");
    let written = app.wait_element("AXGroup", "Note");
    assert!(written.value.contains("use pnpm"), "{written:?}");
    app.scales_as_a_whole(("AXGroup", "Area API"), &chrome);
}

#[test]
fn zoom_to_fit_and_the_minimap_include_areas_and_notes() {
    let mut app = App::start("areas-fit", &[], None);
    empty_canvas(&mut app);
    app.put_on_canvas(vec![
        area("far", "Far", rect(-1600.0, -1000.0, 800.0, 600.0)),
        note("near", "Near", rect(0.0, 0.0, 240.0, 160.0), None),
    ]);
    app.wait_for("the canvas to hold both", |app| {
        app.key("cmd-1");
        let [left, top, width, height] = app.scene();
        let inside = |element: super::Element| {
            element.x >= left
                && element.y >= top
                && element.x + element.width <= left + width
                && element.y + element.height <= top + height
        };
        let both = inside(app.find("AXGroup", "Area Far")?) && inside(app.find("AXGroup", "Note")?);
        both.then_some(())
    });
    app.key("shift-cmd-m");
    app.wait_element("AXGroup", "Minimap");
    app.picture("areas-minimap.png");
}

#[test]
fn a_note_is_made_written_and_taken_back() {
    let mut app = App::start("notes-write", &[], None);
    empty_canvas(&mut app);
    for zoom in [50, 100, 200] {
        app.zoom_to(zoom);
        app.pick_at((500.0, 400.0), "New Note");
        let canvas = app.wait_canvas("a note", |canvas| canvas.notes.len() == 1);
        assert_eq!(canvas.notes.values().next().unwrap().rect.width, 240.0);
        app.wait_for("the note to take the keyboard", |app| {
            app.find("AXTextArea", "Note text")
                .filter(|field| field.focused)
        });
        app.text("- first");
        app.key("enter");
        app.text("second");
        app.key("cmd-enter");
        app.wait_canvas("the list the note goes on with", |canvas| {
            canvas
                .notes
                .values()
                .all(|note| note.text == "- first\n- second")
        });
        app.picture(&format!("note-{zoom}.png"));
        app.key("backspace");
        app.wait_canvas("no note", |canvas| canvas.notes.is_empty());
        app.key("cmd-z");
        app.wait_canvas("the note again", |canvas| canvas.notes.len() == 1);
        let at = app.wait_element("AXGroup", "Note").center();
        app.pick_at(at, "Remove Note");
        app.wait_canvas("no note", |canvas| canvas.notes.is_empty());
    }
}

#[test]
fn an_area_goes_around_the_selection_and_moves_with_all_it_holds() {
    let mut app = App::start("areas-move", &[], None);
    empty_canvas(&mut app);
    app.put_on_canvas(vec![
        note("a", "In it", rect(400.0, 240.0, 120.0, 60.0), None),
        note("b", "In it too", rect(400.0, 320.0, 120.0, 60.0), None),
    ]);
    app.wait_for("both notes to show", |app| {
        let elements = app.elements();
        let notes = elements.iter().filter(|element| element.label == "Note");
        (notes.count() == 2).then_some(())
    });
    app.key("cmd-a");
    let button = app
        .wait_element("AXButton", "Notes, areas and skills")
        .center();
    app.point_at(button);
    app.click_at_rest("AXMenuItem", "Area around selection");
    app.wait_for("the title to take the keyboard", |app| {
        app.find("AXTextField", "Area title")
            .filter(|field| field.focused)
    });
    app.key("cmd-a");
    app.text("Work");
    app.key("enter");
    let around = app.wait_canvas("an area named Work", |canvas| {
        canvas.areas.values().any(|area| area.title == "Work")
    });
    let area = around.areas.values().next().unwrap().rect;
    assert!(around.notes.values().all(|note| area.contains(note.rect)));
    for zoom in [50, 100, 200] {
        app.zoom_to(zoom);
        let scale = f64::from(zoom) / 100.0;
        let before = app.canvas();
        let shown = app.wait_element("AXGroup", "Area Work");
        app.carry(header(&shown, scale), (100.0 * scale, 60.0 * scale));
        let moved = app.wait_canvas("the area to move", |canvas| canvas.areas != before.areas);
        let from = before.areas.values().next().unwrap().rect;
        let to = moved.areas.values().next().unwrap().rect;
        let by = |to: Rect, from: Rect| ((to.x - from.x).round(), (to.y - from.y).round());
        assert_eq!(by(to, from), (100.0, 60.0), "at {zoom}%");
        for (id, note) in &moved.notes {
            let was = before.notes[id].rect;
            assert_eq!(by(note.rect, was), (100.0, 60.0));
        }
        app.standing_still("AXGroup", "Area Work");
        let shown = app.wait_element("AXGroup", "Area Work");
        // The left edge: dragging the far corner would leave the window at 200%.
        // Inside the left edge and its border, which scale with the canvas.
        // Dragging the far corner would leave the window at 200%.
        let edge = (shown.x + 3.0 * scale, shown.center().1);
        app.carry(edge, (-40.0 * scale, 0.0));
        let grown = app.wait_canvas("the area to grow", |canvas| canvas.areas != moved.areas);
        assert_eq!(
            grown.areas.values().next().unwrap().rect.width.round(),
            (to.width + 40.0).round()
        );
        assert_eq!(grown.notes, moved.notes);
        app.key("cmd-z");
        app.wait_canvas("the size from before", |canvas| canvas.areas == moved.areas);
        app.key("cmd-z");
        app.wait_canvas("all of it back in one step", |canvas| *canvas == before);
    }
    app.picture("area-selected.png");
}

#[test]
fn deleting_an_area_asks_what_goes_with_it() {
    let mut app = App::start("areas-delete", &[], None);
    empty_canvas(&mut app);
    app.put_on_canvas(vec![
        area("work", "Work", rect(96.0, 96.0, 480.0, 360.0)),
        note("in", "In it", rect(144.0, 192.0, 240.0, 120.0), None),
    ]);
    let shown = app.wait_element("AXGroup", "Area Work");
    app.press_at(MouseButton::Left, header(&shown, 1.0));
    app.key("backspace");
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Cancel");
    assert_eq!(app.canvas().areas.len(), 1);
    app.pick_at(header(&shown, 1.0), "Delete Area\u{2026}");
    app.click("AXButton", "Delete Area Only");
    app.wait_canvas("only the note", |canvas| {
        canvas.areas.is_empty() && canvas.notes.len() == 1
    });
    app.key("cmd-z");
    let shown = app.wait_element("AXGroup", "Area Work");
    app.pick_at(header(&shown, 1.0), "Delete Area\u{2026}");
    app.click("AXButton", "Delete Area and Everything in It");
    app.wait_canvas("nothing left", |canvas| canvas.items().next().is_none());
    app.key("cmd-z");
    app.wait_canvas("both again", |canvas| {
        canvas.areas.len() == 1 && canvas.notes.len() == 1
    });
}

/// P1-C13: what is made in a bound area works in its worktree, and a full area
/// grows for it.
#[test]
fn a_terminal_made_in_a_bound_area_works_there_and_the_area_makes_room() {
    let mut app = App::start("areas-bound", &[("a.txt", "one\n")], None);
    open_worktrees_menu(&mut app);
    app.click("AXButton", "Create new worktree\u{2026}");
    app.wait_element("AXTextField", "What are you working on?");
    app.text("side");
    app.key("enter");
    app.wait_element("AXGroup", "side");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    let side = app.wait_for("the record of the worktree", |app| {
        app.document().worktrees.into_keys().next()
    });
    app.zoom_to(100);
    let mut api = area("api", "API", rect(20.0, 40.0, 760.0, 560.0));
    if let CanvasItem::Area { area, .. } = &mut api {
        area.worktree = Some(side.clone());
    }
    app.put_on_canvas(vec![api]);
    let shown = app.wait_element("AXGroup", "Area API");
    app.press_at(MouseButton::Left, header(&shown, 1.0));
    for (made, zoom) in [50, 100, 200].into_iter().enumerate() {
        app.zoom_to(zoom);
        app.click("AXButton", "Add Terminal");
        app.wait_element("AXButton", "Create new terminal at position 1");
        if made > 0 {
            app.picture(&format!("area-grows-{zoom}.png"));
        }
        app.key("enter");
        let canvas = app.wait_canvas("another terminal", |canvas| canvas.nodes.len() == made + 1);
        let area = canvas.areas.values().next().unwrap().rect;
        for node in canvas.nodes.values() {
            assert!(area.contains(node.rect), "{:?} in {area:?}", node.rect);
        }
        assert_eq!(area != rect(20.0, 40.0, 760.0, 560.0), made > 0, "{area:?}");
        let document = app.document();
        let mut panels = document.panels.values();
        assert!(panels.all(|panel| {
            panel.kind != PanelKind::Terminal || panel.worktree.as_ref() == Some(&side)
        }));
    }
}

impl App {
    /// Picks `row` in the worktree switch of the header of the one area.
    fn switch_area(&mut self, name: &str, row: &str) {
        let shown = self.wait_element("AXGroup", name);
        let switch = self.wait_for("the switch of the area", |app| {
            let buttons = app.named("AXButton", "Worktree").into_iter();
            let mut buttons =
                buttons.filter(|button| button.y >= shown.y && button.center().1 < shown.y + 36.0);
            buttons.next()
        });
        self.press_at(MouseButton::Left, switch.center());
        self.click("AXMenuItem", row);
    }
}

/// Binding an area moves its panels into the worktree and asks once about
/// those that would lose work. Unbinding leaves them there.
#[test]
fn binding_an_area_moves_its_panels_and_asks_once() {
    let mut app = App::start("areas-binding", &[("a.txt", "one\n")], None);
    open_worktrees_menu(&mut app);
    app.click("AXButton", "Create new worktree\u{2026}");
    app.wait_element("AXTextField", "What are you working on?");
    app.text("side");
    app.key("enter");
    app.wait_element("AXGroup", "side");
    app.key("escape");
    app.wait_gone("AXMenu", "Worktrees");
    let side = app.wait_for("the record of the worktree", |app| {
        app.document().worktrees.into_keys().next()
    });
    app.zoom_to(100);
    app.click("AXButton", "Add Terminal");
    let canvas = app.wait_canvas("a terminal", |canvas| canvas.nodes.len() == 1);
    app.wait_element("AXButton", "Focus terminal");
    let pid = app.run_program();
    let node = canvas.nodes.values().next().unwrap().rect;
    app.put_on_canvas(vec![area(
        "api",
        "API",
        rect(
            node.x - 40.0,
            node.y - 80.0,
            node.width + 80.0,
            node.height + 120.0,
        ),
    )]);
    let terminal_in = |app: &mut App| {
        let panels = app.document().panels.into_values();
        let mut terminals = panels.filter(|panel| panel.kind == PanelKind::Terminal);
        terminals.next().expect("a terminal").worktree
    };
    let question = "\u{201c}sleep\u{201d} is still running. Switch the worktree anyway?";
    app.switch_area("Area API", "side");
    app.wait_choices(
        question,
        Some("Open work: 1 running program."),
        &["Switch", "Cancel"],
    );
    app.click("AXButton", "Cancel");
    app.wait_canvas("a bound area", |canvas| {
        canvas.areas.values().all(|area| area.worktree.is_some())
    });
    assert!(runs(&pid));
    assert_eq!(terminal_in(&mut app), None);
    // Unbinding leaves the panels; binding again asks again.
    app.switch_area("Area API", "No worktree");
    app.wait_canvas("a free area", |canvas| {
        canvas.areas.values().all(|area| area.worktree.is_none())
    });
    assert!(runs(&pid));
    app.switch_area("Area API", "side");
    app.wait_choices(
        question,
        Some("Open work: 1 running program."),
        &["Switch", "Cancel"],
    );
    app.click("AXButton", "Switch");
    app.wait_for("the terminal in the worktree", |app| {
        (terminal_in(app).as_ref() == Some(&side)).then_some(())
    });
    app.wait_for("the program to end", |_| (!runs(&pid)).then_some(()));
    // What the canvas menu makes inside the area starts there too.
    let shown = app.wait_element("AXGroup", "Area API");
    let floor = (shown.x + 25.0, shown.y + shown.height - 25.0);
    app.pick_at(floor, "New Terminal");
    app.wait_for("a second terminal in the worktree", |app| {
        let panels = app.document().panels.into_values();
        let terminals: Vec<_> = panels
            .filter(|panel| panel.kind == PanelKind::Terminal)
            .collect();
        let all_there = terminals
            .iter()
            .all(|panel| panel.worktree.as_ref() == Some(&side));
        (terminals.len() == 2 && all_there).then_some(())
    });
}

/// P1-C24 on: the picker offers an area around new work that belongs together.
#[test]
fn an_area_around_new_work_is_suggested_and_made_with_it() {
    let mut app = App::start("areas-suggested", &[], None);
    empty_canvas(&mut app);
    app.click("AXButton", "Add Terminal");
    let canvas = app.wait_canvas("a terminal", |canvas| canvas.nodes.len() == 1);
    let (id, node) = canvas.nodes.iter().next().unwrap();
    let (first, at): (NodeId, Rect) = (id.clone(), node.rect);
    let note_at = rect(at.x - 280.0, at.y, 240.0, 160.0);
    app.put_on_canvas(vec![
        note("plan", "Fix the login", note_at, None),
        area("other", "Other", rect(at.x, at.y + 3000.0, 800.0, 600.0)),
        note(
            "n",
            "Else",
            rect(at.x + 100.0, at.y + 3100.0, 240.0, 160.0),
            None,
        ),
    ]);
    let document = app.document();
    let terminal = document.panels.iter();
    let terminal = terminal.filter(|(_, panel)| panel.kind == PanelKind::Terminal);
    let terminal = terminal.map(|(id, _)| id.clone()).next().unwrap();
    app.edit_document(vec![Operation::AddRelation {
        id: RelationId::new("plan-to-terminal").unwrap(),
        relation: Relation {
            from: RelationEnd::Note {
                id: NoteId::new("plan").unwrap(),
            },
            to: terminal.into(),
            from_side: None,
            to_side: None,
            waypoint: None,
        },
    }]);
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXButton", "Create new terminal at position 1");
    app.wait_text_shown("A for an area around it");
    app.key("a");
    app.wait_text_shown("area around it \u{2713}");
    app.picture("area-suggested.png");
    app.key("enter");
    let made = app.wait_canvas("the area around it", |canvas| {
        canvas.nodes.len() == 2 && canvas.areas.len() == 2
    });
    let area = made.areas.values().find(|area| area.title == "New area");
    let area = area.expect("the new area").rect;
    assert!(area.contains(note_at));
    assert!(made.nodes.values().all(|node| area.contains(node.rect)));
    assert!(made.nodes.contains_key(&first));
}

/// The area's header tells what its agents do and opens their changes, and a
/// note goes to one of them as a prompt.
#[test]
fn an_area_shows_its_agents_reviews_their_changes_and_its_notes_reach_them() {
    let files = [("a.txt", "one\ntwo\n"), ("b.txt", "first\n")];
    let mut app = App::start_for_review("areas-agents", &files);
    let mut first = app.start_agent(1);
    first.edit(&mut app, "a.txt", "one\n", "1\n");
    let nodes = app.canvas().nodes;
    let inside = nodes.values().next().unwrap().rect;
    let mut second = app.start_agent(2);
    second.edit(&mut app, "b.txt", "first\n", "1st\n");
    app.put_on_canvas(vec![
        area(
            "api",
            "API",
            rect(
                inside.x - 20.0,
                inside.y - 240.0,
                inside.width + 40.0,
                inside.height + 260.0,
            ),
        ),
        note(
            "todo",
            "Use pnpm here",
            rect(inside.x, inside.y - 190.0, 240.0, 160.0),
            None,
        ),
    ]);
    app.wait_text_shown("1 working");
    for zoom in [50, 100, 200] {
        app.zoom_to(zoom);
        app.picture(&format!("area-agents-{zoom}.png"));
    }
    app.zoom_to(100);
    app.key("cmd-1");
    first.report(&mut app, "Stop", json!({}));
    app.wait_text_shown("1 waiting");

    app.wait_element("AXGroup", "Note");
    let at = app.standing_still("AXGroup", "Note");
    app.press_at(MouseButton::Right, at);
    app.click("AXMenuItem", "Send to Agent");
    app.click("AXMenuItem", "Claude Code");
    let asked = first.folder.join("asked");
    app.wait_for("the note to reach the agent", |_| {
        let asked = fs::read_to_string(&asked).unwrap_or_default();
        asked.contains("Use pnpm here").then_some(())
    });
    let other = fs::read_to_string(second.folder.join("asked")).unwrap_or_default();
    assert!(!other.contains("pnpm"), "{other:?}");

    app.click_at_rest("AXButton", "Review the changes in this area: +1 \u{2212}1");
    app.wait_review_rows(&[
        ("Collapse Claude Code", ""),
        ("Expand a.txt", "Uncommitted +1 \u{2212}1"),
    ]);
    app.wait_element("AXButton", "Clear review scope: Area: API");
    app.picture("area-review.png");
}

/// `cate canvas` in a terminal of the canvas.
#[test]
fn a_terminal_writes_and_lists_the_notes_of_its_canvas() {
    let cli = artifact("CATE_E2E_CLI");
    let cli = cli.to_str().unwrap();
    let script = format!(
        "'{cli}' canvas note add Use pnpm here; '{cli}' canvas note list; \
         '{cli}' canvas area list; exec /bin/cat"
    );
    let mut app = App::start("areas-cli", &[], Some(&script));
    empty_canvas(&mut app);
    app.put_on_canvas(vec![area(
        "api",
        "API",
        rect(-600.0, -600.0, 3000.0, 2400.0),
    )]);
    app.click("AXButton", "Add Terminal");
    let picked = "Create new terminal at position 1";
    app.wait_for("the terminal or its spots", |app| {
        if app.find("AXButton", picked).is_some() {
            app.key("enter");
        }
        (!app.canvas().nodes.is_empty()).then_some(())
    });
    let canvas = app.wait_canvas("the note", |canvas| canvas.notes.len() == 1);
    let note = canvas.notes.values().next().unwrap();
    assert_eq!(note.text, "Use pnpm here");
    assert_eq!(note.author.as_deref(), Some("Terminal"));
    let node = canvas.nodes.values().next().unwrap().rect;
    assert!(!note.rect.overlaps(node));
    app.wait_element("AXGroup", "Note");
    app.picture("area-cli.png");
}
