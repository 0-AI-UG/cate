//! `cate` commands from a Cate terminal, against a runtime with a document
//! shell: the actual CLI with the credentials of the calling terminal.
use super::{
    ScreenPeer, agent_start::cli, caller_terminal, caller_wire_launch, change_cli, cli_policy,
    config, create_caller_panels, grant, ready, run, session_catalog, terminal_options,
};
use cate_model::*;
use cate_protocol::{CallerToken, Reply, RpcMethod, terminal_rpc as terminal};
use std::{collections::BTreeMap, fs, path::PathBuf, process::Output, time::Duration};
use tokio::time::{Instant, sleep};

struct Workspace {
    files: PathBuf,
    config: cate_engine::EngineConfig,
    token: CallerToken,
    _owner: ScreenPeer,
    root: PathBuf,
}

impl Workspace {
    async fn cate(&self, args: &[&str]) -> Output {
        cli(&self.config, &self.token, args).await
    }

    async fn ok(&self, args: &[&str]) -> String {
        let output = self.cate(args).await;
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    async fn fails(&self, args: &[&str], code: i32) -> String {
        let output = self.cate(args).await;
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    async fn until(&self, args: &[&str], wanted: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let output = self.ok(args).await;
            if wanted(&output) {
                return output;
            }
            assert!(Instant::now() < deadline, "{args:?}: {output}");
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn enter(&self, line: &str) {
        let line = format!("{line}\n");
        self.ok(&["terminal", "send", "--panel", "shell", "--text", &line])
            .await;
    }
}

/// A runtime with the panels `caller`, which only holds the credentials, and
/// `shell`, an interactive `/bin/sh` in the workspace.
fn in_workspace<F: Future<Output = ()>>(test: impl FnOnce(Workspace) -> F) {
    run(async {
        let (fixture, config) = config();
        let root = fs::canonicalize(config.runtime.workspace()).unwrap();
        let bin = fixture.root().join("bin");
        fs::create_dir(&bin).unwrap();
        let home = fixture.root().join("commands-home");
        fs::create_dir(&home).unwrap();
        let runtime = config
            .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
                preferred: Some(cate_engine::ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                }),
                fallbacks: vec![],
                home,
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([
                    ("PATH".into(), format!("{}:/usr/bin:/bin", bin.display())),
                    ("PS1".into(), "ready> ".into()),
                ]),
            })
            .await
            .unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async {
            let _ = stopped.await;
        }));
        let mut owner = ScreenPeer::open(&config, Some(233), false).await;
        let mut policy = cli_policy(&mut owner).await;
        policy.enabled = true;
        policy.control = true;
        assert!(matches!(
            change_cli(&mut owner, &policy).await,
            Reply::Ok(_)
        ));
        create_caller_panels(&mut owner, &epoch, &["caller", "shell"]).await;
        let sessions = session_catalog(&mut owner).await.sessions;
        let session = |panel: &str| {
            let row = sessions.iter().find(|row| row.id.panel.as_str() == panel);
            row.unwrap().id.clone()
        };
        let marker = fixture.root().join("caller");
        caller_wire_launch(&mut owner, session("caller"), &marker).await;
        let credentials = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(credentials["token"].as_str().unwrap().to_owned()).unwrap();
        let launch = terminal::ShellLaunchRequest {
            session: session("shell"),
            operation: 1,
            size: cate_protocol::terminal_screen::Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal_options().palette,
        };
        let Reply::Ok(value) = caller_terminal::<terminal::Shell>(&mut owner, &launch).await else {
            panic!("the shell did not launch");
        };
        assert!(matches!(
            terminal::Shell::decode_output(value)
                .unwrap()
                .launch
                .outcome,
            terminal::LaunchOutcome::Started { .. }
        ));
        test(Workspace {
            files: fixture.root().into(),
            config,
            token,
            _owner: owner,
            root,
        })
        .await;
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    });
}

