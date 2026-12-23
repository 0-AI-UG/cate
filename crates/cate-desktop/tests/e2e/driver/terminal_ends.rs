//! What a terminal does when its program ends or it starts again.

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

/// Like Electron: a fresh shell in the terminal's checkout. A running program
/// is asked about first.
#[test]
fn restart_terminal_asks_about_a_program_and_opens_a_fresh_shell() {
    let mut app = App::start("terminal-restart", &[], None);
    let home = app.fixture.root().join("home");
    let project = app.project();
    app.click("AXButton", "Terminal");
    // The shell's process and directory, once it runs commands. A restart may
    // replace the terminal after the click, so every try focuses it.
    let shell = |app: &mut App, file: &str| {
        let path = home.join(file);
        app.wait_for("the shell to answer", |app| {
            app.click("AXButton", "Focus terminal");
            app.text(&format!("echo $$ $PWD > \"$HOME/{file}\"\n"));
            std::thread::sleep(Duration::from_millis(300));
            let said = fs::read_to_string(&path).ok()?;
            let (pid, directory) = said.trim_end().split_once(' ')?;
            Some((pid.to_owned(), directory.to_owned()))
        })
    };
    let restart = |app: &mut App| {
        app.key("cmd-k");
        app.wait_element("AXWindow", "Command palette");
        app.text("Restart Terminal");
        app.wait_element("AXStaticText", "Restart Terminal");
        app.key("enter");
        app.wait_gone("AXWindow", "Command palette");
    };
    let first = shell(&mut app, "first");
    app.text("cd /; : > \"$HOME/program\"; /bin/sleep 600\n");
    let runs = |pid: &str| {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    app.wait_for("the program", |_| {
        home.join("program").exists().then_some(())
    });
    std::thread::sleep(Duration::from_secs(1));
    restart(&mut app);
    app.click("AXButton", "Cancel");
    app.wait_gone("AXButton", "Cancel");
    assert!(runs(&first.0));

    restart(&mut app);
    app.click("AXButton", "Restart");
    app.wait_for("the program to end", |_| (!runs(&first.0)).then_some(()));
    let second = shell(&mut app, "second");
    assert_ne!(second.0, first.0);
    assert_eq!(second.1, project.to_str().unwrap());

    // A shell at its prompt asks nothing.
    restart(&mut app);
    app.wait_for("the idle shell to end", |_| {
        (!runs(&second.0)).then_some(())
    });
    assert_ne!(shell(&mut app, "third").0, second.0);
}
