#![cfg(unix)]

use cate_client::{
    DocumentConnectionState, ReconnectState, TrustState, WorkspaceSettings, WorkspaceSettingsUpdate,
};
use cate_desktop::{LocalDocumentSession, LocalReconnectSession};
use cate_engine::{
    EngineConfig, TerminalOptions, TerminalPalette, TerminalSessionError, TerminalSessions,
    TrustedProcessSpec,
};
use cate_foundation::NativePtySize;
use cate_model::{
    Batch, ClientId, DockId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
    settings::SettingsTable,
};
use cate_protocol::{
    CallerToken, ClientDeclaration, Message, Reply, RpcError, RpcErrorCode, RpcMethod, VersionInfo,
    external_api as api,
    runtime_rpc::{WorkspaceSettingChange, WorkspaceSettingsCursor, WorkspaceSettingsFeed},
    terminal_rpc::{SessionId, SessionState},
    trust_rpc::TrustChange,
};
use cate_test_support::TestRun;
use cate_transport::{Frame, NegotiatedConnection, connect_local};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(8);
const CONTROL: &str = "cliControlEnabled";
const CLI_ENABLED: &str = "cliEnabled";

struct SharedSettings {
    fixture: TestRun,
    a: LocalReconnectSession,
    b: LocalReconnectSession,
    terminals: TerminalSessions,
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
}