#[test]
fn an_agent_run_outside_the_checkout_is_told_apart_and_gets_no_prompt() {
    in_workspace(|workspace| async move {
        let elsewhere = workspace.files.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::create_dir(workspace.root.join("inside")).unwrap();
        let list = ["agent", "list"];
        for provider in AgentProvider::ALL {
            let command = provider.definition().executable;
            // Silent, as an agent without Cate's hooks is; it shows its input.
            std::os::unix::fs::symlink("/bin/cat", workspace.files.join("bin").join(command))
                .unwrap();
            let start = format!("cd '{}' && {command}", elsewhere.display());
            workspace.enter(&start).await;
            let listed = workspace
                .until(&list, |list| list.contains("agent-outside-workspace"))
                .await;
            assert!(listed.contains("shell\t"), "{listed}");
            assert!(
                listed.contains(provider.definition().display_name),
                "{listed}"
            );
            let refused = workspace
                .fails(&["agent", "send", "shell", "draw the scene"], 1)
                .await;
            assert!(
                refused.starts_with("cate: cate.agent.send: agent-outside-workspace: it runs outside the workspace, where Cate installs no hooks; start it inside the workspace, or type into it with cate terminal type"),
                "{refused}"
            );
            // Only a person can go on here, so a wait ends at once.
            let started = Instant::now();
            workspace.ok(&["agent", "wait", "shell"]).await;
            assert!(started.elapsed() < Duration::from_secs(4));
            let screen = workspace
                .ok(&["terminal", "read", "--panel", "shell"])
                .await;
            assert!(!screen.contains("draw the scene"), "{screen}");

            workspace
                .ok(&["terminal", "send", "--panel", "shell", "--text", "\u{3}"])
                .await;
            workspace
                .until(&list, |list| list.starts_with("(no agent runs)"))
                .await;
        }
        // In a folder of the checkout it is not outside.
        let inside = format!("cd '{}/inside' && codex", workspace.root.display());
        workspace.enter(&inside).await;
        // One scan later at the latest.
        sleep(Duration::from_secs(6)).await;
        let listed = workspace.ok(&list).await;
        assert!(!listed.contains("agent-outside-workspace"), "{listed}");
    });
}

#[test]
fn panel_commands_list_select_rename_and_close() {
    in_workspace(|w| async move {
        assert_eq!(w.ok(&["panel", "current"]).await, "(no panel selected)\n");
        assert_eq!(w.ok(&["panel", "set", "sh"]).await, "shell\n");
        assert_eq!(w.ok(&["panel", "current"]).await, "shell\n");
        assert_eq!(
            w.fails(&["panel", "set", "gone"], 1).await,
            "cate: cate.panel.target.set: no panel matching 'gone'\n"
        );
        assert_eq!(w.ok(&["panel", "clear"]).await, "ok\n");
        assert_eq!(
            w.ok(&["panel", "current", "--json"]).await,
            "{\"panelId\":null}\n"
        );

        assert_eq!(
            w.ok(&["panel", "title", "Build", "server", "--panel", "shell"])
                .await,
            "panelId  shell\ntitle    Build server\n"
        );
        // Without a panel it is the calling one, whatever is selected.
        w.ok(&["panel", "set", "shell"]).await;
        w.ok(&["panel", "title", "Mine"]).await;
        assert_eq!(
            w.ok(&["panel", "list"]).await,
            "  ID      TYPE      TITLE\n  caller  terminal  Mine\n  shell   terminal  Build server\n"
        );

        w.enter("/bin/sleep 60").await;
        w.until(&["terminal", "read", "--panel", "shell"], |screen| {
            screen.contains("sleep 60")
        })
        .await;
        sleep(Duration::from_millis(500)).await;
        let refused = w.fails(&["panel", "close", "shell"], 1).await;
        assert!(
            refused.starts_with(
                "cate: cate.panel.close: sleep is running in Build server; pass --discard to close it anyway"
            ),
            "{refused}"
        );
        assert!(w.ok(&["panel", "list"]).await.contains("shell"));
        assert_eq!(
            w.ok(&["panel", "close", "--panel", "shell", "--discard", "--json"])
                .await,
            "{\"panelIds\":[\"shell\"]}\n"
        );
        assert!(!w.ok(&["panel", "list"]).await.contains("shell"));
        // The selected panel is closed: nothing is selected.
        assert_eq!(w.ok(&["panel", "current"]).await, "(no panel selected)\n");
        let gone = w.fails(&["panel", "close", "shell"], 1).await;
        assert!(
            gone.starts_with("cate: cate.panel.close: no panel matching 'shell'"),
            "{gone}"
        );
    });
}
