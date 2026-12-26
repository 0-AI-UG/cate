use super::*;

const SESSION: &str = "99999999-1111-4222-8333-444444444444";
const TEXT: &str = "Read the private Bash bridge transcript";

#[tokio::test]
#[ignore = "spawned only inside a disposable Claude Bash bridge PTY"]
async fn report_through_native_bash() {
    if !hook_fixture_child_requested() {
        return;
    }
    timeout(Duration::from_secs(8), async {
        let settings: Value =
            serde_json::from_slice(&fs::read(".claude/settings.local.json").unwrap()).unwrap();
        let command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        let mut bash = Command::new("/bin/bash")
            .args(["--noprofile", "--norc", "-c", command])
            .env_remove("BASH_ENV")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(
            bash.stdin.take().unwrap(),
            &json!({
                "hook_event_name": "SessionStart",
                "session_id": SESSION,
                "cwd": std::env::current_dir().unwrap(),
                "transcript_path": std::env::var("CATE_FIXTURE_TRANSCRIPT").unwrap(),
            }),
        )
        .unwrap();
        let output = bash.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "native Bash hook failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
        fs::write("bash-hook-ack", b"").unwrap();
        wait_for_file(Path::new("retire-bash-hook")).await;
    })
    .await
    .expect("isolated native Bash bridge fixture deadline");
}

#[tokio::test]
async fn generated_claude_hook_quotes_the_native_bridge_and_reads_bash_stdin() {
    timeout(Duration::from_secs(15), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().canonicalize().unwrap();
        let workspace = root.join("workspace with spaces");
        let home = root.join("home");
        let claude = root.join("Claude config");
        let bridge_directory = root.join("Cate's hook directory");
        for path in [&workspace, &home, &bridge_directory] {
            fs::create_dir(path).unwrap();
        }
        let project_base: String = workspace.to_str().unwrap().chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let projects = claude.join("projects").join(project_base);
        fs::create_dir_all(&projects).unwrap();
        let transcript = projects.join(format!("{SESSION}.jsonl"));
        let first = json!({
            "type": "user", "sessionId": SESSION, "cwd": workspace,
            "uuid": "11111111-2222-4333-8444-555555555555", "parentUuid": null,
            "message": {"role": "user", "content": TEXT},
        });
        fs::write(&transcript, format!("{first}\n")).unwrap();
        let executable = root.join("claude");
        fs::write(&executable, b"#!/bin/sh\nCATE_TEST_PTY_CHILD=1 exec \"$CATE_AGENT_FIXTURE\" --ignored --exact claude_bash::report_through_native_bash --nocapture\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let bridge = bridge_directory.join("cate");
        let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("pinned CLI fixture")).canonicalize().unwrap();
        symlink(cli, &bridge).unwrap();

        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let mut runtime = config.start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate { program: "/bin/sh".into(), args: vec![] }),
            fallbacks: vec![], home, terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        }).await.unwrap();
        let provider = AgentProvider::ClaudeCode;
        runtime.configure_agent_launches(BTreeMap::from([(provider, AgentLaunchProfile {
            executable, hook_bridge: Some(bridge),
            environment: BTreeMap::from([
                ("CATE_AGENT_FIXTURE".into(), std::env::current_exe().unwrap().to_str().unwrap().into()),
                ("CLAUDE_CONFIG_DIR".into(), claude.to_str().unwrap().into()),
                ("CATE_FIXTURE_TRANSCRIPT".into(), transcript.to_str().unwrap().into()),
            ]),
        })])).unwrap();
        let trust = runtime.trust();
        trust.change(TrustChange { expected: trust.current().cursor, trusted: true }).await.unwrap();
        let policy = trust.agent_hook_policy().await.unwrap();
        trust.set_agent_hook_mode(agent::HookModeChange { expected: policy.cursor, provider, mode: AgentHookMode::On }).await.unwrap();
        drop(trust);
        let panel_id = PanelId::new("private-bash-hook").unwrap();
        add_terminal(runtime.document_handle(), &panel_id, 1).await;
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = connect_owner(&config).await;
        let terminal = launch_agent(&mut peer, &panel_id, provider).await;
        let settings: Value = serde_json::from_slice(&fs::read(workspace.join(".claude/settings.local.json")).unwrap()).unwrap();
        assert_eq!(settings["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            format!(r#"CATE_HOOK_PROVIDER=claude-code '{}/Cate'\''s hook directory/cate' agent-hook"#, root.display()));
        wait_for_file(&workspace.join("bash-hook-ack")).await;
        let activity = peer.call::<agent::Activity>(&()).await;
        assert_eq!(activity.entries, [agent::ActivityEntry { context_pending: false, context_sent_at: None,
            session: terminal.session.clone(), terminal: terminal.terminal, provider, status: AgentStatus::Idle,
        }]);
        let page = peer.call::<agent::Conversation>(&agent::ConversationRequest { terminal, older_than: None }).await;
        assert_eq!(page.provider_session, SESSION);
        assert_eq!(page.messages.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(), [TEXT]);
        fs::write(workspace.join("retire-bash-hook"), b"").unwrap();
        drop(peer);
        shutdown.send(()).unwrap();
        serving.await.unwrap().unwrap();
    }).await.expect("isolated native Claude Bash hook deadline");
}
