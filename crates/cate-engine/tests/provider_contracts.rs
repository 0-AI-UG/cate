#![cfg(unix)]

#[path = "provider_contracts/codex_rollout_binding.rs"]
mod codex_rollout_binding;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "provider_contracts/installed_claude.rs"]
mod installed_claude;
#[path = "provider_contracts/installed_codex.rs"]
mod installed_codex;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "provider_contracts/installed_grok.rs"]
mod installed_grok;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "provider_contracts/installed_opencode.rs"]
mod installed_opencode;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "provider_contracts/installed_pi.rs"]
mod installed_pi;
#[path = "provider_contracts/native_live_agent.rs"]
mod native_live_agent;
#[path = "provider_contracts/pre_hook_identity.rs"]
mod pre_hook_identity;
#[path = "provider_contracts/prompt_context_capability.rs"]
mod prompt_context_capability;
#[path = "provider_contracts/responses.rs"]
mod responses;
#[path = "provider_contracts/resume.rs"]
mod resume;
#[path = "provider_contracts/stamp_cursor.rs"]
mod stamp_cursor;

use cate_engine::{AgentLaunchProfile, EngineConfig};
use cate_model::{
    AgentProvider, AgentStatus, Batch, ClientId, DockId, EpochId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    ClientDeclaration, DocumentMutation, DocumentRpcResult, Message, OperationKey, Reply,
    RpcErrorCode, RpcMethod, VersionInfo, agent_rpc, document_rpc, external_api::TerminalResource,
    terminal_rpc, terminal_screen::Size, trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, FrameReader, FrameWriter, NegotiatedConnection, connect_local};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{ReadHalf, WriteHalf},
    net::UnixStream,
    sync::oneshot,
    time::{Instant, sleep, timeout},
};

const PROMPT: &str = "Read 'quoted text'; keep $(printf literal)\non one argument.";
const FIXTURES: &str = include_str!("../../../fixtures/agents/provider-contracts.json");
const EXECUTABLE: &str = include_str!("../../../fixtures/agents/provider-fixture.sh");
const WAIT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    provider: AgentProvider,
    executable: String,
    prompt_prefix: Vec<String>,
    resume_prefix: Vec<String>,
    hook_path: String,
    events: [Event; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    command: Option<String>,
    payload: serde_json::Map<String, Value>,
}

fn contracts() -> Vec<Contract> {
    let contracts: Vec<Contract> = serde_json::from_str(FIXTURES).unwrap();
    assert_eq!(
        contracts.iter().map(|row| row.provider).collect::<Vec<_>>(),
        AgentProvider::ALL
    );
    contracts
}

#[test]
fn provider_fixture_registry_matches_direct_launch_and_resume_declarations() {
    for contract in contracts() {
        let definition = contract.provider.definition();
        assert_eq!(definition.executable, contract.executable);
        let mut resume = contract.resume_prefix;
        resume.push("fixture-session".into());
        assert_eq!(definition.resume_args("fixture-session"), Some(resume));
        assert!(definition.resume_args("--unexpected").is_none());

        let mut prompt = contract.prompt_prefix;
        prompt.push(format!("Complete this coding task:\n\n{PROMPT}"));
        assert_eq!(definition.launch_args(Some(PROMPT)).unwrap(), prompt);
    }
}

#[test]
fn configured_provider_fixtures_launch_in_real_ptys_and_report_scoped_activity() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            timeout(Duration::from_secs(60), provider_matrix())
                .await
                .expect("hermetic provider matrix deadline");
        });
}