impl SharedSettings {
    async fn start() -> Self {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("project");
        fs::create_dir(&root).unwrap();
        let config = EngineConfig::new(&root, &fixture.root().join("d")).unwrap();
        let runtime = config.start_local_terminals().await.unwrap();
        let terminals = runtime.terminal_sessions().unwrap();
        let trust = runtime.trust();
        trust
            .change(TrustChange {
                expected: trust.current().cursor,
                trusted: true,
            })
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let server = tokio::spawn(async move {
            runtime
                .serve(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let a = connect(&config, "settings-a", 101).await;
        let b = connect(&config, "settings-b", 102).await;
        Self {
            fixture,
            a,
            b,
            terminals,
            stop,
            server,
        }
    }

    async fn finish(self) {
        drop(self.a);
        drop(self.b);
        self.stop.send(()).unwrap();
        timeout(WAIT, self.server).await.unwrap().unwrap();
    }
}

async fn connect(config: &EngineConfig, name: &str, key: u8) -> LocalReconnectSession {
    let mut client = LocalReconnectSession::new(
        LocalDocumentSession::new(ClientId::new(name).unwrap()),
        config.runtime.socket(),
        ClientDeclaration {
            public_key: vec![key],
            name: name.into(),
            features: vec![],
        },
    );
    client.enable_trust().unwrap();
    ready(&mut client).await;
    client
}

async fn ready(client: &mut LocalReconnectSession) {
    timeout(WAIT, async {
        while client.session().core().state() != DocumentConnectionState::Live
            || !client.session().workspace_ready()
            || client.session().trust().unwrap().state() != TrustState::Trusted
        {
            client.step().await.unwrap();
        }
    })
    .await
    .expect("desktop controller must reach the trusted live runtime");
}

async fn settings_reply(
    client: &mut LocalReconnectSession,
    observation: bool,
) -> Result<WorkspaceSettingsFeed, RpcError> {
    let (result, observed) = timeout(WAIT, async {
        loop {
            if let Some(reply) = client.take_workspace_settings_reply() {
                break reply;
            }
            client.step().await.unwrap();
        }
    })
    .await
    .expect("expected settings response from the live runtime");
    assert_eq!(observed, observation);
    result
}

async fn snapshot(
    client: &mut LocalReconnectSession,
    cursor: Option<WorkspaceSettingsCursor>,
) -> WorkspaceSettingsFeed {
    assert!(client.observe_workspace_settings(cursor));
    settings_reply(client, true).await.unwrap()
}

async fn set(
    client: &mut LocalReconnectSession,
    key: &str,
    value: Value,
) -> Result<WorkspaceSettingsFeed, RpcError> {
    assert!(client.set_workspace_setting(&WorkspaceSettingChange {
        key: key.into(),
        value
    }));
    settings_reply(client, false).await
}

fn confirmed_value(feed: &WorkspaceSettingsFeed, key: &str) -> Value {
    let WorkspaceSettingsFeed::Snapshot { values, .. } = feed else {
        panic!("expected a settings snapshot");
    };
    values[key].clone()
}

#[tokio::test]
async fn the_same_settings_mirror_follows_peer_changes_after_a_real_attachment_reconnect() {
    let mut pair = SharedSettings::start().await;
    let mut mirror = WorkspaceSettings::new(SettingsTable::workspace_service());
    let initial = snapshot(&mut pair.a, None).await;
    let control = confirmed_value(&initial, CONTROL).as_bool().unwrap();
    mirror.apply(initial);
    let before = mirror.cursor().unwrap();
    assert_eq!(mirror.get(CONTROL), Some(json!(control)));

    pair.a.stop();
    assert_eq!(
        pair.a.session().core().state(),
        DocumentConnectionState::Disconnected
    );
    assert_eq!(pair.a.state(), ReconnectState::Stopped);
    let offline = set(&mut pair.b, CONTROL, json!(!control)).await.unwrap();
    assert_eq!(offline.cursor().revision, before.revision + 1);
    assert_eq!(mirror.get(CONTROL), Some(json!(control)));

    pair.a.retry().unwrap();
    ready(&mut pair.a).await;
    let resumed = snapshot(&mut pair.a, mirror.cursor()).await;
    assert_eq!(resumed.cursor(), offline.cursor());
    assert_eq!(resumed.cursor().epoch, before.epoch);
    assert_eq!(mirror.apply(resumed), WorkspaceSettingsUpdate::Changed);
    assert_eq!(mirror.get(CONTROL), Some(json!(!control)));

    assert!(pair.a.observe_workspace_settings(mirror.cursor()));
    let restored = set(&mut pair.b, CONTROL, json!(control)).await.unwrap();
    let pushed = settings_reply(&mut pair.a, true).await.unwrap();
    assert_eq!(pushed, restored);
    assert_eq!(mirror.apply(pushed), WorkspaceSettingsUpdate::Changed);
    assert_eq!(mirror.get(CONTROL), Some(json!(control)));
    pair.finish().await;
}

#[tokio::test]
async fn a_cancelled_settings_observation_cannot_deliver_after_its_owner_leaves() {
    let mut pair = SharedSettings::start().await;
    let initial = snapshot(&mut pair.a, None).await;
    let cursor = initial.cursor();
    let before = confirmed_value(&initial, CONTROL).as_bool().unwrap();

    // Drop an unsent local observation, then let a fresh long poll reach the
    // live owner and cancel that request before any settings change.
    assert!(pair.a.observe_workspace_settings(Some(cursor.clone())));
    pair.a.cancel_workspace_settings_observation();
    assert!(pair.a.observe_workspace_settings(Some(cursor.clone())));
    let pending = timeout(
        Duration::from_millis(100),
        settings_reply(&mut pair.a, true),
    )
    .await;
    assert!(pending.is_err());
    pair.a.cancel_workspace_settings_observation();
    let _ = pair.a.runtime_lifetime_policy().await.unwrap();
    assert!(pair.a.take_workspace_settings_reply().is_none());

    let written = set(&mut pair.b, CONTROL, json!(!before)).await.unwrap();
    assert_eq!(written.cursor().revision, cursor.revision + 1);
    let _ = pair.a.runtime_lifetime_policy().await.unwrap();
    assert!(pair.a.take_workspace_settings_reply().is_none());
    assert_eq!(snapshot(&mut pair.a, Some(cursor)).await, written);
    assert!(pair.a.take_workspace_settings_reply().is_none());
    pair.finish().await;
}

#[tokio::test]
async fn a_peer_setting_patch_is_pushed_and_both_clients_reject_invalid_updates() {
    let mut pair = SharedSettings::start().await;
    let initial = snapshot(&mut pair.a, None).await;
    assert_eq!(confirmed_value(&initial, CONTROL), json!(true));
    assert!(pair.a.observe_workspace_settings(Some(initial.cursor())));
    let (pushed, authored) = tokio::join!(settings_reply(&mut pair.a, true), async {
        sleep(Duration::from_millis(30)).await;
        set(&mut pair.b, CONTROL, json!(false)).await
    });
    let pushed = pushed.unwrap();
    let authored = authored.unwrap();
    assert_eq!(authored, pushed);
    assert_eq!(pushed.cursor().revision, initial.cursor().revision + 1);
    assert!(
        matches!(&pushed, WorkspaceSettingsFeed::Change { patch, .. } if patch[CONTROL] == json!(false))
    );
    assert_eq!(
        set(&mut pair.b, CONTROL, json!("yes"))
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidRequest
    );
    assert_eq!(
        set(&mut pair.a, "noSuchSetting", json!(true))
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidRequest
    );
    let after_a = snapshot(&mut pair.a, None).await;
    assert_eq!(after_a, snapshot(&mut pair.b, None).await);
    assert_eq!(after_a.cursor(), pushed.cursor());
    assert_eq!(confirmed_value(&after_a, CONTROL), json!(false));
    pair.finish().await;
}

#[tokio::test]
async fn competing_writes_to_the_same_runtime_setting_converge_at_one_revision() {
    let mut pair = SharedSettings::start().await;
    let revision_before = snapshot(&mut pair.a, None).await.cursor();
    let mut previous = revision_before.revision;
    for round in 0..10 {
        let a_value = round % 2 == 0;
        let first = set(&mut pair.a, CONTROL, json!(a_value));
        let second = async {
            sleep(Duration::from_millis((round % 3) * 4)).await;
            set(&mut pair.b, CONTROL, json!(!a_value)).await
        };
        let (a, b) = tokio::join!(first, second);
        let success_a = a.unwrap();
        let success_b = b.unwrap();
        assert_eq!(success_a.cursor().epoch, success_b.cursor().epoch);
        let committed = snapshot(&mut pair.a, None).await;
        assert_eq!(committed, snapshot(&mut pair.b, None).await);
        let revision = committed.cursor().revision;
        assert_eq!(
            revision,
            success_a.cursor().revision.max(success_b.cursor().revision)
        );
        assert!((previous + 1..=previous + 2).contains(&revision));
        for receipt in [success_a, success_b] {
            if receipt.cursor().revision == revision
                && let WorkspaceSettingsFeed::Change { patch, .. } = &receipt
                && let Some(value) = patch.get(CONTROL)
            {
                assert_eq!(&confirmed_value(&committed, CONTROL), value);
            }
        }
        previous = revision;
    }
    assert!(previous >= revision_before.revision + 10);
    pair.finish().await;
}

async fn observe_document(client: &mut LocalReconnectSession, sequence: u64) {
    timeout(WAIT, async {
        while client
            .session()
            .core()
            .projection()
            .unwrap()
            .confirmed()
            .sequence
            < sequence
        {
            client.step().await.unwrap();
            assert!(client.session().core().issue().is_none());
        }
    })
    .await
    .expect("expected shared terminal panel publication");
}

async fn start_caller_fixture(
    terminals: &TerminalSessions,
    id: &SessionId,
    directory: &Path,
) -> u64 {
    let executable = std::env::current_exe().unwrap();
    let spec = || TrustedProcessSpec {
        program: executable.clone(),
        args: ["--ignored", "--exact", "settings_caller_fixture_process"]
            .into_iter()
            .map(Into::into)
            .collect(),
        environment: [
            (
                "CATE_TEST_SETTINGS_GATE_ROOT".into(),
                directory.as_os_str().into(),
            ),
            (
                "CATE_TEST_SETTINGS_PANEL_ID".into(),
                id.panel.as_str().into(),
            ),
        ]
        .into(),
    };
    let size = NativePtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    };
    let options = TerminalOptions {
        history_lines: 24,
        palette: TerminalPalette {
            ansi: [[0; 3]; 16],
            foreground: [255; 3],
            background: [0; 3],
            cursor: [255; 3],
        },
    };
    timeout(WAIT, async {
        loop {
            match terminals
                .start(id.clone(), spec(), size, options.clone())
                .await
            {
                Err(TerminalSessionError::Busy) => sleep(Duration::from_millis(5)).await,
                result => return result.unwrap(),
            }
        }
    })
    .await
    .expect("expected a live runtime-owned caller fixture process")
}

#[tokio::test]
async fn the_same_caller_in_a_terminal_created_by_either_client_follows_the_other_clients_cli_settings()
 {
    let mut pair = SharedSettings::start().await;
    let dock = DockId::new("shared-cli-dock").unwrap();
    for (index, label) in ["a", "b"].into_iter().enumerate() {
        let (author, peer) = if index == 0 {
            (&mut pair.a, &mut pair.b)
        } else {
            (&mut pair.b, &mut pair.a)
        };
        let id = PanelId::new(format!("caller-from-{label}")).unwrap();
        let target = if index == 0 {
            PlacementTarget::Window {
                window: WindowId::main(),
                stack: dock.clone(),
            }
        } else {
            PlacementTarget::Tab {
                stack: dock.clone(),
                index,
            }
        };
        author
            .submit(Batch {
                operations: vec![Operation::CreatePanel {
                    id: id.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: format!("Caller from {label}"),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target,
                }],
                discard: Default::default(),
            })
            .unwrap();
        observe_document(author, index as u64 + 1).await;
        observe_document(peer, index as u64 + 1).await;
        let session = pair
            .terminals
            .snapshot()
            .unwrap()
            .into_iter()
            .find(|entry| entry.id.panel == id)
            .unwrap()
            .id;
        let directory = pair.fixture.root().join(format!("gate-{label}"));
        fs::create_dir(&directory).unwrap();
        let terminal = start_caller_fixture(&pair.terminals, &session, &directory).await;
        let changes = [
            None,
            Some((CLI_ENABLED, false)),
            Some((CLI_ENABLED, true)),
            Some((CONTROL, false)),
            Some((CONTROL, true)),
        ];
        for (phase, change) in changes.into_iter().enumerate() {
            if let Some((key, allowed)) = change {
                set(peer, key, json!(allowed)).await.unwrap();
            }
            fs::write(directory.join(format!("query-{phase}")), b"").unwrap();
            let result = wait_result(&directory.join(format!("reply-{phase}"))).await;
            // Listing panels only reads, so it does not need control.
            let allowed = change.is_none_or(|(key, enabled)| enabled || key == CONTROL);
            assert_eq!(result, if allowed { "allowed" } else { "denied" });
            if phase < 4 {
                let current = pair
                    .terminals
                    .snapshot()
                    .unwrap()
                    .into_iter()
                    .find(|entry| entry.id == session)
                    .unwrap();
                assert_eq!(current.terminal, Some(terminal));
                assert_eq!(current.state, SessionState::Running);
            }
        }
    }
    pair.finish().await;
}

async fn wait_result(path: &Path) -> String {
    timeout(WAIT, async {
        loop {
            match fs::read_to_string(path) {
                Ok(result) if !result.is_empty() => return result,
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("fixture response is unreadable: {error}"),
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let stage = fs::read_to_string(path.with_file_name("caller-stage")).ok();
        panic!("fixture caller did not answer {path:?} after stage {stage:?}")
    })
}

#[tokio::test]
#[ignore = "subprocess entry point for the isolated shared-settings caller fixture"]
async fn settings_caller_fixture_process() {
    let directory = PathBuf::from(
        std::env::var_os("CATE_TEST_SETTINGS_GATE_ROOT").expect("inject private fixture gates"),
    );
    fs::write(directory.join("caller-stage"), "started").unwrap();
    // Its output goes to a terminal nobody reads, so a panic is told here.
    let stage = directory.join("caller-stage");
    std::panic::set_hook(Box::new(move |panic| {
        let _ = fs::write(&stage, panic.to_string());
    }));
    let socket = PathBuf::from(
        std::env::var_os("CATE_SOCKET").expect("fixture runtime must inject its socket"),
    );
    let fixture = directory.parent().unwrap().canonicalize().unwrap();
    assert!(socket.canonicalize().unwrap().starts_with(fixture));
    fs::write(directory.join("caller-stage"), "verified private socket").unwrap();
    let panel = PanelId::new(std::env::var("CATE_TEST_SETTINGS_PANEL_ID").unwrap()).unwrap();
    let token = CallerToken::parse(
        std::env::var("CATE_TOKEN").expect("runtime must inject a generated fixture caller token"),
    )
    .expect("invalid fixture caller token");
    let stream = connect_local(&socket).await.unwrap();
    let connection = NegotiatedConnection::connect_caller(
        stream,
        VersionInfo::default(),
        token,
        Instant::now() + WAIT,
    )
    .await
    .unwrap();
    fs::write(directory.join("caller-stage"), "admitted caller").unwrap();
    let (mut read, mut write) = connection.into_parts();
    let request = api::PanelsRequest {
        after: None,
        limit: 16,
    };
    for phase in 0..5 {
        timeout(WAIT, async {
            while !directory.join(format!("query-{phase}")).exists() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("expected the next query from the fixture desktop");
        let id = phase + 1;
        write
            .enqueue(&Frame::Control(api::Panels::request(id, &request).unwrap()))
            .unwrap();
        write.flush().await.unwrap();
        let response = timeout(WAIT, read.next_frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Frame::Control(Message::Response {
            id: reply_id,
            reply,
        }) = response
        else {
            panic!("unexpected caller RPC envelope");
        };
        assert_eq!(reply_id, id);
        let result = match reply {
            Reply::Ok(value) => {
                let page = api::Panels::decode_output(value).unwrap();
                assert!(page.matches(&request));
                assert_eq!(page.caller.panel, panel);
                assert!(page.panels.iter().any(|entry| entry.id == panel));
                "allowed"
            }
            Reply::Error(error) if error.code == RpcErrorCode::Unauthorized => "denied",
            Reply::Error(error) => panic!("unexpected panel API error {error:?}"),
        };
        fs::write(directory.join(format!("reply-{phase}")), result).unwrap();
    }
}

#[tokio::test]
async fn an_unopened_workspace_uses_defaults_and_an_open_mirror_sends_edits_to_its_runtime() {
    let mut pair = SharedSettings::start().await;
    pair.a.stop();
    let off = set(&mut pair.b, CLI_ENABLED, json!(false)).await.unwrap();
    let mut mirror = WorkspaceSettings::new(SettingsTable::workspace_service());
    assert!(!mirror.is_ready());
    assert_eq!(mirror.get(CLI_ENABLED), Some(json!(true)));
    assert!(!pair.a.set_workspace_setting(&WorkspaceSettingChange {
        key: CLI_ENABLED.into(),
        value: json!(true),
    }));
    let unchanged = snapshot(&mut pair.b, None).await;
    assert_eq!(unchanged.cursor(), off.cursor());
    assert_eq!(confirmed_value(&unchanged, CLI_ENABLED), json!(false));

    pair.a.retry().unwrap();
    ready(&mut pair.a).await;
    assert_eq!(
        mirror.apply(snapshot(&mut pair.a, None).await),
        WorkspaceSettingsUpdate::Changed
    );
    assert!(mirror.is_ready());
    assert_eq!(mirror.get(CLI_ENABLED), Some(json!(false)));
    let edit = mirror.edit(CLI_ENABLED, json!(true)).unwrap();
    assert_eq!(mirror.get(CLI_ENABLED), Some(json!(true)));
    let reply = set(&mut pair.a, &edit.key, edit.value.clone())
        .await
        .unwrap();
    assert_eq!(reply.cursor().revision, off.cursor().revision + 1);
    mirror.apply(reply.clone());
    assert!(!mirror.settle(&edit));
    let shared = snapshot(&mut pair.b, None).await;
    assert_eq!(shared.cursor(), reply.cursor());
    assert_eq!(confirmed_value(&shared, CLI_ENABLED), json!(true));
    assert_eq!(mirror.get(CLI_ENABLED), Some(json!(true)));
    pair.finish().await;
}
