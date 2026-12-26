//! What Settings and the canvas say and change about the runtime's life.

use super::{App, Command, MouseButton, MousePhase, fs};
use cate_foundation::{
    paths::{DataPaths, WorkspacePaths},
    prepare_private_directory,
};
use cate_transport::LocalListener;
use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Mutex},
};

#[path = "availability/peer.rs"]
mod peer;
use peer::{AvailabilityPeer, Change};

const COMMANDS: &str = "Include terminal commands";

fn paths(root: &Path) -> WorkspacePaths {
    let paths = WorkspacePaths::new(&root.join("project"), &DataPaths::new(root).unwrap()).unwrap();
    prepare_private_directory(paths.directory()).unwrap();
    paths
}

/// Only commands count, so a person at the app holds nothing awake.
fn write_custom_policy(root: &Path) {
    let settings = paths(root).directory().join("settings.json");
    fs::write(&settings, r#"{"format":1,"keepRunningWhile":["commands"]}"#).unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
}

impl App {
    fn open_power(&mut self) {
        self.open_settings("Availability");
        self.wait_element("AXButton", "Stop Workspace\u{2026}");
    }

    fn choose_after_closing(&mut self, from: &str, to: &str) {
        self.click("AXButton", &format!("After closing: {from}"));
        self.click("AXMenuItem", to);
        self.wait_element("AXButton", &format!("After closing: {to}"));
    }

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
fn terminal_commands_count_only_with_finish_and_the_choice_stays() {
    let mut app = App::start("after-closing", &[], None);
    app.open_power();
    app.click("AXButton", "After closing: Stop it");
    for choice in ["Stop it", "Finish running work", "Keep available"] {
        app.wait_element("AXMenuItem", choice);
    }
    assert!(app.find("AXMenuItem", "Custom").is_none());
    assert!(app.find("AXCheckBox", COMMANDS).is_none());
    app.click("AXMenuItem", "Finish running work");
    app.wait_switches(&[(COMMANDS, true, true)]);
    app.click("AXCheckBox", COMMANDS);
    app.wait_switches(&[(COMMANDS, false, true)]);
    app.click("AXButton", "Close Settings");
    app.wait_gone("AXWindow", "Settings");
    app.open_power();
    app.wait_element("AXButton", "After closing: Finish running work");
    app.wait_switches(&[(COMMANDS, false, true)]);
    app.choose_after_closing("Finish running work", "Keep available");
    app.wait_gone("AXCheckBox", COMMANDS);
    app.choose_after_closing("Keep available", "Stop it");
    assert!(app.find("AXCheckBox", COMMANDS).is_none());
}

#[test]
fn a_policy_written_by_hand_is_named_custom_until_another_is_picked() {
    let mut app = App::start_prepared("custom-policy", None, |root, _| write_custom_policy(root));
    app.open_power();
    app.wait_element("AXButton", "After closing: Custom");
    // No device is paired, so none loses the workspace.
    assert!(app.find("AXButton", "Stay available").is_none());
    app.choose_after_closing("Custom", "Stop it");
    app.click("AXButton", "After closing: Stop it");
    app.wait_element("AXMenuItem", "Keep available");
    assert!(app.find("AXMenuItem", "Custom").is_none());
}

/// Starts the app over a runtime that this test answers for.
fn start_with_peer(name: &'static str) -> (App, Arc<Mutex<AvailabilityPeer>>) {
    let peer = Arc::new(Mutex::new(AvailabilityPeer::new()));
    let served = Arc::clone(&peer);
    let app = App::start_prepared(name, None, |root, serve| {
        let socket = paths(root).socket();
        let (bound, ready) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let listener = LocalListener::bind(&socket).unwrap();
                bound.send(()).unwrap();
                peer::serve(listener, served).await;
            });
        });
        ready.recv().unwrap();
        // In place of the engine, only says that it is ready.
        *serve = Command::new("/bin/sh");
        serve.env_clear().args(["-c", "echo '{}'; exec sleep 600"]);
    });
    (app, peer)
}

#[test]
fn power_says_why_it_shows_no_policy_recovers_and_writes_only_what_was_picked() {
    const ERROR: &str = "Could not read the workspace's settings. Retrying…";
    let (mut app, peer) = start_with_peer("unreadable-policy");
    app.open_power();
    app.wait_text_shown(ERROR);
    let choices = |app: &mut App| app.texts("After closing").len();
    assert_eq!(choices(&mut app), 0);
    let asked = peer.lock().unwrap().read_attempts;
    app.wait_for("another attempt", |_| {
        (peer.lock().unwrap().read_attempts > asked).then_some(())
    });
    assert_eq!(choices(&mut app), 0);

    peer.lock().unwrap().readable = true;
    app.wait_element("AXButton", "After closing: Finish running work");
    assert_eq!(app.texts(ERROR), [""; 0]);
    app.wait_switches(&[(COMMANDS, true, true)]);
    app.click("AXCheckBox", COMMANDS);
    // Not usable while the runtime saves.
    app.wait_switches(&[(COMMANDS, true, false), (COMMANDS, false, true)]);
    app.choose_after_closing("Finish running work", "Keep available");
    app.choose_after_closing("Keep available", "Stop it");
    let peer = peer.lock().unwrap();
    let activity = |revision, agents| Change::Activity {
        revision,
        agents,
        commands: false,
        clients: true,
    };
    let available = |revision, available| Change::Available {
        revision,
        available,
    };
    assert_eq!(
        peer.changes,
        [
            activity(3, true),
            available(4, true),
            activity(5, false),
            available(6, false),
        ]
    );
    let set_awake = cate_protocol::runtime_rpc::SET_KEEP_AWAKE;
    assert!(peer.methods.iter().all(|method| method != set_awake));
}

/// Electron replaces the wait with the runtime's message and a Retry button.
#[test]
#[ignore = "gap: native-availability-manual-retry"]
fn power_offers_a_retry_when_the_runtime_does_not_answer() {
    let (mut app, _peer) = start_with_peer("manual-retry");
    app.open_power();
    app.wait_element("AXButton", "Retry");
}

#[test]
fn keep_awake_is_switched_by_its_key_and_timed_from_the_canvas_button() {
    const MENU: &str = "Keep awake duration";
    let mut app = App::start_prepared("keep-awake", None, |root, _| write_custom_policy(root));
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
