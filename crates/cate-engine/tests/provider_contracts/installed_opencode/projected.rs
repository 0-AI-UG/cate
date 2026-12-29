use super::{
    ANSWER, MODEL, PROFILE, PROMPT, Peer, answer_model, launch_profile, prompts,
    read_model_request, reply, retry_terminal, verify_transcript, verify_usage, wait_for_activity,
};
use crate::{contracts, create_panels, launch};
use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::{AgentProvider, AgentStatus};
use cate_protocol::{
    Reply,
    agent_rpc::{self, ConversationRole},
    external_api::TerminalResource,
    terminal_rpc,
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use reqwest::Client;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    net::{Ipv4Addr, SocketAddr, TcpListener as PortReservation},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{sleep, timeout},
};

const USERNAME: &str = "cate";
const PASSWORD: &str = "fixture-server-password";
const PROVIDER: &str = "cate-fixture";
const WRAPPER: &str = r#"#!/bin/sh
set -eu
test "$#" -eq 0
terminal=$(/usr/bin/tty)
case "$terminal" in /dev/ttys[0-9]*) ;; *) exit 69 ;; esac
exec /usr/bin/sandbox-exec \
  -D "run=$CATE_OPENCODE_RUN" -D "binary=$CATE_OPENCODE_BINARY" \
  -D "bridge=$CATE_OPENCODE_BRIDGE" -D "endpoint=$CATE_OPENCODE_ENDPOINT" \
  -D "listener=localhost:$CATE_OPENCODE_PORT" \
  -D "socket=$CATE_SOCKET" -D "tty=$terminal" -f "$CATE_OPENCODE_RUN/opencode.sb" \
  "$CATE_OPENCODE_BINARY" serve --hostname 127.0.0.1 --port "$CATE_OPENCODE_PORT"
"#;

async fn projected_profile(
    root: &Path,
    workspace: &Path,
    model: &TcpListener,
    port: u16,
) -> AgentLaunchProfile {
    let mut profile = launch_profile(root, model, false).await;
    let wrapper = root.join("projected");
    fs::create_dir(&wrapper).unwrap();
    profile.executable = wrapper.join("opencode");
    fs::write(&profile.executable, WRAPPER).unwrap();
    fs::set_permissions(&profile.executable, fs::Permissions::from_mode(0o500)).unwrap();
    fs::write(
        root.join("opencode.sb"),
        format!(
            "{PROFILE}\n(allow network-bind network-inbound (local ip (param \"listener\")))\n\
             (allow network-outbound (remote tcp (param \"listener\")))\n"
        ),
    )
    .unwrap();

    let settings = PathBuf::from(&profile.environment["OPENCODE_CONFIG"]);
    let hook = workspace.join(".opencode/plugin/cate-hook.js");
    let config = json!({"plugin": [format!("file://{}", hook.display())]});
    fs::write(settings, config.to_string()).unwrap();
    let models = root.join("models.json");
    fs::write(
        &models,
        json!({
            (PROVIDER): {
                "id": PROVIDER, "name": "Cate fixture", "env": [],
                "npm": "@ai-sdk/openai-compatible",
                "api": format!("http://{}/v1", model.local_addr().unwrap()),
                "models": {(MODEL): {
                    "id": MODEL, "name": "Fixture model", "release_date": "2026-01-01",
                    "attachment": false, "reasoning": false, "temperature": false,
                    "tool_call": false, "limit": {"context": 32768, "output": 1024}
                }}
            }
        })
        .to_string(),
    )
    .unwrap();
    profile.environment.extend([
        ("CATE_OPENCODE_PORT".into(), port.to_string()),
        (
            "OPENCODE_MODELS_PATH".into(),
            models.to_str().unwrap().into(),
        ),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "1".into()),
        ("OPENCODE_DISABLE_EMBEDDED_WEB_UI".into(), "1".into()),
        ("OPENCODE_SERVER_USERNAME".into(), USERNAME.into()),
        ("OPENCODE_SERVER_PASSWORD".into(), PASSWORD.into()),
    ]);
    profile
}

