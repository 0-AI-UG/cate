//! What Settings and the canvas say and change about the runtime's life.

use super::{App, Command, MouseButton, MousePhase};

impl App {
    /// Whether the engine holds the Mac awake, through its `caffeinate`.
    fn wait_awake(&mut self, awake: bool) {
        let engine = self.engine.id().to_string();
        self.wait_for(
            &format!("the engine to hold the Mac awake: {awake}"),
            |_| {
                let found = Command::new("/usr/bin/pgrep")
                    .args(["-P", &engine, "-x", "caffeinate"])
                    .output()
                    .unwrap();
                (found.status.success() == awake).then_some(())
            },
        );
    }
}

#[test]
fn keep_awake_is_switched_by_its_key_and_timed_from_the_canvas_button() {
    const MENU: &str = "Keep awake duration";
    let mut app = App::start("keep-awake", &[], None);
    app.key("c");
    app.wait_element("AXButton", "Keep awake: off");
    app.wait_awake(false);
    assert!(app.find("AXWindow", "Settings").is_none());
    app.key("alt-cmd-k");
    app.wait_element("AXButton", "Keep awake: unlimited");
    app.wait_awake(true);
    app.key("alt-cmd-k");
    let button = app.wait_element("AXButton", "Keep awake: off").center();
    app.wait_awake(false);

    let rest = |app: &mut App, at| app.mouse(MousePhase::Move, MouseButton::Left, at, 0);
    let away = (button.0, button.1 - 300.0);
    rest(&mut app, away);
    rest(&mut app, button);
    app.wait_element("AXMenu", MENU);
    for item in [
        "Keep awake for 30m",
        "Keep awake for 1h",
        "Keep awake for 5h",
        "Keep awake unlimited",
    ] {
        app.wait_element("AXMenuItem", item);
    }
    assert!(app.find("AXMenuItem", "Turn off").is_none());
    // The card slides out of the bar.
    let item = app.standing_still("AXMenuItem", "Keep awake for 30m");
    app.press_at(MouseButton::Left, item);
    app.wait_element("AXButton", "Keep awake: 30m remaining");
    app.wait_awake(true);
    app.wait_gone("AXMenu", MENU);

    rest(&mut app, away);
    rest(&mut app, button);
    let item = app.standing_still("AXMenuItem", "Turn off");
    app.press_at(MouseButton::Left, item);
    app.wait_element("AXButton", "Keep awake: off");
    app.wait_awake(false);
    // A press switches it without the menu.
    for state in ["Keep awake: unlimited", "Keep awake: off"] {
        app.press_at(MouseButton::Left, button);
        app.wait_element("AXButton", state);
    }
    app.wait_awake(false);

    // The switch is kept and a request follows it. An engine under test is
    // given no lid: its switch would ask the person at this Mac for their
    // password.
    rest(&mut app, away);
    rest(&mut app, button);
    let switch = app.standing_still("AXMenuItem", "Keep screen on");
    assert!(app.find("AXMenuItem", "Run with lid closed").is_none());
    app.press_at(MouseButton::Left, switch);
    app.wait_for("the switch to be on", |app| {
        app.find("AXMenuItem", "Keep screen on")
            .filter(|switch| switch.value == "1")
    });
    app.wait_element("AXMenu", MENU);
    let item = app.standing_still("AXMenuItem", "Keep awake unlimited");
    app.press_at(MouseButton::Left, item);
    app.wait_element("AXButton", "Keep awake: unlimited, screen on");
    app.wait_awake(true);
}
