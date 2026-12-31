//! The canvas's own keys and controls.

use super::{App, DriverRequest, MouseButton, MousePhase};
use cate_model::{DockId, NodeId, Operation, Panel, PanelId, PanelKind, PlacementTarget, Rect};
use std::time::Duration;

/// The canvas follows a press on it from the next frame on.
const FRAMES: Duration = Duration::from_millis(100);

/// Waits until the zoom card shows this percent.
fn zoomed_to(app: &mut App, percent: &str) {
    app.wait_for(percent, |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value == percent)
    });
}

#[test]
fn zoom_steps_by_ten_percent_and_stops_at_its_limits() {
    let mut app = App::start("zoom-steps", &[], None);
    app.key("c");
    zoomed_to(&mut app, "100%");
    for percent in ["90%", "80%", "70%", "60%", "50%", "40%", "30%", "30%"] {
        app.click("AXButton", "Zoom Out");
        zoomed_to(&mut app, percent);
    }
    app.click("AXButton", "Zoom In");
    zoomed_to(&mut app, "40%");
    app.key("cmd--");
    zoomed_to(&mut app, "30%");
    app.click("AXButton", "Reset Zoom");
    for step in 11..=30 {
        zoomed_to(&mut app, &format!("{}%", (step - 1) * 10));
        app.click("AXButton", "Zoom In");
    }
    app.click("AXButton", "Zoom In");
    zoomed_to(&mut app, "300%");
}

/// Where the tab `name` is once the canvas no longer moves.
fn standing_still(app: &mut App, name: &str) -> (f64, f64) {
    app.standing_still("AXRadioButton", name)
}

/// Like Electron: a focused Browser on the start page has the keyboard in its
/// address field, and arrow navigation only selects it.
#[test]
fn going_back_to_a_start_page_puts_the_keyboard_in_its_address_field() {
    let mut app = App::start("browser-return", &[], None);
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    app.wait_active("AXTextField", "Web address");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element("AXTextField", "Filter files");
    type Way = (&'static str, fn(&mut App));
    let ways: [Way; 4] = [
        ("a press on its tab", |app| {
            app.click("AXRadioButton", "Browser");
        }),
        ("Next Panel", |app| app.key("ctrl-tab")),
        ("Enter on the selected panel", |app| {
            app.key("cmd-left");
            app.key("enter");
        }),
        ("Reveal", |app| app.click("AXButton", "Reveal Browser")),
    ];
    for (way, back) in ways {
        // Both panels in view. The canvas glides there, so a press waits
        // until the panels stand still.
        app.key("cmd-1");
        standing_still(&mut app, "Untitled");
        app.click("AXRadioButton", "Untitled");
        app.wait_for("the address field to lose the keyboard", |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| !field.focused)
        });
        back(&mut app);
        app.wait_for(&format!("{way} to focus the address field"), |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused)
        });
    }
}

#[test]
fn a_pan_key_moves_the_canvas_by_one_hundred_and_twenty_points() {
    let mut app = App::start("pan-keys", &[], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    // The canvas itself has the keyboard, and 120 points at any zoom.
    app.press_at(MouseButton::Left, (300.0, 690.0));
    app.click("AXButton", "Zoom Out");
    zoomed_to(&mut app, "90%");
    let start = standing_still(&mut app, "Untitled");
    let keys = [
        ("shift-right", (-120.0, 0.0)),
        ("shift-down", (-120.0, -120.0)),
        ("shift-left", (0.0, -120.0)),
        ("shift-up", (0.0, 0.0)),
    ];
    for (key, (x, y)) in keys {
        app.key(key);
        app.wait_for(&format!("{key} to pan"), |app| {
            let at = app.find("AXRadioButton", "Untitled")?.center();
            ((at.0 - start.0 - x).abs() < 1.0 && (at.1 - start.1 - y).abs() < 1.0).then_some(())
        });
    }
}

/// Electron enlarges up to 300%, with 60 points around the panels.
#[test]
fn zoom_to_fit_enlarges_a_small_panel() {
    let mut app = App::start("zoom-to-fit", &[], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.key("escape");
    // With one panel, and then with none selected, both keys show the same.
    for clear in [false, true] {
        if clear {
            app.key("escape");
        }
        for key in ["cmd-1", "cmd-2"] {
            app.click("AXButton", "Reset Zoom");
            zoomed_to(&mut app, "100%");
            app.key(key);
            zoomed_to(&mut app, "114%");
        }
    }
}

/// Presses the empty part of the Browser's start page.
fn press_start_page(app: &mut App) {
    let page = app.wait_element("AXGroup", "Browser start page");
    let at = (page.x + page.width / 2.0, page.y + page.height - 12.0);
    app.press_at(MouseButton::Left, at);
}

/// Waits until the address field has the keyboard, or no longer has it.
fn address_focused(app: &mut App, focused: bool, after: &str) {
    app.wait_for(&format!("address focus {focused} after {after}"), |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.focused == focused)
    });
}