async fn provider_matrix() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let workspace = fixture.root().join("p");
    fs::create_dir(&workspace).unwrap();
    let config = EngineConfig::new(&workspace, &fixture.root().join("d")).unwrap();
    let workspace = config.runtime.workspace();
    let bridge = fixture.root().join("Cate's hook bridge");
    let cli = PathBuf::from(std::env::var_os("CATE_TEST_CLI").expect("injected CLI artifact"));
    symlink(cli.canonicalize().unwrap(), &bridge).unwrap();

    let contracts = contracts();
    let profiles = contracts
        .iter()
        .map(|contract| {
            (
                contract.provider,
                profile(fixture.root(), &bridge, contract),
            )
        })
        .collect();

    let mut runtime = config.start_local_terminals().await.unwrap();
    runtime.configure_agent_launches(profiles).unwrap();
    let trust = runtime.trust();
    let epoch = runtime.endpoint().epoch().clone();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut peer = Peer::open(&config).await;

    let mut expected_providers = AgentProvider::ALL;
    expected_providers.sort_unstable();
    assert_eq!(
        peer.call::<terminal_rpc::AgentProviders>(&()).await,
        expected_providers
    );
    create_panels(&mut peer, epoch, &contracts).await;
    let catalog = peer.call::<terminal_rpc::Sessions>(&()).await;
    assert_eq!(catalog.sessions.len(), contracts.len());
    let mut sessions: BTreeMap<_, _> = catalog
        .sessions
        .into_iter()
        .map(|row| (row.id.panel.clone(), row.id))
        .collect();

    let first = &contracts[0];
    let denied = launch(first.provider, sessions[&panel(first.provider)].clone());
    assert_eq!(
        peer.call::<terminal_rpc::LaunchAgent>(&denied)
            .await
            .outcome,
        terminal_rpc::LaunchOutcome::Rejected {
            reason: terminal_rpc::LaunchRejection::Untrusted
        },
    );
    assert!(!workspace.join(&first.hook_path).exists());
    assert!(
        !fixture
            .root()
            .join(first.provider.as_str())
            .join("argv")
            .exists()
    );
    trust
        .change(TrustChange {
            expected: trust.current().cursor,
            trusted: true,
        })
        .await
        .unwrap();

    for contract in contracts {
        let session = sessions.remove(&panel(contract.provider)).unwrap();
        let mut request = launch(contract.provider, session);
        if contract.provider == denied.provider {
            request.terminal.operation += 1;
        }
        if contract.provider == AgentProvider::OpenCode {
            request.prompt = Some("Fix it".into());
            let mut params = serde_json::to_value(&request).unwrap();
            params["provider"] = "/bin/sh".into();
            peer.next += 1;
            peer.write
                .enqueue(&Frame::Control(Message::Request {
                    id: peer.next,
                    method: terminal_rpc::LaunchAgent::SPEC.name.into(),
                    params,
                }))
                .unwrap();
            peer.write.flush().await.unwrap();
            assert!(matches!(peer.reply(peer.next).await,
                Reply::Error(error) if error.code == RpcErrorCode::InvalidRequest));
            assert!(!fixture.root().join("opencode/argv").exists());
        }
        let receipt = peer.call::<terminal_rpc::LaunchAgent>(&request).await;
        let terminal_rpc::LaunchOutcome::Started { terminal } = receipt.outcome else {
            panic!(
                "{} provider launch: {:?}",
                contract.provider.as_str(),
                receipt.outcome
            );
        };
        assert_eq!(
            peer.call::<terminal_rpc::LaunchAgent>(&request).await,
            receipt
        );

        let root = fixture.root().join(contract.provider.as_str());
        wait_file(&root.join("ready")).await;
        let resource = TerminalResource {
            session: request.terminal.session.clone(),
            terminal,
        };
        let transcript =
            (contract.provider == AgentProvider::Codex).then(|| codex_transcript(&root));
        if let Some(transcript) = &transcript {
            assert!(transcript.is_file());
            assert!(matches!(
                peer.call::<agent_rpc::PollConversation>(&agent_rpc::ConversationPoll {
                    terminal: resource.clone(),
                    after: None,
                })
                .await,
                agent_rpc::ConversationUpdate::Snapshot { snapshot, .. } if snapshot.page.is_none()
            ));
        }
        let mut expected = vec![
            workspace.to_str().unwrap().to_owned(),
            root.join("home").to_str().unwrap().to_owned(),
            contract.provider.as_str().to_owned(),
            if contract.provider == AgentProvider::Codex {
                ""
            } else {
                "unset"
            }
            .to_owned(),
        ];
        expected.extend(contract.prompt_prefix.iter().cloned());
        let prompt = request.prompt.as_deref().unwrap();
        expected.push(format!("Complete this coding task:\n\n{prompt}"));
        let argv = fs::read_to_string(root.join("argv")).unwrap();
        let argv: Vec<_> = argv.strip_suffix('\0').unwrap().split('\0').collect();
        assert_eq!(
            argv,
            expected,
            "fixture argv for {}",
            contract.provider.as_str()
        );
        expect_activity(
            &mut peer,
            &request.terminal.session,
            terminal,
            contract.provider,
            AgentStatus::Unknown,
        )
        .await;

        let hook_path = workspace.join(&contract.hook_path);
        let installed = fs::read_to_string(&hook_path).unwrap();
        let command_hook = contract.events[0].command.is_some();
        let settings = if command_hook {
            serde_json::from_str(&installed).unwrap()
        } else {
            assert!(installed.starts_with(&format!(
                "// cate-hook generated by Cate for {}\n",
                contract.provider.as_str()
            )));
            let bridge_json = serde_json::to_string(bridge.to_str().unwrap()).unwrap();
            assert!(installed.contains(&format!("const bridge = {bridge_json};")));
            assert!(installed.contains("spawn(bridge, [\"agent-hook\"]"));
            Value::Null
        };
        assert!(
            !trust
                .configure_agent_hooks(contract.provider, Some(bridge.clone()))
                .await
                .unwrap()
        );
        for (index, (event, status)) in contract
            .events
            .iter()
            .zip([AgentStatus::Idle, AgentStatus::Running, AgentStatus::Idle])
            .enumerate()
        {
            if let Some(pointer) = &event.command {
                let command = settings.pointer(pointer).and_then(Value::as_str).unwrap();
                assert!(command.starts_with(&format!(
                    "CATE_HOOK_PROVIDER={} ",
                    contract.provider.as_str()
                )));
                fs::write(root.join(format!("command-{index}")), command).unwrap();
            }
            let mut payload = event.payload.clone();
            if index == 0
                && let Some(transcript) = &transcript
            {
                payload.insert(
                    "transcript_path".into(),
                    transcript.to_str().unwrap().into(),
                );
            }
            fs::write(
                root.join(format!("payload-{index}")),
                serde_json::to_vec(&payload).unwrap(),
            )
            .unwrap();
            fs::write(root.join(format!("send-{index}")), []).unwrap();
            wait_file(&root.join(format!("accepted-{index}"))).await;
            expect_activity(
                &mut peer,
                &request.terminal.session,
                terminal,
                contract.provider,
                status,
            )
            .await;
        }
        if transcript.is_some() {
            verify_codex_live_conversation(&config, resource, &root).await;
        }
        fs::write(root.join("exit"), []).unwrap();
        expect_activity(
            &mut peer,
            &request.terminal.session,
            terminal,
            contract.provider,
            AgentStatus::Exited,
        )
        .await;
        assert!(
            trust
                .configure_agent_hooks(contract.provider, None)
                .await
                .unwrap()
        );
        if matches!(
            contract.provider,
            AgentProvider::ClaudeCode | AgentProvider::Codex | AgentProvider::Cursor
        ) {
            let remaining: Value = serde_json::from_slice(&fs::read(&hook_path).unwrap()).unwrap();
            assert!(remaining["hooks"].as_object().unwrap().is_empty());
        } else {
            assert!(!hook_path.exists());
        }
    }

    drop(peer);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

