//! Connections between the panels of a canvas.

use super::{App, DriverRequest, Element, MouseButton, MousePhase};
use cate_desktop::e2e_channel::driver::{DrawnShape, ShapeKind};
use cate_model::{Operation, Rect};
use std::{fs, path::Path};

type At = (f64, f64);

/// Long enough for a fade or an answer that must not come.
const WHILE: std::time::Duration = std::time::Duration::from_millis(400);

/// The opacity of a dragged connection and of the outline of its target.
const DRAGGED: &str = "cc";
/// The opacity of the outline of a connected panel.
const CONNECTED: &str = "66";

impl App {
    /// A canvas with a terminal and, focused, a Browser beside it.
    pub(super) fn start_with_two_panels(name: &'static str) -> Self {
        let mut app = Self::start(name, &[], None);
        app.key("c");
        app.click("AXButton", "Add Terminal");
        app.wait_element("AXRadioButton", "Terminal");
        app.click("AXButton", "Add Browser Panel");
        app.wait_element("AXButton", "Create new browser at position 1");
        app.key("enter");
        app.wait_active("AXTextField", "Web address");
        app.put_newest_above();
        app.wait_for("the Browser above the Terminal", |app| {
            let browser = app.find("AXRadioButton", "Browser")?;
            let terminal = app.find("AXRadioButton", "Terminal")?;
            (browser.y < terminal.y).then_some(())
        });
        app.key("cmd-1");
        app.settled("Browser");
        app
    }

    /// Another client puts the newest panel above the first one.
    fn put_newest_above(&mut self) {
        let document = self.document();
        let (canvas, board) = document.canvases.iter().next().expect("a canvas");
        let nodes = board.nodes_by_creation();
        let [(_, first), .., (newest, moved)] = nodes.as_slice() else {
            panic!("two panels");
        };
        self.edit_document(vec![Operation::SetNodeRect {
            canvas: canvas.clone(),
            node: (*newest).clone(),
            rect: Rect {
                x: first.rect.x,
                y: first.rect.y - moved.rect.height - 40.0,
                ..moved.rect
            },
        }]);
    }