/// Electron: a press on bare canvas ends the placement picker and puts the
/// camera back; a press on a node keeps it.
#[test]
fn a_press_on_bare_canvas_ends_the_placement_picker_and_one_on_a_node_keeps_it() {
    let mut app = App::start("placement-press", &[], None);
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    app.wait_active("AXTextField", "Web address");
    let before = standing_still(&mut app, "Browser");
    app.click("AXButton", "Add Files Panel");
    let spot = "Create new files at position 1";
    app.wait_element("AXButton", spot);
    let framed = standing_still(&mut app, "Browser");
    app.press_at(MouseButton::Left, framed);
    assert!(app.find("AXButton", spot).is_some());
    app.picture("placement-waiting.png");
    app.press_at(MouseButton::Left, (300.0, 690.0));
    app.wait_gone("AXButton", spot);
    assert_eq!(standing_still(&mut app, "Browser"), before);
    assert!(app.find("AXTextField", "Filter files").is_none());

    // A click on a note ends it too.
    app.click("AXButton", "Notes, areas and skills");
    app.click("AXMenuItem", "Note");
    app.wait_element("AXButton", "Create new note at position 1");
    app.key("enter");
    app.wait_element("AXGroup", "Note");
    app.key("escape");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", spot);
    app.click("AXGroup", "Note");
    app.wait_gone("AXButton", spot);
    assert!(app.find("AXTextField", "Filter files").is_none());
}

/// Electron: an arrow key only selects the node, and a press then activates it.
#[test]
fn a_press_on_a_start_page_selected_with_an_arrow_key_focuses_its_address() {
    let mut app = App::start("browser-arrow-press", &[], None);
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    app.wait_active("AXTextField", "Web address");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element("AXTextField", "Filter files");
    app.key("cmd-1");
    standing_still(&mut app, "Untitled");
    app.click("AXRadioButton", "Untitled");
    address_focused(&mut app, false, "a press on Files");
    app.key("cmd-left");
    standing_still(&mut app, "Browser");
    address_focused(&mut app, false, "the arrow key");
    press_start_page(&mut app);
    address_focused(&mut app, true, "a press on the selected start page");
}

/// Splits the pane of this tab; the new one offers the panel kinds.
pub(super) fn split_right(app: &mut App, tab: &str) {
    // A panel that still opens does not take the press.
    let at = standing_still(app, tab);
    app.press_at(MouseButton::Right, at);
    app.click("AXMenuItem", "Split Right");
}

/// Electron focuses the pane that was pressed, not the first one.
#[test]
fn a_press_on_the_start_page_of_a_split_node_focuses_its_address() {
    let mut app = App::start("browser-split-press", &[], None);
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXTextField", "Filter files");
    app.widen(PanelKind::Editor);
    split_right(&mut app, "Untitled");
    app.wait_element("AXGroup", "Open a surface");
    app.key("b");
    address_focused(&mut app, true, "opening it");
    app.click("AXTextField", "Filter files");
    address_focused(&mut app, false, "a press on the other pane");
    press_start_page(&mut app);
    address_focused(&mut app, true, "a press on its start page");
    // Empty canvas at the left of the node, then the node again.
    let node = app.wait_element("AXGroup", "Canvas node title bar");
    app.press_at(MouseButton::Left, (node.x - 40.0, node.y + 200.0));
    address_focused(&mut app, false, "a press on the canvas");
    press_start_page(&mut app);
    address_focused(&mut app, true, "a press that activates the node");
    // The pane last pressed is the one the user goes back to.
    app.press_at(MouseButton::Left, (node.x - 40.0, node.y + 200.0));
    address_focused(&mut app, false, "another press on the canvas");
    app.key("ctrl-tab");
    address_focused(&mut app, true, "Next Panel");
}