fn profile(root: &Path, bridge: &Path, contract: &Contract) -> AgentLaunchProfile {
    let root = root.join(contract.provider.as_str());
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let executable = root.join(&contract.executable);
    fs::write(&executable, EXECUTABLE).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut environment: BTreeMap<_, _> = [
        ("CATE_PROVIDER_FIXTURE", root.as_path()),
        ("CATE_PROVIDER_BRIDGE", bridge),
        ("HOME", home.as_path()),
    ]
    .into_iter()
    .map(|(key, path)| (key.into(), path.to_str().unwrap().to_owned()))
    .collect();
    if contract.provider == AgentProvider::Codex {
        let transcript = codex_transcript(&root);
        fs::create_dir(home.join("sessions")).unwrap();
        environment.insert(
            "CODEX_HOME".into(),
            home.canonicalize().unwrap().to_str().unwrap().to_owned(),
        );
        environment.insert(
            "CATE_PROVIDER_TRANSCRIPT".into(),
            transcript.to_str().unwrap().to_owned(),
        );
    }
    AgentLaunchProfile {
        executable,
        hook_bridge: Some(bridge.to_owned()),
        environment,
    }
}

fn codex_transcript(root: &Path) -> PathBuf {
    root.join("home")
        .canonicalize()
        .unwrap()
        .join("sessions/rollout-provider-fixture-session.jsonl")
}