#[tokio::test]
#[ignore = "requires the pinned OpenCode release and native V2 server on arm64 macOS"]
async fn installed_opencode_exposes_live_usage_from_projected_session() {
    timeout(Duration::from_secs(40), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = run.root().canonicalize().unwrap();
        let workspace = root.join("p");
        fs::create_dir(&workspace).unwrap();
        let config = EngineConfig::new(&workspace, &root.join("d")).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let reservation = PortReservation::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = reservation.local_addr().unwrap();
        let profile = projected_profile(&root, &workspace, &listener, address.port()).await;
        let database = PathBuf::from(&profile.environment["OPENCODE_DB"]);
        let provider = AgentProvider::OpenCode;
        let mut runtime = config.start_local_terminals().await.unwrap();
        runtime
            .configure_agent_launches(BTreeMap::from([(provider, profile)]))
            .unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange { expected: trust.current().cursor, trusted: true })
            .await
            .unwrap();
        let epoch = runtime.endpoint().epoch().clone();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { let _ = stopped.await; }));
        let mut peer = Peer::open(&config).await;
        let only_opencode: Vec<_> = contracts().into_iter().filter(|row| row.provider == provider).collect();
        create_panels(&mut peer, epoch, &only_opencode).await;
        let sessions =
            retry_terminal::<terminal_rpc::Sessions>(&mut peer, &(), "reading projected terminals").await;
        let [owned] = sessions.sessions.as_slice() else {
            panic!("expected one OpenCode launch terminal");
        };
        let mut request = launch(provider, owned.id.clone());
        request.prompt = None;
        drop(reservation);
        let launch = retry_terminal::<terminal_rpc::LaunchAgent>(
            &mut peer, &request, "starting the projected provider server",
        ).await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = launch.outcome else {
            panic!("OpenCode projected server launch failed: {launch:?}");
        };
        let resource = TerminalResource { session: owned.id.clone(), terminal };

        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        wait_for_api(&client, address, &mut peer, terminal).await;
        // The pinned provider initializes project plugins on its instance
        // routes. Listing this fresh checkout loads the generated bridge
        // before the V2 create event without creating a conventional session.
        let sessions = client
            .get(format!("http://{address}/session"))
            .header("x-opencode-directory", workspace.to_str().unwrap())
            .basic_auth(USERNAME, Some(PASSWORD))
            .send()
            .await
            .unwrap();
        assert_eq!(decode_response(sessions).await, json!([]));
        let created = send(
            &client, address, "/api/session",
            json!({
                "location": {"directory": workspace},
                "model": {"id": MODEL, "providerID": PROVIDER},
                "agent": "build",
            }),
        ).await;
        let session = created["data"]["id"].as_str().unwrap();
        assert!(session.strip_prefix("ses_").is_some_and(|id| {
            !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }));
        let idle = agent_rpc::ActivityEntry { background: false,  context_pending: false, context_sent_at: None,
            session: resource.session.clone(), terminal, provider, status: AgentStatus::Idle,
        };
        wait_for_activity(&mut peer, &idle).await;
        // It counts as idle once it is up, before it reports this session.
        timeout(Duration::from_secs(5), async {
            let request = agent_rpc::ConversationRequest {
                terminal: resource.clone(),
                older_than: None,
            };
            while !matches!(
                reply::<agent_rpc::Conversation>(&mut peer, &request).await,
                Reply::Ok(_)
            ) {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("OpenCode did not report its session");
        let (admitted, generation) = verify_transcript(&mut peer, &resource, &[]).await;
        assert_eq!(admitted, session);
        let initial = peer.call::<agent_rpc::LiveUsage>(&resource).await;
        assert_eq!(initial.generation, generation);
        assert!(initial.models.is_empty());

        let prompt = send(
            &client, address, &format!("/api/session/{session}/prompt"),
            json!({"prompt": {"text": PROMPT}}),
        ).await;
        assert_eq!(prompt["data"]["sessionID"], session);
        assert_eq!(prompt["data"]["prompt"]["text"], PROMPT);
        let model = read_model_request(&listener, &[("user", PROMPT)], false).await;
        wait_for_activity(&mut peer, &agent_rpc::ActivityEntry {
            background: false,
            status: AgentStatus::Running,
            ..idle.clone()
        }).await;
        answer_model(model, ANSWER).await;
        wait_for_activity(&mut peer, &idle).await;
        let (observed, after) = verify_transcript(
            &mut peer,
            &resource,
            &[(ConversationRole::User, PROMPT), (ConversationRole::Assistant, ANSWER)],
        ).await;
        assert_eq!((observed.as_str(), after), (session, generation));
        let queue = prompts(&mut peer, &resource).await;
        assert!(queue.prompts.is_empty() && queue.text_files);
        verify_usage(&mut peer, &resource, generation).await;
        verify_projected_rows(&database, session);
        let screen = retry_terminal::<terminal_rpc::List>(
            &mut peer, &(), "checking the projected server terminal",
        ).await;
        assert!(screen.terminals.iter().any(|row| {
            row.cursor.terminal == terminal && row.exit.is_none()
        }));
        drop(peer);
        drop(trust);
        stop.send(()).unwrap();
        serving.await.unwrap().unwrap();
        assert!(TcpStream::connect(address).await.is_err());
        println!("Pinned OpenCode V2 reported coordinator-backed Running and Idle from its owned terminal, returned matching projected live and historical tokens, and reaped its server.");
    }).await.expect("installed OpenCode projected usage fixture deadline");
}

