//! A terminal of a workspace the machine serves: what it runs shows in the
//! list, and `cate` inside it reaches that workspace only.
use super::*;
use cate_model::{
    Batch, ClientId, Operation, Panel, PanelId, PanelKind, PlacementTarget, WindowId,
};
use cate_protocol::{
    DocumentMutation, OperationKey, document_rpc, external_api as api, file_rpc::FilePath,
    runtime_rpc::WorkKind, terminal_rpc as terminal, terminal_screen::Size, trust_rpc::TrustChange,
};

/// What a program in the terminal got to call Cate with.
pub(super) struct Given {
    socket: PathBuf,
    token: CallerToken,
}

/// Run a command in a new terminal panel `name` of the workspace.
pub(super) async fn start_command(peer: &mut Peer, root: &str, name: &str) -> Given {
    let cate_protocol::DocumentRpcResult::Value(snapshot) =
        peer.call::<document_rpc::Snapshot>(&()).await
    else {
        panic!("no snapshot");
    };
    let panel = PanelId::new(name).unwrap();
    peer.call::<document_rpc::Apply>(&DocumentMutation {
        epoch: snapshot.epoch.clone(),
        base_sequence: snapshot.sequence,
        key: OperationKey {
            client: ClientId::new("machine-terminals").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "terminal".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }],
            discard: Default::default(),
        },
    })
    .await;
    let session = peer.call::<terminal::Sessions>(&()).await.sessions[0]
        .id
        .clone();
    let given = format!("{root}/given");
    let started = peer
        .call::<terminal::Launch>(&terminal::LaunchRequest {
            session,
            operation: 1,
            program: FilePath::Utf8("/bin/sh".into()),
            args: vec![
                "-c".into(),
                format!(
                    "printf '%s\\n%s\\n' \"$CATE_SOCKET\" \"$CATE_TOKEN\" > {given}.tmp \
                     && mv {given}.tmp {given} && exec /bin/sleep 600"
                ),
            ],
            environment: Default::default(),
            size: Size {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            },
            history_lines: 100,
            palette: terminal::LaunchPalette {
                ansi: [[10, 20, 30]; 16],
                foreground: [40, 50, 60],
                background: [1, 2, 3],
                cursor: [70, 80, 90],
            },
        })
        .await;
    assert!(matches!(
        started.outcome,
        terminal::LaunchOutcome::Started { .. }
    ));
    loop {
        if let Ok(text) = std::fs::read_to_string(&given) {
            let mut lines = text.lines();
            return Given {
                socket: lines.next().unwrap().into(),
                token: CallerToken::parse(lines.next().unwrap().into()).unwrap(),
            };
        }
        sleep(Duration::from_millis(10)).await;
    }
}

/// A daemon whose workspaces run programs without being asked.
pub(super) fn start_trusting(machine: &mut Machine) {
    machine.start_with(Arc::new(|config: EngineConfig| {
        Box::pin(async move {
            let runtime = config.start_local_terminals().await?;
            let trust = runtime.trust();
            trust
                .change(TrustChange {
                    expected: trust.current().cursor,
                    trusted: true,
                })
                .await
                .map_err(io::Error::other)?;
            Ok(runtime)
        })
    }));
}

/// The panels a caller sees, or nothing when it is not admitted.
async fn panels(machine: &Machine, token: CallerToken) -> Option<Vec<String>> {
    let mut caller = machine.caller(token).await.ok()?;
    let request = api::PanelsRequest {
        after: None,
        limit: 16,
    };
    match caller.send::<api::Panels>(&request).await.ok()? {
        Reply::Ok(value) => Some(
            api::Panels::decode_output(value)
                .unwrap()
                .panels
                .into_iter()
                .map(|panel| panel.id.as_str().to_owned())
                .collect(),
        ),
        Reply::Error(_) => None,
    }
}

#[test]
fn a_terminal_calls_its_own_workspace_through_the_machine_socket_and_nothing_else() {
    run(async {
        let mut machine = Machine::new();
        let one = machine.folder("one");
        let two = machine.folder("two");
        start_trusting(&mut machine);
        let mut control = machine.control().await;
        let first = control.add(&one).await;
        let second = control.add(&two).await;
        let mut peer = machine.workspace(&first, 2).await.unwrap();
        let mut other = machine.workspace(&second, 2).await.unwrap();
        let given = start_command(&mut peer, &one, "work").await;
        start_command(&mut other, &two, "elsewhere").await;

        // What runs is listed with its workspace.
        let entry = control
            .watch(&first, |entry| {
                entry.work.iter().any(|work| work.label == "sleep")
            })
            .await;
        assert_eq!(entry.work[0].kind, WorkKind::Commands);
        assert_eq!(entry.work[0].panel.as_ref().unwrap().as_str(), "work");

        assert_eq!(given.socket, machine.socket());
        assert_eq!(given.token.workspace(), first);
        assert_eq!(
            panels(&machine, given.token.clone()).await,
            Some(vec!["work".into()])
        );
        // A caller has no machine methods.
        let mut caller = machine.caller(given.token.clone()).await.unwrap();
        assert!(!matches!(
            caller.send::<rpc::List>(&()).await,
            Ok(Reply::Ok(_))
        ));
        // Naming another workspace with its secret gets nowhere.
        let elsewhere = given.token.as_str().replacen(&first, &second, 1);
        let elsewhere = CallerToken::parse(elsewhere).unwrap();
        assert_eq!(panels(&machine, elsewhere).await, None);

        // A token died with its workspace and opens nothing.
        control
            .call::<rpc::Close>(&rpc::CloseWorkspace { id: first.clone() })
            .await;
        assert_eq!(
            machine.caller(given.token).await.err().map(refusal),
            Some(WorkspaceRefusal::UnknownCaller)
        );
        assert!(!control.entry(&first).await.open);
        machine.stop().await;
    });
}