async fn verify_codex_live_conversation(
    config: &EngineConfig,
    terminal: TerminalResource,
    root: &Path,
) {
    use agent_rpc::{
        Conversation, ConversationPoll, ConversationRequest, ConversationRole, ConversationUpdate,
        PollConversation,
    };

    let mut observer = Peer::open(config).await;
    let mut poll = ConversationPoll {
        terminal: terminal.clone(),
        after: None,
    };
    let ConversationUpdate::Snapshot { revision, snapshot } =
        observer.call::<PollConversation>(&poll).await
    else {
        panic!("initial Codex transcript snapshot unavailable");
    };
    let page = snapshot.page.as_ref().unwrap();
    assert_eq!(page.provider, AgentProvider::Codex);
    assert_eq!(page.provider_session, "fixture-session");
    assert_eq!(page.terminal, terminal);
    assert_eq!(page.state, AgentStatus::Idle);
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].role, ConversationRole::User);
    assert_eq!(page.messages[0].text, "fixture prompt");
    drop(observer);

    let mut observer = Peer::open(config).await;
    poll.after = Some(revision);
    let ConversationUpdate::Snapshot {
        revision,
        snapshot: recovered,
    } = observer.call::<PollConversation>(&poll).await
    else {
        panic!("replacement observer did not receive its own transcript baseline");
    };
    assert!(recovered == snapshot);

    poll.after = Some(revision);
    let pending = observer.send::<PollConversation>(&poll).await;
    fs::write(root.join("append-transcript"), []).unwrap();
    wait_file(&root.join("transcript-line-staged")).await;
    let staged = fs::read(codex_transcript(root)).unwrap();
    assert_eq!(staged.last(), Some(&b'}'));
    let line_start = staged.iter().rposition(|&byte| byte == b'\n').unwrap() + 1;
    let line: Value = serde_json::from_slice(&staged[line_start..]).unwrap();
    assert_eq!(line["payload"]["message"], "fixture reply");

    let mut reader = Peer::open(config).await;
    let page_request = ConversationRequest {
        terminal: terminal.clone(),
        older_than: None,
    };
    let partial = reader.call::<Conversation>(&page_request).await;
    assert!(partial == *page, "unterminated record became visible");
    assert!(
        timeout(
            Duration::from_millis(900),
            observer.receive::<PollConversation>(pending)
        )
        .await
        .is_err(),
        "the live feed published an unterminated record"
    );
    fs::write(root.join("complete-transcript-line"), []).unwrap();
    let ConversationUpdate::Patch {
        after,
        revision: advanced,
        delta,
    } = timeout(WAIT, observer.receive::<PollConversation>(pending))
        .await
        .expect("provider did not publish live transcript data")
    else {
        panic!("provider append did not produce a live transcript patch");
    };
    assert_eq!(after, revision);
    assert_eq!(advanced, revision + 1);
    assert_eq!(delta.terminal, terminal);
    assert_eq!(delta.generation, snapshot.generation);
    assert_eq!(delta.state, AgentStatus::Idle);
    assert_eq!(
        (delta.drop_front, delta.retain, delta.append.len()),
        (0, 1, 1)
    );
    assert_eq!(delta.append[0].role, ConversationRole::Assistant);
    assert_eq!(delta.append[0].text, "fixture reply");

    let complete = reader.call::<Conversation>(&page_request).await;
    assert_eq!(complete.generation, page.generation);
    assert!(complete.messages == [page.messages[0].clone(), delta.append[0].clone()]);
    fs::write(root.join("replay-session-start"), []).unwrap();
    wait_file(&root.join("session-start-replayed")).await;
    let replayed = reader.call::<Conversation>(&page_request).await;
    assert!(
        replayed == complete,
        "replayed SessionStart changed the conversation"
    );
}

fn panel(provider: AgentProvider) -> PanelId {
    PanelId::new(format!("provider-{}", provider.as_str())).unwrap()
}

