use super::*;
use cate_model::{
    Batch, CanvasId, DockId, NodeId, Operation, Panel, PanelId, PanelKind, Placement,
    PlacementTarget, Rect, WindowId,
};
use cate_protocol::{DocumentRpcResult, Message};
use serde_json::json;

#[test]
fn a_panel_caller_starts_an_agent_on_a_named_canvas_or_beside_itself() {
    run(async {
        start_with_placement(PlacementRequest::Native).await;
    });
}

#[test]
fn a_panel_caller_can_choose_explicit_native_agent_coordinates() {
    run(async {
        start_with_placement(PlacementRequest::Position).await;
    });
}

#[test]
#[ignore = "gap: native-agent-start-needs-a-calling-terminal"]
fn a_workspace_client_without_a_panel_can_start_an_agent() {
    run(async {
        start_with_placement(PlacementRequest::PanelLess).await;
    });
}

#[derive(Clone, Copy)]
enum PlacementRequest {
    Native,
    Position,
    PanelLess,
}

async fn start_with_placement(case: PlacementRequest) {
    let (fixture, config) = config();
    let root = fixture.root();
    let home = root.join("home");
    let bin = root.join("bin");
    for directory in [&home, &bin] {
        fs::create_dir(directory).unwrap();
    }
    let executable = bin.join("codex");
    let opens = crate::agent_start::CODEX_OPENS;
    let reads =
        r#"while IFS= read -r line; do printf '%s\n%s\n' "$#" "$line" >> "$PLACEMENT_LOG"; done"#;
    fs::write(
        &executable,
        format!("#!/bin/sh\nset -eu\n{opens}\n{reads}\n"),
    )
    .unwrap();
    // In use here: Auto turns its hooks on.
    fs::create_dir(config.runtime.workspace().join(".codex")).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let log = root.join("agent-argv");
    let mut runtime = config
        .start_local_terminals_with_shell(TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home,
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([
                ("PATH".into(), bin.display().to_string()),
                ("PLACEMENT_LOG".into(), log.display().to_string()),
            ]),
        })
        .await
        .unwrap();
    runtime
        .enable_agent_discovery(Some(std::env::var_os("CATE_TEST_CLI").unwrap().into()))
        .unwrap();
    grant(&runtime.trust()).await;
    let epoch = runtime.endpoint().epoch().clone();
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async {
        let _ = stopped.await;
    }));
    let mut owner = ScreenPeer::open(&config, Some(93), false).await;
    let mut policy = cli_policy(&mut owner).await;
    policy.enabled = true;
    policy.control = true;
    assert!(matches!(
        change_cli(&mut owner, &policy).await,
        Reply::Ok(_)
    ));

    let caller = PanelId::new("supervisor").unwrap();
    let source_canvas = CanvasId::new("source-canvas").unwrap();
    let named_canvas = CanvasId::new("named-canvas").unwrap();
    let source_rect = Rect {
        x: 120.0,
        y: 90.0,
        width: 540.0,
        height: 500.0,
    };
    let named_rect = Rect {
        x: 400.0,
        y: 200.0,
        width: 600.0,
        height: 480.0,
    };
    assert!(matches!(
        panel_change(
            &mut owner,
            &epoch,
            1,
            0,
            Batch {
                operations: vec![
                    canvas_panel(
                        "source",
                        source_canvas.clone(),
                        PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("main").unwrap(),
                        }
                    ),
                    canvas_panel(
                        "canvas",
                        named_canvas.clone(),
                        PlacementTarget::Tab {
                            stack: DockId::new("main").unwrap(),
                            index: 1,
                        }
                    ),
                    canvas_terminal(&caller, source_canvas.clone(), source_rect),
                    canvas_terminal(
                        &PanelId::new("named-anchor").unwrap(),
                        named_canvas.clone(),
                        named_rect
                    ),
                ],
                discard: Default::default(),
            }
        )
        .await,
        DocumentRpcResult::Value(_)
    ));

    let request = api::AgentStartRequest {
        prompt: "Fix it".into(),
        agent_id: None,
        title: None,
        worktree_id: None,
        canvas_panel_id: Some("canvas".into()),
        terminal_panel_id: None,
        new_worktree: None,
        position: None,
    };
    let failure = if matches!(case, PlacementRequest::PanelLess) {
        let before = caption_snapshot(&mut owner).await;
        let request = api::AgentStartRequest {
            agent_id: Some(AgentProvider::Codex),
            canvas_panel_id: None,
            ..request
        };
        let mut panel_less = ScreenPeer::open(&config, Some(94), false).await;
        let reply = panel_less.call::<api::StartAgent>(&request).await;
        reject_without_placement(&mut owner, &before, &reply, &log).await;
        matches!(&reply, Reply::Error(_)).then_some((
            "the native workspace client without a calling terminal could not start an agent",
            reply,
        ))
    } else {
        let session = session_catalog(&mut owner)
            .await
            .sessions
            .into_iter()
            .find(|row| row.id.panel == caller)
            .unwrap()
            .id;
        let marker = root.join("caller-credentials");
        caller_wire_launch(&mut owner, session, &marker).await;
        let credentials = ready(&marker.with_extension("caller")).await;
        let token = CallerToken::parse(credentials["token"].as_str().unwrap().to_owned()).unwrap();
        let mut native = caller_peer(&config, token, false).await;
        let before = caption_snapshot(&mut owner).await;
        if matches!(case, PlacementRequest::Position) {
            let reply = start_with_wire_position(&mut native, &request).await;
            reject_without_placement(&mut owner, &before, &reply, &log).await;
            if let Reply::Ok(value) = &reply {
                let result = api::StartAgent::decode_output(value.clone()).unwrap();
                let rect = panel_rect(&mut owner, &result.panel_id, &named_canvas).await;
                assert_eq!((rect.x, rect.y), (10.0, 20.0));
                None
            } else {
                Some((
                    "the native named-Canvas request rejected explicit x/y placement",
                    reply,
                ))
            }
        } else {
            let named = start(&mut native, &request).await;
            let named_placed = panel_rect(&mut owner, &named, &named_canvas).await;
            assert!(named_placed.x > named_rect.x + named_rect.width);
            assert_eq!(named_placed.y, named_rect.y);
            expect_prompt(&log, "Fix it").await;

            let default = start(
                &mut native,
                &api::AgentStartRequest {
                    prompt: "Follow up".into(),
                    agent_id: Some(AgentProvider::Codex),
                    canvas_panel_id: None,
                    ..request
                },
            )
            .await;
            let source_placed = panel_rect(&mut owner, &default, &source_canvas).await;
            assert!(source_placed.x > source_rect.x + source_rect.width);
            assert_eq!(source_placed.y, source_rect.y);
            assert_eq!(
                panel_rect(&mut owner, &caller, &source_canvas).await,
                source_rect
            );
            expect_prompt(&log, "Follow up").await;
            None
        }
    };
    drop(owner);
    shutdown.send(()).unwrap();
    serving.await.unwrap().unwrap();
    if let Some((reason, reply)) = failure {
        panic!("{reason}: {reply:?}");
    }
}