async fn wait_for_api(client: &Client, address: SocketAddr, peer: &mut Peer, terminal: u64) {
    let mut last_transport = None;
    let ready = timeout(Duration::from_secs(8), async {
        loop {
            let response = client
                .get(format!("http://{address}/global/health"))
                .basic_auth(USERNAME, Some(PASSWORD))
                .send()
                .await;
            match response {
                Ok(result) => {
                    assert!(result.status().is_success());
                    break;
                }
                Err(error) if error.is_request() || error.is_timeout() => {
                    let catalog = retry_terminal::<terminal_rpc::List>(
                        peer,
                        &(),
                        "checking the projected server during startup",
                    )
                    .await;
                    let exit = catalog
                        .terminals
                        .iter()
                        .find(|row| row.cursor.terminal == terminal)
                        .and_then(|row| row.exit.as_ref());
                    assert!(
                        exit.is_none(),
                        "OpenCode projected server exited: {exit:?}; {error:?}"
                    );
                    last_transport = Some(error);
                    sleep(Duration::from_millis(20)).await;
                }
                Err(error) => panic!("OpenCode projected server health failed: {error:?}"),
            }
        }
    })
    .await;
    assert!(
        ready.is_ok(),
        "OpenCode projected server did not become healthy: {last_transport:?}"
    );
}

async fn send(client: &Client, address: SocketAddr, path: &str, body: Value) -> Value {
    let response = client
        .post(format!("http://{address}{path}"))
        .basic_auth(USERNAME, Some(PASSWORD))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    decode_response(response).await
}

async fn decode_response(response: reqwest::Response) -> Value {
    let mut response = response.error_for_status().unwrap();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        assert!(body.len() + chunk.len() < 128 * 1024);
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).unwrap()
}

fn verify_projected_rows(database: &Path, session: &str) {
    let reader = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let conventional: i64 = reader
        .query_row(
            "SELECT count(*) FROM message WHERE session_id = ?1",
            [session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(conventional, 0);
    let data: String = reader
        .query_one(
            "SELECT data FROM session_message WHERE session_id = ?1 AND type = 'assistant'",
            [session],
            |row| row.get(0),
        )
        .unwrap();
    let data: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["tokens"]["input"], 12);
    assert_eq!(data["tokens"]["output"], 4);
}
