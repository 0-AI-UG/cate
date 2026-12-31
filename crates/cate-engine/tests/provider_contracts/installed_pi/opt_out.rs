use super::*;
use serde_json::json;

const SKILL: &str = "CATE_SKILL_DISCOVERY";
const ANSWER: &str = "Cate Pi fixture ready.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OptOut {
    OutsideCate,
    HooksOff,
}

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_runs_without_cates_code_outside_cate_and_turned_off() {
    for mode in [OptOut::OutsideCate, OptOut::HooksOff] {
        timeout(Duration::from_secs(40), verify_opt_out(mode))
            .await
            .expect("pinned Pi opt-out deadline");
    }
}

async fn verify_opt_out(mode: OptOut) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let skill_dir = workspace.join(".pi/skills/cate-contract");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        format!("---\nname: cate-contract\ndescription: {SKILL}\n---\nFixture skill.\n"),
    )
    .unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let model = model::ModelFixture::bind().await;
    let provider = AgentProvider::Pi;
    let profile = prepare_profile(&root, &workspace, &model).await;
    let mut settings = model::ModelFixture::settings();
    settings["defaultTools"] = json!(["read"]);
    let pi = root.join("home/pi");
    fs::write(pi.join("settings.json"), settings.to_string()).unwrap();

    let executable = profile.executable.clone();
    let environment = profile.environment.clone();
    if mode != OptOut::OutsideCate {
        // A one-shot run: Cate has no prompt to type.
        use_wrapper_flags(&executable, &format!("--print '{}'", model::FIRST.prompt));
    }
    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime
        .configure_agent_launches(BTreeMap::from([(provider, profile)]))
        .unwrap();
    let trust = runtime.trust();
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;
    let contracts: Vec<_> = contracts()
        .into_iter()
        .filter(|item| item.provider == provider)
        .collect();
    create_panels(&mut peer, epoch.clone(), &contracts).await;
    let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
    let [panel] = catalog.sessions.as_slice() else {
        panic!("expected only the fixture Pi terminal");
    };
    if mode == OptOut::HooksOff {
        peer.call::<runtime_rpc::SetMachineSetting>(&runtime_rpc::MachineSettingChange {
            key: "agentHookInjection".into(),
            value: serde_json::json!({ provider.as_str(): "off" }),
        })
        .await;
    }
    let turn = &model::FIRST;
    let request = launch(provider, panel.id.clone());
    let terminal = launch_pi(&mut peer, &request).await;

    if mode == OptOut::OutsideCate {
        let owned = agent_rpc::ActivityEntry {
            background: false,
            context_pending: false,
            context_sent_at: None,
            session: panel.id.clone(),
            terminal,
            provider,
            status: AgentStatus::Idle,
        };
        activity(&mut peer, &owned).await;
        let baseline = peer.call::<agent_rpc::Activity>(&()).await;
        let outside = confined_command(&root, &environment)
            .current_dir(&workspace)
            .arg(Path::new(&environment["CATE_PI_MODULES"]).join(ENTRY))
            .args(["--no-context-files", "--no-mcp", "--print", turn.prompt])
            // Pi would wait for the end of an inherited pipe.
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let response = model.request(turn).await;
        model::reply(response, turn).await;
        let output = outside.wait_with_output().await.unwrap();
        assert!(output.status.success(), "outside Pi failed: {:?}", output);
        assert!(String::from_utf8_lossy(&output.stdout).contains(ANSWER));
        assert_eq!(peer.call::<agent_rpc::Activity>(&()).await, baseline);
        terminal_input(&mut peer, epoch, terminal, 1, "/quit").await;
        wait_for_exit(&mut peer, terminal).await;
    } else {
        let (response, body) = model.capture_request().await;
        assert!(body["messages"].to_string().contains(SKILL));
        let inactive = peer.call::<agent_rpc::Activity>(&()).await;
        assert!(inactive.turn_completions.is_empty());
        assert_eq!(
            inactive.hooks_issues,
            [agent_rpc::AgentHooksNotice {
                terminal: TerminalResource {
                    session: panel.id.clone(),
                    terminal,
                },
                issue: agent_rpc::AgentHooksIssue::Off,
            }]
        );
        model::reply(response, turn).await;
        wait_for_exit(&mut peer, terminal).await;
        verify_printed_answer(&mut peer, terminal).await;
        assert!(
            peer.call::<agent_rpc::Activity>(&())
                .await
                .turn_completions
                .is_empty()
        );
    }
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    println!("pinned Pi opt-out {mode:?}: successful model response without Cate's code");
}

fn use_wrapper_flags(executable: &Path, flags: &str) {
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    let wrapper = WRAPPER.replace("--no-context-files", &format!("{flags} --no-context-files"));
    fs::write(executable, wrapper).unwrap();
    fs::set_permissions(executable, fs::Permissions::from_mode(0o500)).unwrap();
}

async fn launch_pi(peer: &mut Peer, request: &terminal_rpc::AgentLaunchRequest) -> u64 {
    let result = peer.call::<terminal_rpc::LaunchAgent>(request).await;
    let terminal_rpc::LaunchOutcome::Started { terminal } = result.outcome else {
        panic!("could not launch pinned Pi: {result:?}");
    };
    terminal
}

async fn verify_printed_answer(peer: &mut Peer, terminal: u64) {
    let snapshot = peer.call::<terminal_rpc::List>(&()).await;
    let cursor = snapshot
        .terminals
        .into_iter()
        .find(|info| info.cursor.terminal == terminal)
        .expect("expected the exited Pi screen to be retained")
        .cursor;
    let request = terminal_rpc::TerminalSearchRequest {
        search: 1,
        cursor,
        query: ANSWER.into(),
        case_sensitive: true,
        direction: terminal_rpc::TerminalSearchDirection::Next,
        origin: None,
    };
    let found = peer.call::<terminal_rpc::Search>(&request).await;
    assert!(found.matches(&request));
    assert!(
        found.found.is_some(),
        "Pi did not print the exact fixture response"
    );
}
