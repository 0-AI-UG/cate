//! Where `cate agent start` runs the agent (legacy daemon.agents.test.ts and
//! start.test.ts): an idle terminal panel, or a worktree made for it.
use std::os::unix::fs::PermissionsExt;
use super::*;
use cate_engine::EngineConfig;
use cate_protocol::DocumentSnapshot;

fn git(root: &Path, home: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

struct Places {
    fixture: cate_test_support::TestRun,
    config: EngineConfig,
    workspace: std::path::PathBuf,
    home: std::path::PathBuf,
    epoch: EpochId,
    token: CallerToken,
    peer: ScreenPeer,
    stop: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl Places {
    /// A repository whose `.codex` folder only the main checkout has, with
    /// the calling terminal and `shells` beside it.
    async fn open(shells: &[&str], broken_agent: bool) -> Self {
        let (fixture, config) = config();
        let workspace = fs::canonicalize(config.runtime.workspace()).unwrap();
        let home = fixture.root().join("places-home");
        let bin = fixture.root().join("places-bin");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&bin).unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Cate Fixture\n\temail = fixture@example.invalid\n[commit]\n\tgpgsign = false\n",
        )
        .unwrap();
        git(&workspace, &home, &["init", "--quiet"]);
        fs::write(workspace.join("notes.txt"), "base\n").unwrap();
        git(&workspace, &home, &["add", "notes.txt"]);
        git(&workspace, &home, &["commit", "--quiet", "-m", "base"]);
        fs::create_dir(workspace.join(".codex")).unwrap();
        fake_codex(
            &bin,
            &fixture.root().join("places-launches"),
            false,
            "exec /bin/cat\n",
        );
        if broken_agent {
            fs::write(bin.join("codex"), "#!/nonexistent/interpreter\n").unwrap();
        }
        let mut runtime = config
            .start_local_terminals_with_shell(cate_engine::TerminalShellProfile {
                preferred: Some(cate_engine::ShellCandidate {
                    program: "/bin/sh".into(),
                    args: vec![],
                }),
                fallbacks: vec![],
                home: home.clone(),
                terminal_type: "xterm-256color".into(),
                environment: BTreeMap::from([
                    ("PATH".into(), format!("{}:/usr/bin:/bin", bin.display())),
                    ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ]),
            })
            .await
            .unwrap();
        runtime.use_cli("/usr/bin/true".into());
        runtime.enable_agent_discovery().unwrap();
        grant(&runtime.trust()).await;
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let mut peer = ScreenPeer::open(&config, Some(233), false).await;
        let panels: Vec<_> = ["caller"].iter().chain(shells).copied().collect();
        super::super::create_caller_panels(&mut peer, &epoch, &panels).await;
        let mut allow = cli_policy(&mut peer).await;
        allow.enabled = true;
        allow.enabled = true;
        assert!(matches!(change_cli(&mut peer, &allow).await, Reply::Ok(_)));
        let caller = session(&mut peer, "caller").await.id;
        let marker = fixture.root().join("places-caller");
        caller_wire_launch(&mut peer, caller, &marker).await;
        let credentials = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(credentials["token"].as_str().unwrap().to_owned()).unwrap();
        for shell in shells {
            let request = terminal_rpc::ShellLaunchRequest {
                session: session(&mut peer, shell).await.id,
                operation: 1,
                size: cate_protocol::terminal_screen::Size {
                    rows: 24,
                    cols: 80,
                    pixel_width: 0,
                    pixel_height: 0,
                },
                history_lines: 0,
                palette: super::super::terminal_options().palette,
            };
            let reply = caller_terminal::<terminal_rpc::Shell>(&mut peer, &request).await;
            let Reply::Ok(value) = reply else {
                panic!("{shell} did not launch: {reply:?}");
            };
            assert!(matches!(
                terminal_rpc::Shell::decode_output(value)
                    .unwrap()
                    .launch
                    .outcome,
                terminal_rpc::LaunchOutcome::Started { .. }
            ));
        }
        if broken_agent {
            // Codex starts through Cate's launcher: that cannot run either.
            let launcher = config
                .runtime
                .directory()
                .join("agents/hooks/cate-hook-codex/codex");
            fs::set_permissions(launcher, fs::Permissions::from_mode(0o600)).unwrap();
        }
        Self {
            fixture,
            config,
            workspace,
            home,
            epoch,
            token,
            peer,
            stop,
            serving,
        }
    }

    async fn cate(&self, args: &[&str]) -> Result<String, String> {
        let output = cli(&self.config, &self.token, args).await;
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
        if output.status.success() {
            Ok(text(&output.stdout))
        } else {
            Err(text(&output.stderr))
        }
    }

    async fn document(&mut self) -> DocumentSnapshot {
        caption_snapshot(&mut self.peer).await
    }

    async fn close(self) {
        drop(self.peer);
        self.stop.send(()).unwrap();
        self.serving.await.unwrap();
        drop(self.fixture);
    }
}

async fn session(peer: &mut ScreenPeer, panel: &str) -> terminal_rpc::SessionInfo {
    session_catalog(peer)
        .await
        .sessions
        .into_iter()
        .find(|row| row.id.panel.as_str() == panel)
        .unwrap()
}