    /// Where the tab `name` is once the canvas has stood still for a while: a
    /// new panel's camera may start late.
    fn settled(&mut self, name: &str) -> At {
        let (mut last, mut same) = (None, 0);
        self.wait_for("the canvas to settle", |app| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let tab = app.find("AXRadioButton", name)?;
            let at = (tab.x, tab.y, tab.width);
            same = if last.replace(at) == Some(at) {
                same + 1
            } else {
                0
            };
            (same == 6).then(|| tab.center())
        })
    }

    fn move_to(&mut self, at: At) {
        self.mouse(MousePhase::Move, MouseButton::Left, at, 0);
    }

    fn port(&mut self) -> Element {
        self.wait_element("AXButton", "Connect panel")
    }

    fn shapes(&mut self) -> Vec<DrawnShape> {
        let window = self.window().expect("a key window").id;
        self.driver.shapes(window).unwrap()
    }

    /// The dot in the port, once it is fully there.
    fn port_dot(&mut self) -> Option<DrawnShape> {
        let port = self.find("AXButton", "Connect panel")?;
        let (x, y) = port.center();
        self.shapes().into_iter().find(|shape| {
            shape.kind == ShapeKind::Area
                && shape.color.ends_with("ff")
                && shape.width <= port.width
                && (shape.x + shape.width / 2.0 - x).abs() < 0.6
                && (shape.y + shape.height / 2.0 - y).abs() < 0.6
        })
    }

    fn wait_port_shown(&mut self, when: &str) -> DrawnShape {
        self.wait_for(&format!("the port to show {when}"), Self::port_dot)
    }

    fn wait_port_hidden(&mut self, when: &str) {
        self.wait_for(&format!("the port to hide {when}"), |app| {
            app.port_dot().is_none().then_some(())
        });
    }

    /// Presses the port and drags to `to` in small steps.
    fn drag_from_port(&mut self, to: At) -> At {
        let port = self.port().center();
        self.move_to((port.0, port.1 + 1.0));
        self.wait_port_shown("before the drag");
        let from = self.port().center();
        self.drag_and_hold(from, to);
        from
    }

    /// Presses and drags in small steps, without the release.
    pub(super) fn drag_and_hold(&mut self, from: At, to: At) {
        self.move_to(from);
        self.mouse(MousePhase::Down, MouseButton::Left, from, 1);
        for step in 1..=8 {
            let part = f64::from(step) / 8.0;
            let at = (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            );
            self.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
        }
    }

    /// Two panels side by side, the focused Browser at the left, connected.
    pub(super) fn start_connected(name: &'static str) -> Self {
        let mut app = Self::start_with_two_panels(name);
        for (tab, way) in [("Terminal", 200.0), ("Browser", -200.0)] {
            let tab = app.settled(tab);
            // The free part of the tab bar moves the panel.
            let bar = (tab.0 + 150.0, tab.1);
            app.drag_and_hold(bar, (bar.0 + way, bar.1));
            app.mouse(MousePhase::Up, MouseButton::Left, (bar.0 + way, bar.1), 1);
        }
        app.settled("Browser");
        let port = app.port().center();
        app.move_to((port.0, port.1 + 1.0));
        app.wait_port_shown("before the click");
        app.press_at(MouseButton::Left, port);
        app.click("AXMenuItem", "Terminal");
        app.wait_relations(1);
        app
    }

    /// Clicks empty canvas, below the left panel.
    fn click_canvas(&mut self) {
        let tab = self.wait_element("AXRadioButton", "Browser").center();
        let terminal = self.wait_element("AXRadioButton", "Terminal");
        self.press_at(MouseButton::Left, (tab.0, terminal.y + 170.0));
        self.wait_gone("AXButton", "Connect panel");
    }

    /// The colour of the only line and how many panels it outlines, once
    /// these are the last ones no more.
    fn wait_line(&mut self, lit: bool) -> String {
        self.wait_for(&format!("one line, lit up: {lit}"), |app| {
            let shapes = app.shapes();
            let outlines = shapes.iter().filter(|shape| {
                shape.kind == ShapeKind::Shadow && shape.color.ends_with(CONNECTED)
            });
            let outlined = outlines.count() > 0;
            let paths = shapes.iter().filter(|shape| shape.kind == ShapeKind::Path);
            let mut colors = paths.map(|path| path.color.clone()).collect::<Vec<_>>();
            colors.dedup();
            (colors.len() == 1 && outlined == lit).then(|| colors.remove(0))
        })
    }

    /// The box of the control in the middle of the line, while it shows.
    fn midpoint_box(&mut self) -> Option<DrawnShape> {
        let control = self.find("AXButton", "Remove connection")?;
        let (x, y) = control.center();
        self.shapes().into_iter().find(|shape| {
            shape.kind == ShapeKind::Area
                && shape.color.ends_with("cc")
                && (shape.x + shape.width / 2.0 - x).abs() < 0.6
                && (shape.y + shape.height / 2.0 - y).abs() < 0.6
        })
    }

    fn wait_midpoint(&mut self, shown: bool) {
        self.wait_for(&format!("the control to show: {shown}"), |app| {
            (app.midpoint_box().is_some() == shown).then_some(())
        });
    }

    /// The curves in this color, as drawn on the canvas.
    fn curves(&mut self, alpha: &str) -> Vec<DrawnShape> {
        let shapes = self.shapes().into_iter();
        let curves =
            shapes.filter(|shape| shape.kind == ShapeKind::Path && shape.color.ends_with(alpha));
        curves.collect()
    }

    /// The glow around the panel a drop would connect to.
    fn outlined(&mut self) -> Vec<DrawnShape> {
        let shapes = self.shapes().into_iter();
        let glows = shapes.filter(|shape| {
            shape.kind == ShapeKind::Shadow && shape.color.ends_with(DRAGGED) && shape.width > 60.0
        });
        glows.collect()
    }

    /// The relations the engine has saved.
    fn relations(&mut self) -> Vec<serde_json::Value> {
        fn find(folder: &Path) -> Option<std::path::PathBuf> {
            let entries = fs::read_dir(folder).ok()?.flatten();
            entries.into_iter().find_map(|entry| {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    find(&path)
                } else {
                    (entry.file_name() == "document.json").then_some(path)
                }
            })
        }
        let file = find(self.fixture.root()).expect("the saved document");
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        fn relations(value: &serde_json::Value) -> Option<&serde_json::Value> {
            let fields = value.as_object()?;
            let own = fields.get("relations");
            own.or_else(|| fields.values().find_map(relations))
        }
        let relations = relations(&saved).and_then(|value| value.as_object());
        relations.map_or_else(Vec::new, |all| all.values().cloned().collect())
    }

    fn wait_relations(&mut self, count: usize) -> Vec<serde_json::Value> {
        self.wait_for(&format!("{count} saved connections"), |app| {
            Some(app.relations()).filter(|relations| relations.len() == count)
        })
    }
}

