use super::*;
use serde_json::json;

const AUDIT_EXTENSION: &str = r#"
import { appendFileSync } from "node:fs";
import { join } from "node:path";

export default function (pi) {
    for (const kind of ["session_before_compact", "session_compact", "session_compact_failed"]) {
        pi.on(kind, (event, ctx) => {
            appendFileSync(join(ctx.cwd, "pi-compaction-audit"), kind + " " + event.reason + "\n");
        });
    }
}
"#;

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_keeps_manual_compaction_busy_and_recovers_after_success_and_failure() {
    for succeeds in [true, false] {
        timeout(Duration::from_secs(40), verify_manual_compaction(succeeds))
            .await
            .expect("pinned Pi manual compaction deadline");
    }
}

async fn verify_manual_compaction(succeeds: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let extensions = workspace.join(".pi/extensions");
    fs::create_dir_all(&extensions).unwrap();
    fs::write(extensions.join("native-compact-audit.ts"), AUDIT_EXTENSION).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let model = model::ModelFixture::bind().await;
    let provider = AgentProvider::Pi;
    let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
    let mut settings = model::ModelFixture::settings();
    settings["compaction"] = json!({"enabled": false, "keepRecentTokens": 0});
    let pi = root.join("home/pi");
    fs::write(pi.join("settings.json"), settings.to_string()).unwrap();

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
    let history = format!("CATE_HISTORY {}", "history ".repeat(300));
    let mut request = launch(provider, panel.id.clone());
    request.prompt = Some(history.clone());
    let outcome = peer
        .call::<terminal_rpc::LaunchAgent>(&request)
        .await
        .outcome;
    let terminal_rpc::LaunchOutcome::Started { terminal } = outcome else {
        panic!("could not launch Pi compaction fixture: {outcome:?}");
    };
    let target = TerminalResource {
        session: panel.id.clone(),
        terminal,
    };
    let idle = agent_rpc::ActivityEntry {
        background: false,
        context_pending: false,
        context_sent_at: None,
        session: target.session.clone(),
        terminal,
        provider,
        status: AgentStatus::Idle,
    };
    let running = agent_rpc::ActivityEntry {
        background: false,
        status: AgentStatus::Running,
        ..idle.clone()
    };
    let (response, body) = model.capture_request().await;
    assert!(body["messages"].to_string().contains(history.trim_end()));
    activity(&mut peer, &running).await;
    model::reply(response, &model::FIRST).await;
    activity(&mut peer, &idle).await;
    assert_completion(&mut peer, &target, 1).await;
    let session = peer
        .call::<agent_rpc::Conversation>(&agent_rpc::ConversationRequest {
            terminal: target.clone(),
            older_than: None,
        })
        .await
        .provider_session;
    assert!(!session.is_empty());

    let audit = workspace.join("pi-compaction-audit");
    terminal_input(&mut peer, epoch.clone(), terminal, 1, "/compact").await;
    let (response, body) = model.capture_request().await;
    assert!(body["messages"].to_string().contains("CATE_HISTORY"));
    activity(&mut peer, &running).await;
    assert!(
        peer.call::<agent_rpc::Activity>(&())
            .await
            .turn_completions
            .is_empty()
    );
    assert_eq!(
        fs::read_to_string(&audit).unwrap(),
        "session_before_compact manual\n"
    );
    let settled = if succeeds {
        model::reply(response, &model::RESUMED).await;
        "session_compact"
    } else {
        reject_summary(response).await;
        "session_compact_failed"
    };
    timeout(Duration::from_secs(8), async {
        while !peer
            .call::<agent_rpc::Activity>(&())
            .await
            .entries
            .contains(&idle)
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Pi manual compaction success={succeeds} did not return to idle: native audit {:?}",
            fs::read_to_string(&audit)
        );
    });
    assert!(
        peer.call::<agent_rpc::Activity>(&())
            .await
            .turn_completions
            .is_empty()
    );
    assert_eq!(
        fs::read_to_string(audit).unwrap(),
        format!("session_before_compact manual\n{settled} manual\n")
    );
    let transcript = fs::read_to_string(pi_transcript(&pi, &session)).unwrap();
    assert_eq!(
        transcript
            .lines()
            .any(|line| serde_json::from_str::<Value>(line).unwrap()["type"] == "compaction"),
        succeeds
    );

    let follow_up = "CATE_AFTER_COMPACTION";
    terminal_input(&mut peer, epoch.clone(), terminal, 2, follow_up).await;
    let (response, body) = model.capture_request().await;
    assert!(body["messages"].to_string().contains(follow_up));
    activity(&mut peer, &running).await;
    model::reply(response, &model::FIRST).await;
    activity(&mut peer, &idle).await;
    assert_completion(&mut peer, &target, 2).await;
    terminal_input(&mut peer, epoch, terminal, 3, "/quit").await;
    wait_for_exit(&mut peer, terminal).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    println!(
        "pinned Pi manual compaction success={succeeds}: busy through compaction, exact native terminal event, next authenticated turn accepted"
    );
}

async fn reject_summary(mut stream: tokio::net::TcpStream) {
    let body = r#"{"error":{"type":"invalid_request_error","message":"Cate fixture deliberately failed the summary"}}"#;
    stream
        .write_all(format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).as_bytes())
        .await
        .unwrap();
    stream.shutdown().await.unwrap();
}

async fn assert_completion(peer: &mut Peer, target: &TerminalResource, sequence: u64) {
    assert_eq!(
        peer.call::<agent_rpc::Activity>(&()).await.turn_completions,
        [agent_rpc::AgentTurnCompletion {
            terminal: target.clone(),
            sequence
        }]
    );
}