async fn create_panels(peer: &mut Peer, epoch: EpochId, contracts: &[Contract]) {
    let stack = DockId::new("main").unwrap();
    let operations = contracts
        .iter()
        .enumerate()
        .map(|(index, contract)| Operation::CreatePanel {
            id: panel(contract.provider),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: contract.executable.clone(),
                canvas: None,
                worktree: None,
                fields: BTreeMap::new(),
            },
            target: if index == 0 {
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                }
            } else {
                PlacementTarget::Tab {
                    stack: stack.clone(),
                    index,
                }
            },
        })
        .collect();
    let applied = peer
        .call::<document_rpc::Apply>(&DocumentMutation {
            epoch,
            base_sequence: 0,
            key: OperationKey {
                client: ClientId::new("provider-contracts").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations,
                discard: Default::default(),
            },
        })
        .await;
    assert!(
        matches!(applied, DocumentRpcResult::Value(_)),
        "{applied:?}"
    );
}

fn launch(
    provider: AgentProvider,
    session: terminal_rpc::SessionId,
) -> terminal_rpc::AgentLaunchRequest {
    terminal_rpc::AgentLaunchRequest {
        provider,
        setup: None,
        prompt: Some(PROMPT.into()),
        terminal: terminal_rpc::ShellLaunchRequest {
            session,
            operation: 1,
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 0,
            palette: terminal_rpc::LaunchPalette {
                ansi: [[10, 20, 30]; 16],
                foreground: [40, 50, 60],
                background: [1, 2, 3],
                cursor: [70, 80, 90],
            },
        },
    }
}

async fn wait_file(path: &Path) {
    timeout(WAIT, async {
        while !path.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing fixture marker {}", path.display()));
}

async fn expect_activity(
    peer: &mut Peer,
    session: &terminal_rpc::SessionId,
    terminal: u64,
    provider: AgentProvider,
    status: AgentStatus,
) {
    let expected = agent_rpc::ActivityEntry {
        session: session.clone(),
        terminal,
        provider,
        status,
    };
    timeout(WAIT, async {
        loop {
            let state = peer.call::<agent_rpc::Activity>(&()).await;
            if state.entries.contains(&expected) {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} did not report {status:?}", provider.as_str()));
}

struct Peer {
    read: FrameReader<ReadHalf<UnixStream>>,
    write: FrameWriter<WriteHalf<UnixStream>>,
    next: u64,
}

impl Peer {
    async fn open(config: &EngineConfig) -> Self {
        let stream = connect_local(&config.runtime.socket()).await.unwrap();
        let connection = NegotiatedConnection::connect_client(
            stream,
            VersionInfo::default(),
            ClientDeclaration {
                public_key: vec![96],
                name: "provider-contracts".into(),
                features: Vec::new(),
            },
            Instant::now() + WAIT,
        )
        .await
        .unwrap();
        let (read, write) = connection.into_parts();
        Self {
            read,
            write,
            next: 0,
        }
    }

    /// A successful call. The runtime answers ResourceExhausted before it
    /// runs a request while hook, reaper or other connections' work holds a
    /// worker; like its clients, the call retries that until the deadline.
    async fn call<M: RpcMethod>(&mut self, params: &M::Params) -> M::Output {
        let busy_until = Instant::now() + WAIT;
        loop {
            let id = self.send::<M>(params).await;
            match self.reply(id).await {
                Reply::Error(error)
                    if error.code == RpcErrorCode::ResourceExhausted
                        && Instant::now() < busy_until =>
                {
                    sleep(Duration::from_millis(10)).await;
                }
                Reply::Ok(value) => {
                    return M::decode_output(value).expect("typed provider contract reply");
                }
                reply => panic!("provider contract RPC rejected: {reply:?}"),
            }
        }
    }

    async fn reply(&mut self, expected: u64) -> Reply {
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.read.next_frame().await.unwrap()
        else {
            panic!("missing provider contract RPC reply");
        };
        assert_eq!(id, expected);
        reply
    }

    async fn send<M: RpcMethod>(&mut self, params: &M::Params) -> u64 {
        self.next += 1;
        self.write
            .enqueue(&Frame::Control(M::request(self.next, params).unwrap()))
            .unwrap();
        self.write.flush().await.unwrap();
        self.next
    }

    async fn receive<M: RpcMethod>(&mut self, expected: u64) -> M::Output {
        let Some(Frame::Control(Message::Response { id, reply })) =
            self.read.next_frame().await.unwrap()
        else {
            panic!("missing provider contract RPC reply");
        };
        assert_eq!(id, expected);
        let Reply::Ok(value) = reply else {
            panic!("provider contract RPC rejected: {reply:?}");
        };
        M::decode_output(value).expect("typed provider contract reply")
    }
}