/// A dock and a detached window have no selected node.
#[test]
fn a_press_on_a_start_page_outside_the_canvas_focuses_its_address() {
    let mut app = App::start("browser-dock-press", &[], None);
    app.click("AXButton", "Files");
    app.wait_element("AXTextField", "Filter files");
    split_right(&mut app, "Untitled");
    app.wait_element("AXGroup", "Open a surface");
    app.key("b");
    address_focused(&mut app, true, "opening it");
    app.click("AXTextField", "Filter files");
    address_focused(&mut app, false, "a press on the other pane");
    press_start_page(&mut app);
    address_focused(&mut app, true, "a press in the dock");
    app.detach("Browser");
    app.click("AXRadioButton", "Browser");
    address_focused(&mut app, true, "a press on its tab in its own window");
    press_start_page(&mut app);
    address_focused(&mut app, true, "a press in its own window");
    app.text("typed");
    app.wait_for("the typed address", |app| {
        app.find("AXTextField", "Web address")
            .filter(|field| field.value == "typed")
    });
}

/// The wheel and a pinch stop at 30% and 300%, as the buttons do.
#[test]
fn the_wheel_and_a_pinch_keep_to_the_zoom_limits() {
    let mut app = App::start("zoom-gestures", &[], None);
    app.key("c");
    zoomed_to(&mut app, "100%");
    let window = app.window().unwrap().id;
    let (x, y) = (600.0, 300.0);
    let wheel = |notches| DriverRequest::Wheel {
        window,
        x,
        y,
        notches,
    };
    let pinch = |percent| DriverRequest::Pinch {
        window,
        x,
        y,
        percent,
    };
    app.driver.send(&wheel(1)).unwrap();
    zoomed_to(&mut app, "115%");
    for (gesture, limit) in [
        (wheel(1), "300%"),
        (wheel(-1), "30%"),
        (pinch(50), "300%"),
        (pinch(-50), "30%"),
    ] {
        app.wait_for(limit, |app| {
            app.driver.send(&gesture).unwrap();
            app.find("AXButton", "Reset Zoom")
                .filter(|button| button.value == limit)
        });
        app.driver.send(&gesture).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        zoomed_to(&mut app, limit);
    }
}

#[test]
fn choosing_another_start_page_tab_focuses_the_address() {
    let mut app = App::start("browser-tab-choice", &[], None);
    app.click("AXButton", "Browser");
    address_focused(&mut app, true, "opening it");
    app.text("first");
    app.click("AXButton", "Open New Tab");
    let tab = app.wait_for("two tabs", |app| {
        let strip = app.find("AXGroup", "Browser tabs")?;
        let elements = app.elements();
        let mut tabs = elements.iter().filter(|element| {
            element.label == "New Tab" && element.role == "AXButton" && element.y >= strip.y
        });
        let first = tabs.next()?.center();
        tabs.next().map(|_| first)
    });
    // The new tab shows in the strip a moment before it is selected.
    let empty = |app: &mut App, tab: &str| {
        app.wait_for(&format!("the empty address of {tab}"), |app| {
            app.find("AXTextField", "Web address")
                .filter(|field| field.focused && field.value.is_empty())
        });
    };
    empty(&mut app, "the new tab");
    app.text("draft");
    app.press_at(MouseButton::Left, tab);
    empty(&mut app, "the other tab");
}

