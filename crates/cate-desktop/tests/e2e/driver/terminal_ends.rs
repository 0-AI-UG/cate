//! What a terminal does when its program ends.

use super::{App, MouseButton, MousePhase};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

/// Like Electron: quitting an agent leaves a shell in its terminal.
#[test]
fn a_terminal_takes_shell_commands_after_its_agent_quit() {
    let mut app = App::start("agent-quits", &[], None);
    let home = app.fixture.root().join("home");
    let claude = app.fixture.root().join("bin/claude");
    // Ends at the first line it gets.
    fs::write(
        &claude,
        "#!/bin/sh\n: > \"$HOME/agent-ready\"\nIFS= read -r line\n: > \"$HOME/agent-quit\"\n",
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    app.key("c");
    let button = app.wait_element("AXButton", "Add Terminal").center();
    app.wait_for("the agents over the toolbar", |app| {
        app.mouse(MousePhase::Move, MouseButton::Left, button, 0);
        std::thread::sleep(Duration::from_millis(300));
        app.find("AXMenuItem", "New Claude Code")
    });
    app.wait_active("AXMenuItem", "New Claude Code");
    app.key("enter");
    let exists = |app: &mut App, file: &str| {
        app.wait_for(file, |_| home.join(file).exists().then_some(()));
    };
    exists(&mut app, "agent-ready");
    app.click("AXButton", "Focus terminal");
    app.text("bye\n");
    exists(&mut app, "agent-quit");
    // The shell starts after the agent's end was seen; typing goes to it then.
    app.wait_for("the shell to run a command", |app| {
        app.text(": > \"$HOME/shell-ran\"\n");
        std::thread::sleep(Duration::from_millis(300));
        home.join("shell-ran").exists().then_some(())
    });
}