async fn first_prompt(checkout: &Path, prompt: &str) {
    let file = checkout.join("agent-first-prompt");
    timeout(Duration::from_secs(15), async {
        while fs::read_to_string(&file).ok().as_deref() != Some(&format!("{prompt}\n")) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no agent got {prompt:?} in {}", checkout.display()));
}

#[test]
fn an_agent_starts_in_an_idle_terminal_or_a_new_worktree_and_never_in_a_busy_one() {
    run(async {
        let mut places = Places::open(&["idle", "busy"], false).await;
        let busy = session(&mut places.peer, "busy").await.terminal.unwrap();
        let typed = caller_terminal::<terminal_rpc::Control>(
            &mut places.peer,
            &terminal_rpc::TerminalCommand {
                epoch: places.epoch.clone(),
                terminal: busy,
                sequence: 1,
                action: terminal_rpc::TerminalAction::Input {
                    bytes: b"/bin/sleep 50\r".to_vec(),
                },
            },
        )
        .await;
        assert!(matches!(typed, Reply::Ok(_)), "{typed:?}");
        timeout(Duration::from_secs(5), async {
            while terminal_catalog(&mut places.peer)
                .await
                .terminals
                .iter()
                .find(|row| row.cursor.terminal == busy)
                .unwrap()
                .foreground
                .is_none()
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the busy shell never ran its program");

        let shell = session(&mut places.peer, "idle").await;
        let before = places.document().await;
        for (panel, refusal) in [
            ("busy", "terminal-busy"),
            ("caller", "agent-cannot-replace-caller-terminal"),
            ("missing", "terminal-not-found"),
        ] {
            let refused = places
                .cate(&["agent", "start", "--panel", panel, "again"])
                .await
                .unwrap_err();
            assert!(refused.contains(refusal), "{panel}: {refused}");
        }
        // No worktree is made for a start that is refused.
        let refused = places
            .cate(&[
                "agent",
                "start",
                "--panel",
                "busy",
                "--new-worktree",
                "unused",
                "again",
            ])
            .await
            .unwrap_err();
        assert!(refused.contains("terminal-busy"), "{refused}");
        assert!(!places.workspace.join(".cate/worktrees").exists());
        assert_eq!(places.document().await.sequence, before.sequence);

        for (command, target, hint) in [
            ("send", "idle", "cate agent start --panel idle"),
            ("send", "missing", "agent-panel-not-found"),
            ("wait", "idle", "cate agent start --panel idle"),
            ("wait", "missing", "agent-panel-not-found"),
        ] {
            let mut args = vec!["agent", command, target];
            if command == "send" {
                args.push("hello");
            }
            let refused = places.cate(&args).await.unwrap_err();
            assert!(refused.contains(hint), "{command} {target}: {refused}");
        }

        assert_eq!(
            places
                .cate(&["agent", "start", "--panel", "idle", "in this terminal"])
                .await
                .unwrap(),
            "idle"
        );
        first_prompt(&places.workspace, "in this terminal").await;
        let after = places.document().await;
        let idle = PanelId::new("idle").unwrap();
        // The panel keeps its place and its record; only its session is new.
        assert_eq!(after.document.panels[&idle], before.document.panels[&idle]);
        assert_eq!(
            after.document.placements().unwrap()[&idle],
            before.document.placements().unwrap()[&idle]
        );
        let agent = session(&mut places.peer, "idle").await;
        assert_ne!(agent.id, shell.id);
        assert_ne!(agent.terminal, shell.terminal);
        let shells = terminal_catalog(&mut places.peer).await.terminals;
        assert!(
            !shells
                .iter()
                .any(|row| Some(row.cursor.terminal) == shell.terminal && row.exit.is_none()),
            "the replaced shell still runs"
        );
        assert_eq!(
            session(&mut places.peer, "busy").await.terminal,
            Some(busy),
            "another terminal was replaced"
        );
        let refused = places
            .cate(&["agent", "start", "--panel", "idle", "again"])
            .await
            .unwrap_err();
        assert!(refused.contains("terminal-busy"), "{refused}");

        let started = places
            .cate(&[
                "agent",
                "start",
                "--new-worktree",
                "side work",
                "--title",
                "Side work",
                "in a worktree",
            ])
            .await
            .unwrap();
        let checkout = places.workspace.join(".cate/worktrees/side-work");
        first_prompt(&checkout, "in a worktree").await;
        let document = places.document().await.document;
        let panel = &document.panels[&PanelId::new(started).unwrap()];
        assert_eq!(panel.title, "Side work");
        let worktree = &document.worktrees[panel.worktree.as_ref().unwrap()];
        assert_eq!(Path::new(&worktree.path), checkout);
        assert_eq!(
            git(&checkout, &places.home, &["branch", "--show-current"]).trim(),
            "side-work"
        );
        places.close().await;
    });
}

#[test]
fn a_worktree_made_for_an_agent_that_cannot_start_is_removed_again() {
    run(async {
        let mut places = Places::open(&["idle"], true).await;
        let refused = places
            .cate(&["agent", "start", "--new-worktree", "side-work", "task"])
            .await
            .unwrap_err();
        assert!(refused.contains("could not start"), "{refused}");
        // A terminal that was lent to the agent is not closed with it.
        let lent = [
            "agent",
            "start",
            "--panel",
            "idle",
            "--new-worktree",
            "side-work",
            "task",
        ];
        let refused = places.cate(&lent).await.unwrap_err();
        assert!(refused.contains("could not start"), "{refused}");
        let document = places.document().await.document;
        let idle = &document.panels[&PanelId::new("idle").unwrap()];
        assert_eq!(idle.worktree, None);
        assert!(!places.workspace.join(".cate/worktrees/side-work").exists());
        assert_eq!(
            git(
                &places.workspace,
                &places.home,
                &["branch", "--list", "side-work"]
            ),
            ""
        );
        let document = places.document().await.document;
        assert!(document.worktrees.is_empty(), "{:?}", document.worktrees);
        assert!(
            document
                .panels
                .values()
                .all(|panel| panel.worktree.is_none())
        );
        places.close().await;
    });
}
