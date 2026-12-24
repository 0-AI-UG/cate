//! What a terminal does when its program ends or it starts again.

use super::{App, MouseButton, MousePhase, artifact};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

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
    start_claude(&mut app);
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

fn start_claude(app: &mut App) {
    app.key("c");
    let button = app.wait_element("AXButton", "Add Terminal").center();
    app.wait_for("the agents over the toolbar", |app| {
        app.mouse(MousePhase::Move, MouseButton::Left, button, 0);
        std::thread::sleep(Duration::from_millis(300));
        app.find("AXMenuItem", "New Claude Code")
    });
    app.wait_active("AXMenuItem", "New Claude Code");
    app.key("enter");
}

/// Like Electron: the agent that ran when the engine died continues its
/// session in its terminal, and takes what the person types.
#[test]
fn an_agent_continues_by_itself_after_the_engine_restarts() {
    let mut app = App::start("agent-continues", &[], None);
    let home = app.fixture.root().join("home");
    let session = "341e6a85-2dd3-4f97-a0d8-8471ad223648";
    let project = app.project();
    let bucket = project
        .to_str()
        .unwrap()
        .replace(|character: char| !character.is_ascii_alphanumeric(), "-");
    let transcript = home.join(format!(".claude/projects/{bucket}/{session}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let user = serde_json::json!({
        "type": "user", "sessionId": session, "cwd": project,
        "uuid": "125a7d46-4cc0-4d64-a0d8-e341d229ac29", "parentUuid": null,
        "message": {"role": "user", "content": "Keep the first prompt."}
    });
    fs::write(&transcript, format!("{user}\n")).unwrap();
    for kind in ["SessionStart", "UserPromptSubmit"] {
        let hook = serde_json::json!({
            "hook_event_name": kind, "session_id": session,
            "cwd": project, "transcript_path": transcript
        });
        fs::write(home.join(kind), hook.to_string()).unwrap();
    }
    let cli = Path::new(&artifact("CATE_E2E_ENGINE")).with_file_name("cate");
    let claude = app.fixture.root().join("bin/claude");
    fs::write(
        &claude,
        format!(
            "#!/bin/sh\nif [ \"${{1-}}\" = --version ]; then exit 0; fi\n\
             echo \"$*\" >> \"$HOME/starts\"\nif [ $# = 0 ]; then\n\
             for hook in SessionStart UserPromptSubmit; do\n\
             CATE_HOOK_PROVIDER=claude-code '{}' agent-hook < \"$HOME/$hook\"\ndone\nfi\n\
             : > \"$HOME/ready-$#\"\nwhile IFS= read -r line; do echo \"$line\" >> \"$HOME/typed\"; done\n",
            cli.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    start_claude(&mut app);
    let runtime = app.fixture.root().to_owned();
    app.wait_for("the session to be written down", |_| {
        let found = std::process::Command::new("/usr/bin/find")
            .arg(&runtime)
            .args(["-name", "claude-resume.json"])
            .output()
            .unwrap();
        (home.join("ready-0").exists() && !found.stdout.is_empty()).then_some(())
    });

    app.restart_engine();
    app.wait_for("the agent to continue", |_| {
        home.join("ready-2").exists().then_some(())
    });
    app.wait_for("the agent to take a line", |app| {
        app.click("AXButton", "Focus terminal");
        app.text("hello\n");
        std::thread::sleep(Duration::from_millis(300));
        home.join("typed").exists().then_some(())
    });
    assert_eq!(
        fs::read_to_string(home.join("starts")).unwrap(),
        format!("\n--resume {session}\n")
    );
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
