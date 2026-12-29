use super::*;
use serde_json::json;
use tokio::net::TcpStream;

const AUDIT_EXTENSION: &str = r#"
import { appendFileSync } from "node:fs";
import { join } from "node:path";

export default function (pi) {
    for (const kind of ["agent_end", "agent_settled"]) {
        pi.on(kind, (_event, ctx) => {
            appendFileSync(join(ctx.cwd, "pi-retry-audit"), kind + "\n");
        });
    }
}
"#;

#[tokio::test]
#[ignore = "requires the pinned Pi and Node install on arm64 macOS"]
async fn installed_pi_keeps_one_busy_turn_across_recovered_and_exhausted_retries() {
    for recovers in [true, false] {
        timeout(Duration::from_secs(40), verify_retry(recovers))
            .await
            .expect("pinned Pi retry deadline");
    }
}

async fn unavailable(mut stream: TcpStream) {
    let body = r#"{"error":{"message":"Service unavailable","type":"server_error"}}"#;
    stream
        .write_all(format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).as_bytes())
        .await
        .unwrap();
    stream.shutdown().await.unwrap();
}

async fn verify_retry(recovers: bool) {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let root = fixture.root().canonicalize().unwrap();
    let workspace = root.join("p");
    let extensions = workspace.join(".pi/extensions");
    fs::create_dir_all(&extensions).unwrap();
    fs::write(extensions.join("native-retry-audit.ts"), AUDIT_EXTENSION).unwrap();
    let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
    let model = model::ModelFixture::bind().await;
    let provider = AgentProvider::Pi;
    let profile = prepare_profile(&root, &workspace, &config.runtime.socket(), &model).await;
    let mut settings = model::ModelFixture::settings();
    settings["retry"] = json!({
        "enabled": true, "maxRetries": 1, "baseDelayMs": 250, "provider": {"maxRetries": 0}
    });
    fs::write(root.join("home/pi/settings.json"), settings.to_string()).unwrap();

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
    let [owned] = catalog.sessions.as_slice() else {
        panic!("expected only the fixture Pi terminal");
    };
    let mut launch = launch(provider, owned.id.clone());
    launch.prompt = None;
    let terminal_rpc::LaunchOutcome::Started { terminal } = peer
        .call::<terminal_rpc::LaunchAgent>(&launch)
        .await
        .outcome
    else {
        panic!("could not launch pinned Pi");
    };
    let target = TerminalResource {
        session: owned.id.clone(),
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
    activity(&mut peer, &idle).await;

    let turn = &model::FIRST;
    let first = begin_model_turn(&mut peer, &epoch, &idle, &model, turn).await;
    unavailable(first).await;
    let audit = workspace.join("pi-retry-audit");
    timeout(Duration::from_secs(6), async {
        while !fs::read_to_string(&audit).is_ok_and(|text| text == "agent_end\n") {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Pi never reached the first low-level agent_end");
    let retry = model.request(turn).await;
    let pending = peer.call::<agent_rpc::Activity>(&()).await;
    assert_eq!(pending.entries, [running]);
    assert!(
        pending.turn_completions.is_empty(),
        "first native agent_end must not settle Cate's turn"
    );
    if recovers {
        model::reply(retry, turn).await;
    } else {
        unavailable(retry).await;
    }
    activity(&mut peer, &idle).await;
    let settled = peer.call::<agent_rpc::Activity>(&()).await;
    assert_eq!(
        settled.turn_completions,
        [agent_rpc::AgentTurnCompletion {
            terminal: target,
            sequence: 1
        }]
    );
    assert_eq!(
        fs::read_to_string(audit).unwrap(),
        "agent_end\nagent_end\nagent_settled\n"
    );
    model.expect_no_request().await;
    if recovers {
        verify_transcript(&mut peer, &idle, turn).await;
    }
    terminal_input(&mut peer, epoch, terminal, 2, "/quit").await;
    wait_for_exit(&mut peer, terminal).await;
    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    println!(
        "pinned Pi recovers={recovers}: two native agent_end events, one continuous busy interval, one authenticated settlement"
    );
}