/// The part of a name that is not made up when the panel is created.
fn kind(end: &serde_json::Value) -> &str {
    end["id"].as_str().unwrap().split('-').next().unwrap()
}

#[test]
fn a_focused_panel_shows_the_port_nearest_to_the_pointer() {
    let mut app = App::start("relation-port", &[], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.click("AXButton", "Reset Zoom");
    app.settled("Untitled");
    assert!(app.find("AXButton", "Relation Grip").is_none());
    let mut sizes = Vec::new();
    for zoom in [1.0, 0.9] {
        // Before the pointer comes near, it waits beside the right edge.
        let (right, middle) = app.port().center();
        app.move_to((right, middle + 81.0 * zoom));
        std::thread::sleep(WHILE);
        app.wait_port_hidden("out of reach");
        app.move_to((right, middle + 79.0 * zoom));
        let dot = app.wait_port_shown("within reach");
        assert!((dot.width - 8.0 * zoom).abs() < 0.3, "{dot:?} at {zoom}");
        // It is 14 from each edge, and the nearest one shows.
        let tab = app.wait_element("AXRadioButton", "Untitled");
        app.move_to((tab.x, middle));
        let left = app.wait_for("the port of the left edge", |app| {
            Some(app.port().center()).filter(|(x, _)| *x < right)
        });
        assert!((left.1 - middle).abs() < 1.0, "{left:?}");
        app.move_to(((left.0 + right) / 2.0, tab.y));
        let top = app.wait_for("the port of the upper edge", |app| {
            Some(app.port().center()).filter(|(_, y)| *y < middle - 1.0)
        });
        assert!((top.0 - (left.0 + right) / 2.0).abs() < 1.0, "{top:?}");
        app.wait_port_shown("at the upper edge");
        sizes.push(((right - left.0) / zoom, 2.0 * (middle - top.1) / zoom));
        // The wheel hides it until the pointer moves.
        let window = app.window().unwrap().id;
        app.driver
            .send(&DriverRequest::Scroll {
                window,
                x: top.0,
                y: top.1 - 20.0,
                dx: 0,
                dy: 1,
            })
            .unwrap();
        app.wait_port_hidden("while the canvas scrolls");
        let (x, y) = app.port().center();
        app.move_to((x, y - 20.0));
        app.wait_port_shown("again");
        // Nor does it show while a button is held.
        let at = (x, y - 30.0);
        app.mouse(MousePhase::Down, MouseButton::Left, at, 1);
        app.mouse(MousePhase::Drag, MouseButton::Left, (x, y - 31.0), 1);
        app.wait_port_hidden("while a button is held");
        app.mouse(MousePhase::Up, MouseButton::Left, at, 1);
        // That press on empty canvas took the focus from the panel.
        app.wait_gone("AXButton", "Connect panel");
        if zoom == 1.0 {
            app.click("AXRadioButton", "Untitled");
            app.click("AXButton", "Zoom Out");
            app.settled("Untitled");
        }
    }
    let ((width, height), (small_width, small_height)) = (sizes[0], sizes[1]);
    assert!((width - small_width).abs() < 2.0, "{sizes:?}");
    assert!((height - small_height).abs() < 2.0, "{sizes:?}");
    // Without focus there is no port.
    let (x, y) = app.wait_element("AXRadioButton", "Untitled").center();
    app.press_at(MouseButton::Left, (x, y - 60.0));
    app.wait_gone("AXButton", "Connect panel");
}

/// Only the person draws connections.
#[test]
fn a_panel_opened_beside_the_focused_one_is_connected_to_nothing() {
    let mut app = App::start_with_two_panels("relation-none");
    app.port();
    std::thread::sleep(WHILE);
    assert!(app.find("AXButton", "Remove connection").is_none());
    assert!(app.relations().is_empty());
}

#[test]
fn a_click_on_the_port_connects_the_picked_panel_once() {
    let mut app = App::start_with_two_panels("relation-click");
    let (x, y) = app.port().center();
    app.move_to((x, y + 5.0));
    app.wait_port_shown("near the pointer");
    let port = app.port();
    assert_eq!(
        port.help,
        "Drag to connect to a panel or empty canvas, click to pick a panel"
    );
    app.press_at(MouseButton::Left, port.center());
    let menu = app.wait_element("AXMenu", "Connection Menu");
    assert!(menu.y >= port.y + port.height, "{menu:?} {port:?}");
    assert!(app.find("AXMenuItem", "Browser").is_none());
    app.click("AXMenuItem", "Terminal");
    let saved = app.wait_relations(1).remove(0);
    assert_eq!(
        (kind(&saved["from"]), kind(&saved["to"])),
        ("browser", "terminal")
    );
    // The pair is connected now, so there is nothing left to pick.
    app.wait_for("the port to offer no panel", |app| {
        app.find("AXButton", "Connect panel")
            .filter(|port| port.help == "Drag to connect to a panel or empty canvas")
    });
    let at = app.port().center();
    app.press_at(MouseButton::Left, at);
    std::thread::sleep(WHILE);
    assert!(app.find("AXMenu", "Connection Menu").is_none());
    let tab = app.wait_element("AXRadioButton", "Terminal").center();
    app.press_at(MouseButton::Right, tab);
    app.wait_element("AXMenuItem", "Rename Panel");
    assert!(app.find("AXMenuItem", "Connect to").is_none());
}

#[test]
fn the_keyboard_opens_the_ports_list() {
    let mut app = App::start_with_two_panels("relation-keyboard");
    app.wait_for("Tab to reach the port", |app| {
        app.key("tab");
        app.find("AXButton", "Connect panel")
            .filter(|port| port.focused)
    });
    app.wait_port_shown("with the keyboard on it");
    app.key("enter");
    app.wait_element("AXMenu", "Connection Menu");
    app.key("down");
    app.key("enter");
    app.wait_relations(1);
}

/// The port also starts a connection to a panel that is dropped on; dropped
/// there again, the same connection moves to the sides that face now.
#[test]
fn a_connection_dragged_from_the_port_joins_the_facing_sides() {
    let mut app = App::start_with_two_panels("relation-drag");
    let terminal = app.settled("Terminal");
    let browser = app.wait_element("AXRadioButton", "Browser").center();
    let over = (terminal.0 + 30.0, terminal.1 + 40.0);
    let from = app.drag_from_port(over);
    let line = app.wait_for("the dragged curve", |app| app.curves(DRAGGED).pop());
    let outline = app.wait_for("one outlined panel", |app| {
        Some(app.outlined()).filter(|outlines| outlines.len() == 1)
    });
    let (top, bottom) = (outline[0].y, outline[0].y + outline[0].height);
    assert!(top < over.1 && over.1 < bottom, "{outline:?} {over:?}");
    // The curve ends at the edge of the lower panel, not at the pointer in it.
    assert!(browser.1 < terminal.1);
    assert!(line.y + line.height < top + 1.0, "{line:?} {outline:?}");
    assert!(app.port_dot().is_none());
    // Escape leaves everything as it was.
    app.key("escape");
    app.wait_for("the curve to go", |app| {
        app.curves(DRAGGED).is_empty().then_some(())
    });
    app.mouse(MousePhase::Up, MouseButton::Left, over, 1);
    std::thread::sleep(WHILE);
    assert!(app.relations().is_empty());

    app.click("AXRadioButton", "Browser");
    app.move_to(from);
    app.drag_from_port(over);
    app.mouse(MousePhase::Up, MouseButton::Left, over, 1);
    let saved = app.wait_relations(1).remove(0);
    assert_eq!(kind(&saved["to"]), "terminal");
    assert_eq!(
        (saved["fromSide"].as_str(), saved["toSide"].as_str()),
        (Some("bottom"), Some("top")),
        "{saved}"
    );
    assert!(app.outlined().is_empty());

    // The other way context cannot flow: the same connection moves.
    app.click("AXRadioButton", "Terminal");
    app.wait_for("the port of the lower panel", |app| {
        (app.port().y > terminal.1).then_some(())
    });
    let over = (browser.0 + 30.0, browser.1 + 40.0);
    app.drag_from_port(over);
    app.wait_for("the browser to be outlined", |app| {
        (app.outlined().len() == 1).then_some(())
    });
    app.mouse(MousePhase::Up, MouseButton::Left, over, 1);
    std::thread::sleep(WHILE);
    assert_eq!(app.relations(), [saved]);
}

/// Electron opens a surface there, connected, and one Undo takes back only the
/// connection.
#[test]
fn a_connection_dropped_on_empty_canvas_opens_a_connected_surface() {
    let mut app = App::start("relation-surface", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    let tab = app.settled("Terminal");
    // Below the port of the right edge, clear of the toolbar.
    let port = app.port().center();
    let end = (port.0 + 90.0, port.1 + 20.0);
    assert!(end.0 > tab.0);
    app.drag_from_port(end);
    assert!(app.outlined().is_empty());
    app.mouse(MousePhase::Up, MouseButton::Left, end, 1);
    let surface = app.wait_element("AXGroup", "Open a surface");
    // Its left edge begins where the connection ended.
    assert!(
        surface.x >= end.0 && surface.x < end.0 + 200.0,
        "{surface:?} {end:?}"
    );
    let saved = app.wait_relations(1).remove(0);
    assert_eq!(
        (kind(&saved["from"]), kind(&saved["to"])),
        ("terminal", "surface")
    );
    assert_eq!(
        (saved["fromSide"].as_str(), saved["toSide"].as_str()),
        (Some("right"), Some("left"))
    );
    // Undo and Redo of the connection leave the surface.
    app.key("cmd-z");
    app.wait_relations(0);
    app.wait_element("AXGroup", "Open a surface");
    app.key("shift-cmd-z");
    app.wait_relations(1);
    // The next key picks its type. A browser gives context and gets none, so
    // the connection turns round.
    app.key("b");
    app.wait_active("AXTextField", "Web address");
    app.wait_gone("AXGroup", "Open a surface");
    let turned = app.wait_for("the connection to turn round", |app| {
        let mut saved = app.relations();
        (saved.len() == 1 && kind(&saved[0]["to"]) == "terminal").then(|| saved.remove(0))
    });
    assert_eq!(turned["from"], saved["to"]);
    assert_eq!(
        (turned["fromSide"].as_str(), turned["toSide"].as_str()),
        (Some("left"), Some("right"))
    );
    // Three Undos: the type, the connection, the surface.
    app.click("AXRadioButton", "Browser");
    app.key("escape");
    app.key("cmd-z");
    app.wait_element("AXGroup", "Open a surface");
    app.wait_for("the connection to turn back", |app| {
        (app.relations() == [saved.clone()]).then_some(())
    });
    app.key("cmd-z");
    app.wait_relations(0);
    app.key("cmd-z");
    app.wait_gone("AXGroup", "Open a surface");
}

#[test]
fn a_line_lights_up_with_its_panels_under_the_pointer_and_for_either_selected_end() {
    let mut app = App::start_connected("relation-line");
    let zoom = app.port().width / 20.0;
    let lit = app.wait_line(true);
    app.click_canvas();
    let idle = app.wait_line(false);
    assert_ne!(lit, idle);
    // It leaves the lower edge of the left panel straight down.
    let line = app.curves("").remove(0);
    let on_line = (line.x + 1.0, line.y + 16.0 * zoom);
    app.move_to(on_line);
    assert_eq!(app.wait_line(true), lit);
    app.move_to((on_line.0 - 20.0 * zoom, on_line.1));
    assert_eq!(app.wait_line(false), idle);
    // What flows into a panel lights up as well. A press on the line leaves
    // the panel selected.
    app.click("AXRadioButton", "Terminal");
    app.port();
    assert_eq!(app.wait_line(true), lit);
    app.move_to(on_line);
    app.press_at(MouseButton::Left, on_line);
    std::thread::sleep(WHILE);
    app.port();
    // On a panel that lies over it, the pointer is not on the line.
    app.click_canvas();
    app.move_to((line.x + 1.0, line.y - 4.0 * zoom));
    std::thread::sleep(WHILE);
    app.wait_line(false);
}

#[test]
fn the_control_in_the_middle_of_a_line_bends_and_removes_the_connection() {
    let mut app = App::start_connected("relation-midpoint");
    let control = app.wait_element("AXButton", "Remove connection");
    assert_eq!(control.help, "Click to remove, drag to bend");
    app.wait_midpoint(false);
    let middle = control.center();
    let zoom = control.width / 18.0;
    app.move_to((middle.0, middle.1 + 23.0 * zoom));
    app.wait_midpoint(true);
    app.move_to((middle.0, middle.1 + 26.0 * zoom));
    app.wait_midpoint(false);
    let before = app.relations();
    let bent = (middle.0 + 30.0, middle.1 - 40.0);
    app.move_to(middle);
    app.wait_midpoint(true);
    app.drag_and_hold(middle, bent);
    app.wait_for("the line to follow the pointer", |app| {
        let (x, y) = app.find("AXButton", "Remove connection")?.center();
        ((x - bent.0).abs() < 1.0 && (y - bent.1).abs() < 1.0).then_some(())
    });
    std::thread::sleep(WHILE);
    assert_eq!(app.relations(), before);
    app.mouse(MousePhase::Up, MouseButton::Left, bent, 1);
    let waypoint = |app: &mut App, bent: bool| {
        app.wait_for(&format!("a saved waypoint: {bent}"), |app| {
            let saved = app.relations();
            (saved.len() == 1 && saved[0]["waypoint"].is_object() == bent).then_some(())
        });
    };
    waypoint(&mut app, true);
    app.key("cmd-z");
    waypoint(&mut app, false);
    // A click removes it at once.
    app.wait_for("the line to go back", |app| {
        let (x, y) = app.find("AXButton", "Remove connection")?.center();
        ((x - middle.0).abs() < 1.0 && (y - middle.1).abs() < 1.0).then_some(())
    });
    app.move_to(middle);
    app.wait_midpoint(true);
    app.press_at(MouseButton::Left, middle);
    app.wait_relations(0);
    app.wait_gone("AXButton", "Remove connection");
    app.key("cmd-z");
    app.wait_relations(1);
    app.wait_element("AXButton", "Remove connection");
    app.key("shift-cmd-z");
    app.wait_relations(0);
}

#[test]
fn relations_switched_off_hide_their_connections() {
    let mut app = App::start_connected("relation-switch");
    app.wait_line(true);
    let saved = app.relations();
    let switch = |app: &mut App| {
        app.click("AXButton", "Settings");
        app.click("AXButton", "Tools settings");
        app.click("AXButton", "Workspace Canvas Settings");
        let switch = app.wait_for("the switch", |app| {
            app.elements()
                .into_iter()
                .find(|element| element.label == "Panel relations" && element.enabled)
        });
        app.press_at(MouseButton::Left, switch.center());
        app.wait_for("the saved switch", |app| {
            app.elements().into_iter().find(|element| {
                element.label == "Panel relations"
                    && element.enabled
                    && element.value != switch.value
            })
        });
        app.key("escape");
        app.wait_gone("AXWindow", "Settings");
    };
    switch(&mut app);
    app.wait_for("the line to go", |app| {
        app.curves("").is_empty().then_some(())
    });
    app.wait_gone("AXButton", "Remove connection");
    app.wait_gone("AXButton", "Connect panel");
    let tab = app.wait_element("AXRadioButton", "Browser").center();
    app.press_at(MouseButton::Right, tab);
    app.wait_element("AXMenuItem", "Rename Panel");
    assert!(app.find("AXMenuItem", "Connect to").is_none());
    app.key("escape");
    app.wait_gone("AXMenuItem", "Rename Panel");
    // The connections are kept.
    assert_eq!(app.relations(), saved);
    switch(&mut app);
    app.wait_line(true);
    app.wait_element("AXButton", "Connect panel");
}