/// Electron focuses the address as the press activates the node.
#[test]
fn dragging_a_browser_by_its_tab_moves_it_and_focuses_its_address() {
    let mut app = App::start("browser-drag", &[], None);
    app.key("c");
    app.click("AXButton", "Add Browser Panel");
    app.wait_active("AXTextField", "Web address");
    let (x, y) = standing_still(&mut app, "Browser");
    // Empty canvas beside the node takes the keyboard first.
    app.press_at(MouseButton::Left, (300.0, y));
    address_focused(&mut app, false, "a press on the canvas");
    app.mouse(MousePhase::Move, MouseButton::Left, (x, y), 0);
    app.mouse(MousePhase::Down, MouseButton::Left, (x, y), 1);
    for step in 1..=6 {
        let at = (x + f64::from(step) * 5.0, y + f64::from(step) * 5.0);
        app.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
    }
    app.mouse(MousePhase::Up, MouseButton::Left, (x + 30.0, y + 30.0), 1);
    address_focused(&mut app, true, "the drag");
    let moved = standing_still(&mut app, "Browser");
    assert!((moved.0 - x).abs() > 5.0 && (moved.1 - y).abs() > 5.0);
}

/// The canvas with one Files panel, which stands at this place.
fn one_panel(app: &mut App) -> (f64, f64) {
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    // The canvas takes the keys, not the new draft.
    app.press_at(MouseButton::Left, (300.0, 690.0));
    standing_still(app, "Untitled")
}

/// Like Electron, also when the panel already has its place.
#[test]
fn auto_layout_ends_with_zoom_to_fit() {
    let mut app = App::start("auto-layout", &[], None);
    one_panel(&mut app);
    let fitted = |app: &mut App| {
        app.wait_for("the panel to fill the canvas", |app| {
            let zoom = app.find("AXButton", "Reset Zoom")?.value;
            (zoom != "100%" && zoom != "50%").then_some(zoom)
        })
    };
    app.key("shift-cmd-l");
    fitted(&mut app);
    let place = standing_still(&mut app, "Untitled");
    let percent = app.wait_element("AXButton", "Reset Zoom").value;
    app.key("cmd-1");
    assert_eq!(standing_still(&mut app, "Untitled"), place);
    zoomed_to(&mut app, &percent);
    // The same from the menu, at another zoom.
    app.key("cmd-0");
    zoomed_to(&mut app, "100%");
    for percent in ["90%", "80%", "70%", "60%", "50%"] {
        app.click("AXButton", "Zoom Out");
        zoomed_to(&mut app, percent);
    }
    let empty = (290.0, 500.0);
    app.mouse(MousePhase::Down, MouseButton::Right, empty, 1);
    std::thread::sleep(FRAMES);
    app.mouse(MousePhase::Up, MouseButton::Right, empty, 1);
    app.click("AXMenuItem", "Auto Layout Canvas");
    fitted(&mut app);
}

/// Electron centres a revealed panel at the zoom the user has.
#[test]
fn reveal_centres_the_panel_and_keeps_the_zoom() {
    let mut app = App::start("reveal-zoom", &[], None);
    let start = one_panel(&mut app);
    for percent in ["90%", "80%", "70%", "60%", "50%"] {
        app.click("AXButton", "Zoom Out");
        zoomed_to(&mut app, percent);
    }
    for _ in 0..3 {
        app.key("shift-right");
    }
    let away = standing_still(&mut app, "Untitled");
    assert!(
        away.0 < start.0 - 100.0,
        "panned from {start:?} to {away:?}"
    );
    app.click("AXButton", "Reveal Untitled");
    app.wait_for("the panel to move", |app| {
        let at = app.find("AXRadioButton", "Untitled")?.center();
        (at != away).then_some(())
    });
    standing_still(&mut app, "Untitled");
    zoomed_to(&mut app, "50%");
    let panel = app.wait_element("AXGroup", "Canvas Files");
    let middle = panel.x + panel.width / 2.0;
    assert!((middle - (280.0 + 820.0 / 2.0)).abs() < 2.0, "{middle}");
}

