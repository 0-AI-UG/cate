//! What did not change on the canvas is not drawn anew. It has to look as if
//! it were. Nothing here may read the accessibility tree before the end: from
//! then on every frame is drawn as a whole.

use super::{App, DriverRequest, MouseButton, MousePhase, areas::rect, start_desktop};
use cate_desktop::e2e_channel::driver::DrawnShape;
use serde_json::json;
use std::time::Duration;

type Drawn = (Vec<DrawnShape>, Vec<DrawnShape>);

impl App {
    /// Quits the app and starts it again, without looking at what it shows.
    pub(super) fn restart_unread(&mut self) {
        self.read_outside().unwrap();
        drop(self.desktop.stdin.take());
        self.wait_for("the desktop to quit", |app| {
            app.desktop.try_wait().unwrap().map(drop)
        });
        (self.driver, self.desktop) =
            start_desktop(&self.program, self.fixture.root(), self.trusted);
        self.wait_for("the window", |app| app.window().map(drop));
    }

    fn drawn(&mut self) -> Drawn {
        let window = self.window().unwrap().id;
        let shapes = self.driver.shapes(window).unwrap();
        (shapes, self.driver.letters(window).unwrap())
    }

    /// The picture once it stands still.
    pub(super) fn drawn_at_rest(&mut self) -> Drawn {
        let mut last = None;
        self.wait_for("the window to stand still", |app| {
            std::thread::sleep(Duration::from_millis(400));
            let now = app.drawn();
            (last.replace(now.clone()) == Some(now.clone())).then_some(now)
        })
    }
}

#[test]
fn a_moved_and_zoomed_canvas_looks_as_if_drawn_anew() {
    let script = "printf 'one \\033[31mtwo\\033[0m three\\n'; exec cat";
    let mut app = App::start("drawn-again", &[], Some(script));
    app.key("c");
    app.wait_for("the canvas", |app| app.find("AXButton", "Add Terminal"));
    app.put_terminal("left", rect(40.0, 60.0, 320.0, 220.0));
    app.put_terminal("right", rect(420.0, 60.0, 320.0, 220.0));
    app.put_terminal("under", rect(200.0, 330.0, 320.0, 220.0));
    app.wait_for("the terminals", |app| {
        let elements = app.elements().into_iter();
        let tabs = elements.filter(|element| element.role == "AXRadioButton");
        (tabs.filter(|tab| tab.label == "Worker").count() == 3).then_some(())
    });
    app.restart_unread();
    std::thread::sleep(Duration::from_secs(2));
    app.key("c");
    let start = app.drawn_at_rest();

    let window = app.window().unwrap().id;
    let at = (900.0, 640.0);
    // Far enough to cut panels at the edge of the canvas, and to odd places.
    for (dx, dy) in [(-37, 21), (-61, -43), (-150, -90), (13, 7)] {
        let scroll = DriverRequest::Scroll {
            window,
            x: at.0,
            y: at.1,
            dx,
            dy,
        };
        app.driver.send(&scroll).unwrap();
    }
    let panned = app.drawn_at_rest();
    assert!(panned != start, "the canvas did not move");
    for percent in [-7, -9, 4] {
        let pinch = DriverRequest::Pinch {
            window,
            x: at.0,
            y: at.1,
            percent,
        };
        app.driver.send(&pinch).unwrap();
    }
    let zoomed = app.drawn_at_rest();
    assert!(zoomed != panned, "the canvas did not zoom");
    let middle = MouseButton::Middle;
    app.mouse(MousePhase::Down, middle, at, 1);
    // The moves are followed from the next frame on.
    std::thread::sleep(Duration::from_millis(300));
    app.mouse(MousePhase::Drag, middle, (at.0 - 30.0, at.1 - 18.0), 1);
    app.mouse(MousePhase::Drag, middle, (at.0 - 53.0, at.1 - 29.0), 1);
    app.mouse(MousePhase::Up, middle, (at.0 - 53.0, at.1 - 29.0), 1);
    let kept = app.drawn_at_rest();
    assert!(kept != zoomed, "the drag did not move the canvas");

    // Reading the tree has all of it drawn anew.
    assert!(!app.window().unwrap().tree_read, "the tree was read before");
    app.elements();
    std::thread::sleep(Duration::from_millis(500));
    let (shapes, letters) = app.drawn_at_rest();
    let missing = |kept: &[DrawnShape], anew: &[DrawnShape]| -> Vec<String> {
        let gone = kept.iter().filter(|shape| !anew.contains(shape));
        let came = anew.iter().filter(|shape| !kept.contains(shape));
        let gone = gone.map(|shape| format!("only kept: {shape:?}"));
        gone.chain(came.map(|shape| format!("only anew: {shape:?}")))
            .take(12)
            .collect()
    };
    assert_eq!(missing(&kept.0, &shapes), [""; 0], "shapes differ");
    assert_eq!(missing(&kept.1, &letters), [""; 0], "letters differ");
    assert_eq!(kept, (shapes, letters), "the order differs");
}

/// The sidebar repeats what it drew while only the canvas changes, and the
/// canvas alone says which panel is in use.
#[test]
fn the_sidebar_marks_the_waiting_agent_in_use() {
    let mut app = App::start_for_review("sidebar-in-use", &[("a.txt", "one\n")]);
    let mut agent = app.start_agent(1);
    agent.report(&mut app, "TurnEnd", json!({}));
    app.wait_gone("AXStatus", "Working");
    let tab = app.standing_still("AXRadioButton", "Claude Code");
    let sidebar = app.wait_element("AXButton", "Hide Sidebar").center();
    let empty = (tab.0 - 60.0, tab.1 - 60.0);
    app.restart_unread();
    std::thread::sleep(Duration::from_secs(2));

    let beside = |app: &mut App| {
        let (mut shapes, _) = app.drawn_at_rest();
        shapes.retain(|shape| shape.x + shape.width < sidebar.0 + 230.0);
        shapes
    };
    app.press_at(MouseButton::Left, empty);
    let unused = beside(&mut app);
    app.press_at(MouseButton::Left, tab);
    let used = beside(&mut app);
    assert!(used != unused, "the card looks the same: {used:?}");
    app.press_at(MouseButton::Left, empty);
    assert_eq!(beside(&mut app), unused, "the card still looks in use");
    assert!(!app.window().unwrap().tree_read, "the tree was read before");
}