fn canvas_panel(id: &str, canvas: CanvasId, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: PanelId::new(id).unwrap(),
        panel: Panel {
            kind: PanelKind::Canvas,
            title: id.into(),
            canvas: Some(canvas),
            worktree: None,
            fields: BTreeMap::new(),
        },
        target,
    }
}

fn canvas_terminal(id: &PanelId, canvas: CanvasId, rect: Rect) -> Operation {
    Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind: PanelKind::Terminal,
            title: id.as_str().into(),
            canvas: None,
            worktree: None,
            fields: BTreeMap::new(),
        },
        target: PlacementTarget::CanvasNode {
            canvas,
            node: NodeId::new(format!("{}-node", id.as_str())).unwrap(),
            stack: DockId::new(format!("{}-stack", id.as_str())).unwrap(),
            rect,
        },
    }
}

async fn panel_rect(owner: &mut ScreenPeer, panel: &PanelId, expected: &CanvasId) -> Rect {
    let snapshot = caption_snapshot(owner).await;
    let placements = snapshot.document.placements().unwrap();
    let Placement::Canvas { canvas, node, .. } = &placements[panel] else {
        panic!("the requested terminal was not placed on a Canvas");
    };
    assert_eq!(canvas, expected);
    snapshot.document.canvases[canvas].nodes[node].rect
}

async fn start(peer: &mut ScreenPeer, request: &api::AgentStartRequest) -> PanelId {
    let reply = caller_terminal::<api::StartAgent>(peer, request).await;
    let Reply::Ok(value) = reply else {
        panic!("native caller start failed: {reply:?}");
    };
    let result = api::StartAgent::decode_output(value).unwrap();
    assert_eq!(result.agent_id, AgentProvider::Codex);
    result.panel_id
}

async fn start_with_wire_position(
    peer: &mut ScreenPeer,
    request: &api::AgentStartRequest,
) -> Reply {
    peer.next += 1;
    let mut message = api::StartAgent::request(peer.next, request).unwrap();
    let Message::Request { ref mut params, .. } = message else {
        unreachable!()
    };
    params["position"] = json!({"x": 10, "y": 20});
    peer.write
        .enqueue(&cate_transport::Frame::Control(message))
        .unwrap();
    peer.write.flush().await.unwrap();
    peer.receive(peer.next).await
}

async fn reject_without_placement(
    owner: &mut ScreenPeer,
    before: &cate_protocol::DocumentSnapshot,
    reply: &Reply,
    log: &Path,
) {
    if matches!(reply, Reply::Error(_)) {
        let after = caption_snapshot(owner).await;
        assert_eq!(after.sequence, before.sequence);
        assert_eq!(after.document, before.document);
        assert!(!log.exists());
    }
}

async fn expect_prompt(log: &Path, prompt: &str) {
    timeout(Duration::from_secs(10), async {
        let expected = format!("0\n{prompt}\n");
        while !fs::read_to_string(log).is_ok_and(|contents| contents.ends_with(&expected)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("private agent did not get its first prompt");
}