/// Electron's Delete Focused Panel needs a panel the user works in.
#[test]
fn command_backspace_keeps_a_panel_that_is_only_selected() {
    let mut app = App::start("delete-focused", &[], None);
    app.key("c");
    type Way = (&'static str, fn(&mut App));
    let ways: [Way; 3] = [
        ("an arrow key", |app| app.key("cmd-right")),
        ("Select All", |app| app.key("cmd-a")),
        ("a marquee", |app| {
            let panel = app.wait_element("AXGroup", "Canvas Files");
            let (x, y) = (panel.x - 40.0, panel.y + 60.0);
            app.mouse(MousePhase::Move, MouseButton::Left, (x, y), 0);
            app.mouse(MousePhase::Down, MouseButton::Left, (x, y), 1);
            std::thread::sleep(FRAMES);
            for step in 1..=4 {
                let at = (x + f64::from(step) * 20.0, y + f64::from(step) * 10.0);
                app.mouse(MousePhase::Drag, MouseButton::Left, at, 1);
            }
            let end = (x + 80.0, y + 40.0);
            app.mouse(MousePhase::Up, MouseButton::Left, end, 1);
        }),
    ];
    for (way, select) in ways {
        app.click("AXButton", "Add Files Panel");
        app.wait_draft();
        // Empty canvas takes the keyboard and clears the selection. The panel
        // then stands to the right of the middle.
        app.press_at(MouseButton::Left, (290.0, 300.0));
        for _ in 0..2 {
            app.key("shift-left");
        }
        standing_still(&mut app, "Untitled");
        select(&mut app);
        standing_still(&mut app, "Untitled");
        app.key("cmd-backspace");
        // Time for a wrong close to reach the runtime and come back.
        std::thread::sleep(Duration::from_millis(400));
        assert!(app.find("AXTextField", "Filter files").is_some(), "{way}");
        // It was selected: Delete Selection closes it.
        app.key("backspace");
        app.wait_for(&format!("no panel after {way}"), |app| {
            app.find("AXTextField", "Filter files")
                .is_none()
                .then_some(())
        });
    }
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    let tab = standing_still(&mut app, "Untitled");
    app.press_at(MouseButton::Left, (290.0, 300.0));
    app.press_at(MouseButton::Left, tab);
    app.key("cmd-backspace");
    app.wait_gone("AXTextField", "Filter files");
}

/// The middle of the first node, and of the canvas.
fn node_and_canvas_middle(app: &mut App) -> (f64, f64) {
    let node = app.wait_element("AXGroup", "Canvas Files");
    (node.x + node.width / 2.0, 280.0 + 820.0 / 2.0)
}

#[test]
fn camera_steps_add_up_while_the_canvas_still_moves() {
    let mut app = App::start("camera-steps", &[], None);
    let start = one_panel(&mut app);
    for key in ["cmd-+", "shift-right", "cmd-+", "shift-right", "cmd-+"] {
        app.key(key);
    }
    zoomed_to(&mut app, "130%");
    let end = standing_still(&mut app, "Untitled");
    assert!(end.0 < start.0 - 200.0, "panned from {start:?} to {end:?}");
}

#[test]
fn a_gesture_ends_the_move_under_way() {
    let mut app = App::start("camera-gesture", &[], None);
    one_panel(&mut app);
    let window = app.window().unwrap().id;
    for _ in 0..7 {
        app.key("cmd--");
    }
    app.driver
        .send(&DriverRequest::Wheel {
            window,
            x: 600.0,
            y: 100.0,
            notches: 1,
        })
        .unwrap();
    standing_still(&mut app, "Untitled");
    let zoom = app.wait_element("AXButton", "Reset Zoom").value;
    assert_ne!(zoom, "30%", "the move went on after the wheel");
}

#[test]
fn picking_a_spot_centres_the_new_panel_at_the_zoom_from_before() {
    let mut app = App::start("camera-picker", &[], None);
    // It stays selected: the spots stand around it.
    app.key("c");
    app.click("AXButton", "Add Files Panel");
    app.wait_draft();
    standing_still(&mut app, "Untitled");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    // The spots do not fit at 100%.
    app.wait_for("the picker to show its spots", |app| {
        app.find("AXButton", "Reset Zoom")
            .filter(|button| button.value != "100%")
    });
    // Before the picker's own move has ended.
    app.key("enter");
    zoomed_to(&mut app, "100%");
    app.wait_for("two panels", |app| {
        let tabs = app.elements().into_iter();
        (tabs
            .filter(|tab| tab.role == "AXRadioButton" && tab.label == "Untitled")
            .count()
            == 2)
            .then_some(())
    });
    std::thread::sleep(FRAMES);
    app.wait_for("the new panel in the middle", |app| {
        app.elements().into_iter().find(|node| {
            node.role == "AXGroup"
                && node.label == "Canvas Files"
                && (node.x + node.width / 2.0 - 690.0).abs() < 2.0
        })
    });

    // Escape goes back to the view from before.
    let before = app
        .elements()
        .into_iter()
        .find(|tab| tab.label == "Untitled");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("escape");
    app.wait_for("the view from before", |app| {
        let now = app
            .elements()
            .into_iter()
            .find(|tab| tab.label == "Untitled");
        (now.map(|tab| tab.center()) == before.as_ref().map(|tab| tab.center())).then_some(())
    });
    zoomed_to(&mut app, "100%");
}

#[test]
fn a_canvas_revealed_behind_another_tab_opens_on_the_panel() {
    let mut app = App::start("camera-hidden", &[], None);
    one_panel(&mut app);
    for _ in 0..4 {
        app.key("shift-right");
    }
    standing_still(&mut app, "Untitled");
    // The window's button; the node has one too.
    let tab = app
        .elements()
        .into_iter()
        .filter(|button| button.label == "New Tab")
        .min_by(|a, b| a.y.total_cmp(&b.y));
    app.press_at(MouseButton::Left, tab.unwrap().center());
    app.wait_gone("AXGroup", "Canvas Files");
    app.click("AXButton", "Reveal Untitled");
    let (first, canvas) = node_and_canvas_middle(&mut app);
    assert!((first - canvas).abs() < 2.0, "first shown at {first}");
    standing_still(&mut app, "Untitled");
    let (last, _) = node_and_canvas_middle(&mut app);
    assert!((last - canvas).abs() < 2.0, "{last}");
}

#[test]
fn a_stored_canvas_opens_with_its_panels() {
    let mut app = App::start("canvas-stored", &[], None);
    app.key("c");
    app.click("AXButton", "Add Terminal");
    app.wait_element("AXRadioButton", "Terminal 1");
    app.click("AXButton", "Add Files Panel");
    app.wait_element("AXButton", "Create new files at position 1");
    app.key("enter");
    app.wait_element("AXTextField", "Filter files");
    // Neither the engine nor the app keeps it in memory.
    app.restart_engine();
    app.restart_desktop();
    for tab in ["Canvas", "Terminal 1", "Untitled"] {
        app.wait_element("AXRadioButton", tab);
    }
}

#[test]
fn the_canvas_is_where_it_was_left_after_a_restart() {
    let mut app = App::start("canvas-camera", &[], None);
    app.key("c");
    app.click("AXButton", "Zoom Out");
    app.click("AXButton", "Zoom Out");
    zoomed_to(&mut app, "80%");
    // Saved once the camera rests.
    std::thread::sleep(Duration::from_secs(1));
    app.restart_desktop();
    app.key("c");
    zoomed_to(&mut app, "80%");
}

/// Like Electron: a canvas nobody has looked at shows its own corner at full
/// size. It does not centre what is on it.
#[test]
fn a_canvas_seen_for_the_first_time_shows_its_corner() {
    let mut app = App::start("canvas-first-look", &[], None);
    app.key("c");
    app.wait_element("AXButton", "Reset Zoom");
    let canvas = app.document().canvases.keys().next().unwrap().clone();
    app.edit_document(vec![Operation::CreatePanel {
        id: PanelId::new("first").unwrap(),
        panel: Panel {
            kind: PanelKind::Browser,
            title: "First".into(),
            fields: Default::default(),
            canvas: None,
            worktree: None,
        },
        target: PlacementTarget::CanvasNode {
            canvas,
            node: NodeId::new("first-node").unwrap(),
            stack: DockId::new("first-stack").unwrap(),
            rect: Rect {
                x: 80.0,
                y: 60.0,
                width: 640.0,
                height: 500.0,
            },
        },
    }]);
    let left = app.wait_element("AXRadioButton", "Canvas").x;
    let tab = app.wait_element("AXRadioButton", "First");
    assert!((70.0..=100.0).contains(&(tab.x - left)), "{}", tab.x - left);
    assert!((58.0..=72.0).contains(&tab.y), "{}", tab.y);
}
