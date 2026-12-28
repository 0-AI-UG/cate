use super::*;
use cate_client::{DocumentBulkKind, DocumentConnectionState, TrustState};
use cate_mobile::{
    MobileDirectInvitation, MobileDirectPairing, MobileDirectTransport, MobileNavigation,
    MobileWorkspace, MobileWorkspaceControl,
};
use std::num::NonZeroU64;

async fn connect_mobile(
    endpoint: SocketAddr,
    runtime: &DirectIdentity,
    device: &DirectIdentity,
) -> io::Result<MobileDirectTransport> {
    MobileDirectTransport::connect(
        loopback(),
        device,
        *runtime.public_key(),
        endpoint,
        VersionInfo::default(),
        declare(device),
        Instant::now() + WAIT,
    )
    .await
}

async fn exchange(transport: &mut MobileDirectTransport, requests: Vec<Message>) -> Vec<Message> {
    let count = requests.len();
    transport
        .send(requests, Instant::now() + WAIT)
        .await
        .unwrap();
    let mut replies = Vec::new();
    for _ in 0..count {
        let reply = transport.receive(Instant::now() + WAIT).await.unwrap();
        assert!(matches!(reply, Message::Response { .. }));
        replies.push(reply);
    }
    replies
}

async fn mobile_rpc<M: RpcMethod>(
    transport: &mut MobileDirectTransport,
    id: u64,
    params: &M::Params,
) -> M::Output {
    let replies = exchange(transport, vec![M::request(id, params).unwrap()]).await;
    let [
        Message::Response {
            id: response,
            reply: Reply::Ok(value),
        },
    ] = replies.as_slice()
    else {
        panic!(
            "expected admitted mobile response for {}: {replies:?}",
            M::SPEC.name
        );
    };
    assert_eq!(*response, id);
    M::decode_output(value.clone()).unwrap()
}

async fn mutate_swift_fixture_panel(
    writer: &mut Peer<UnixStream>,
    counter: u64,
    operation: Operation,
    discard: Option<PanelId>,
) {
    mutate_swift_fixture_panels(writer, counter, vec![operation], discard).await;
}

async fn mutate_swift_fixture_panels(
    writer: &mut Peer<UnixStream>,
    counter: u64,
    operations: Vec<Operation>,
    discard: Option<PanelId>,
) {
    mutate_swift_fixture_document(writer, "swift-fixture-writer", counter, operations, discard)
        .await;
}

async fn mutate_swift_fixture_document(
    writer: &mut Peer<UnixStream>,
    client: &str,
    counter: u64,
    operations: Vec<Operation>,
    discard: Option<PanelId>,
) {
    let snapshot = writer.snapshot().await;
    let change = DocumentMutation {
        epoch: snapshot.epoch,
        base_sequence: snapshot.sequence,
        key: OperationKey {
            client: ClientId::new(client).unwrap(),
            counter,
        },
        batch: Batch {
            operations,
            discard: discard
                .into_iter()
                .map(|id| (id, cate_model::Discard::Anything))
                .collect(),
        },
    };
    let result = writer.call::<document::Apply>(&change).await;
    assert!(
        matches!(result, document::DocumentRpcResult::Value(_)),
        "document update {counter} failed: {result:?}",
    );
}

async fn set_swift_fixture_trust(writer: &mut Peer<UnixStream>, trusted: bool) {
    let current = writer.call::<trust::Snapshot>(&()).await;
    let updated = writer
        .call::<trust::Change>(&trust::TrustChange {
            expected: current.cursor,
            trusted,
        })
        .await;
    assert!(updated.decided && updated.trusted == trusted);
}

#[tokio::test]
async fn mobile_portable_invitation_admits_the_redeeming_device_once() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let workspace_trust = runtime.trust();
    let host = identity();
    let device = identity();
    let wrong_device = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    let invitation = access.invite_portable(None).unwrap();
    let code = invitation.to_code().unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let deadline = || Instant::now() + WAIT;

    let inspected = MobileDirectInvitation::parse(&code).unwrap();
    assert_eq!(inspected.workspace_scope(), invitation.workspace);
    assert_eq!(inspected.runtime_pin(), *host.public_key());
    assert_eq!(inspected.workspace_endpoint(), access.local_addr());
    assert!(
        connect_mobile(invitation.direct, &host, &device)
            .await
            .is_err()
    );
    let mut foreign = invitation.clone();
    foreign.workspace[0] ^= 1;
    let foreign_code = foreign.to_code().unwrap();
    assert!(
        MobileDirectPairing::redeem(loopback(), &device, &foreign_code, deadline())
            .await
            .is_err()
    );

    let paired = inspected
        .redeem(loopback(), &device, deadline())
        .await
        .unwrap();
    assert_eq!(paired.workspace_scope, invitation.workspace);
    assert_eq!(paired.runtime_pin, *host.public_key());
    assert_eq!(paired.device_pin, *device.public_key());
    assert_eq!(paired.endpoint, access.local_addr());
    // The code works once, whichever device presents it next.
    for again in [&device, &wrong_device] {
        assert!(
            MobileDirectPairing::redeem(
                loopback(),
                again,
                &code,
                Instant::now() + Duration::from_millis(500)
            )
            .await
            .is_err()
        );
    }
    assert!(
        connect_mobile(paired.endpoint, &host, &wrong_device)
            .await
            .is_err()
    );
    let location = connect_mobile(paired.endpoint, &host, &device)
        .await
        .unwrap()
        .workspace_folder(deadline())
        .await
        .unwrap();
    assert_eq!(location, config.runtime.workspace().to_str().unwrap());
    assert!(!workspace_trust.current().decided);
    assert!(access.revoke(&paired.device_pin).await.unwrap());
    assert!(
        connect_mobile(paired.endpoint, &host, &device)
            .await
            .is_err()
    );
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn mobile_direct_submission_preserves_the_terminal_rectangle_centered_at_the_pick() {
    use cate_model::{
        CanvasId, NodeId, Point, Rect, TERMINAL_DEFINITION,
        canvas::{CanvasSpace, PlacementContext, PlacementPlan, plan_placement},
    };

    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let host = identity();
    let device = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    access.approve(device.public_key()).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
    let mut writer = local(&config, &host).await;
    set_swift_fixture_trust(&mut writer, true).await;
    let canvas = CanvasId::new("mobile-canvas").unwrap();
    mutate_swift_fixture_panel(
        &mut writer,
        1,
        Operation::CreatePanel {
            id: PanelId::new("mobile-canvas-panel").unwrap(),
            panel: Panel {
                kind: PanelKind::Canvas,
                title: "Canvas".into(),
                canvas: Some(canvas.clone()),
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        },
        None,
    )
    .await;

    let mut peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let scene = NonZeroU64::new(1).unwrap();
    let workspace = MobileWorkspace::remote(scene, project.to_str().unwrap().into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let mut pending = navigation
        .begin_workspace_open(scene, workspace)
        .unwrap()
        .synchronize(ClientId::new("mobile-placement").unwrap())
        .unwrap();
    let requests = pending
        .with_control(|core| core.take_requests())
        .unwrap()
        .unwrap();
    let replies = exchange(&mut peer, requests).await;
    let fetch = pending
        .with_control(|core| {
            let attachment = core.attachment().unwrap();
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            core.take_bulk_fetch().unwrap()
        })
        .unwrap();
    let bytes = peer.fetch(&fetch, Instant::now() + WAIT).await.unwrap();
    pending
        .with_control(|core| core.complete_bulk_fetch(&fetch, &bytes).unwrap())
        .unwrap();
    let (mut owner, attachment) = pending.finish(&mut navigation).unwrap().unwrap();
    let release = owner
        .with_control(&navigation, |core| {
            core.take_requests()
                .unwrap()
                .into_iter()
                .find(|message| {
                    matches!(message, Message::Request { method, .. }
                    if method == document::ReleaseBulk::SPEC.name)
                })
                .expect("release the initial snapshot before making another edit")
        })
        .unwrap();
    let released = exchange(&mut peer, vec![release]).await.pop().unwrap();
    owner
        .with_control(&navigation, |core| {
            core.receive(attachment, released).unwrap()
        })
        .unwrap();

    let point = Point {
        x: 1000.0,
        y: 500.0,
    };
    let size = TERMINAL_DEFINITION.default_size;
    let plan = plan_placement(
        &CanvasSpace::default(),
        size,
        &PlacementContext {
            view: Some(Rect {
                x: 400.0,
                y: 100.0,
                width: 1200.0,
                height: 800.0,
            }),
            ..Default::default()
        },
        1,
    );
    let PlacementPlan::Place(spot) = plan else {
        panic!("an empty native Canvas should place the panel directly");
    };
    let rect = spot.rect;
    assert_eq!(rect.x + rect.width / 2.0, point.x);
    assert_eq!(rect.y + rect.height / 2.0, point.y);
    assert_eq!((rect.width, rect.height), (size.width, size.height));
    let node = NodeId::new("mobile-point-node").unwrap();
    let terminal = PanelId::new("mobile-point-terminal").unwrap();
    let (edit, request) = owner
        .with_control(&navigation, |core| {
            let edit = core
                .submit(Batch {
                    operations: vec![Operation::CreatePanel {
                        id: terminal.clone(),
                        panel: Panel {
                            kind: PanelKind::Terminal,
                            title: "Terminal".into(),
                            canvas: None,
                            worktree: None,
                            fields: Default::default(),
                        },
                        target: PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: DockId::new("mobile-point-stack").unwrap(),
                            rect,
                        },
                    }],
                    discard: Default::default(),
                })
                .unwrap();
            let request = core
                .take_requests()
                .unwrap()
                .into_iter()
                .find(|message| {
                    matches!(message, Message::Request { method, .. }
                    if method == document::Apply::SPEC.name)
                })
                .expect("mobile panel creation must send a real document edit");
            (edit, request)
        })
        .unwrap();
    let reply = exchange(&mut peer, vec![request]).await.pop().unwrap();
    let saved = writer.snapshot().await;
    assert_eq!(saved.sequence, 2);
    assert_eq!(saved.document.canvases[&canvas].nodes[&node].rect, rect);
    assert_eq!(saved.document.panels[&terminal].kind, PanelKind::Terminal);
    owner
        .with_control(&navigation, |core| {
            core.receive(attachment, reply).unwrap();
            let projection = core.document().projection().unwrap();
            assert!(projection.exact_edit_accepted(edit));
            assert_eq!(
                projection.visible().canvases[&canvas].nodes[&node].rect,
                rect
            );
        })
        .unwrap();
    drop((owner, peer, writer));
    stop.send(()).unwrap();
    timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn mobile_workspace_open_waits_for_authenticated_document_sync() {
    let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
    let project = fixture.root().join("project");
    fs::create_dir(&project).unwrap();
    let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
    let mut runtime = config.start_local_terminals().await.unwrap();
    let host = identity();
    let device = identity();
    let access = runtime.configure_direct(loopback(), &host).await.unwrap();
    access.approve(device.public_key()).await.unwrap();
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));

    let mut writer = local(&config, &host).await;
    let existing_terminal = PanelId::new("mobile-terminal-before-reconnect").unwrap();
    mutate_swift_fixture_panel(
        &mut writer,
        1,
        Operation::CreatePanel {
            id: existing_terminal.clone(),
            panel: Panel {
                kind: PanelKind::Terminal,
                title: "Existing terminal".into(),
                canvas: None,
                worktree: None,
                fields: Default::default(),
            },
            target: PlacementTarget::window(WindowId::main()),
        },
        None,
    )
    .await;
    assert!(matches!(
        writer.call::<document::Flush>(&()).await,
        document::DocumentRpcResult::Value(1)
    ));

    let scene = NonZeroU64::new(1).unwrap();
    let workspace = MobileWorkspace::remote(scene, project.to_str().unwrap().into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let begin = |navigation: &mut MobileNavigation| {
        navigation
            .begin_workspace_open(scene, workspace.clone())
            .unwrap()
            .synchronize(ClientId::new("mobile-fixture").unwrap())
            .unwrap()
    };
    assert!(
        begin(&mut navigation)
            .finish(&mut navigation)
            .unwrap()
            .is_none()
    );
    assert!(navigation.history().recent().is_empty());

    assert!(
        connect_mobile(access.local_addr(), &identity(), &device)
            .await
            .is_err()
    );
    let incompatible = MobileDirectTransport::connect(
        loopback(),
        &device,
        *host.public_key(),
        access.local_addr(),
        VersionInfo {
            compatibility: cate_protocol::COMPATIBILITY_VERSION - 1,
            ..VersionInfo::default()
        },
        declare(&device),
        Instant::now() + WAIT,
    )
    .await;
    assert_eq!(
        incompatible.err().unwrap().kind(),
        io::ErrorKind::Unsupported
    );
    let mut retired_peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let mut retired = begin(&mut navigation);
    let retired_requests = retired
        .with_control(|core| core.take_requests().unwrap())
        .unwrap();
    let late_replies = exchange(&mut retired_peer, retired_requests).await;
    assert!(navigation.close_scene(scene));
    assert!(navigation.open_scene(scene, None));

    let mut peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let mut current = begin(&mut navigation);
    for late_reply in late_replies {
        assert!(
            retired
                .with_control(|core| core.receive(core.attachment().unwrap(), late_reply))
                .is_none()
        );
    }
    assert!(retired.finish(&mut navigation).unwrap().is_none());
    assert!(navigation.history().sidebar().is_empty());

    let (attachment, requests) = current.with_control(|core| {
        assert_eq!(core.document().state(), DocumentConnectionState::Synchronizing);
        let requests = core.take_requests().unwrap();
        assert!(matches!(&requests[..], [
            Message::Request { id: 1, method: subscribe, .. },
            Message::Request { id: 2, method: snapshot, .. },
        ] if subscribe == document::Subscribe::SPEC.name && snapshot == trust::Snapshot::SPEC.name));
        (core.attachment().unwrap(), requests)
    }).unwrap();
    let replies = exchange(&mut peer, requests).await;
    let reply = replies
        .iter()
        .find(|reply| matches!(reply, Message::Response { id: 1, .. }))
        .unwrap()
        .clone();
    let fetch = current
        .with_control(|core| {
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            assert_eq!(
                core.document().state(),
                DocumentConnectionState::Synchronizing
            );
            assert_eq!(core.trust().state(), TrustState::AwaitingDecision);
            core.take_bulk_fetch().expect("Direct snapshot bulk offer")
        })
        .unwrap();
    let bytes = peer.fetch(&fetch, Instant::now() + WAIT).await.unwrap();
    let requests = current
        .with_control(|core| {
            core.complete_bulk_fetch(&fetch, &bytes).unwrap();
            assert_eq!(core.document().state(), DocumentConnectionState::Live);
            assert!(!core.ready());
            core.decide_trust(false).unwrap();
            assert!(!core.ready());
            core.take_requests().unwrap()
        })
        .unwrap();
    assert!(navigation.history().recent().is_empty());
    let replies = exchange(&mut peer, requests).await;
    current
        .with_control(|core| {
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            assert_eq!(core.trust().state(), TrustState::Untrusted);
            assert!(core.ready());
        })
        .unwrap();
    let (mut session, initial) = current.finish(&mut navigation).unwrap().unwrap();
    let expected = writer.snapshot().await;
    assert_eq!(
        session.with_control(&navigation, |core| core
            .document()
            .projection()
            .unwrap()
            .confirmed()
            .clone()),
        Some(expected.clone())
    );
    assert_eq!(
        navigation.history().recent(),
        std::slice::from_ref(&workspace)
    );
    assert_eq!(
        navigation.history().sidebar(),
        std::slice::from_ref(&workspace)
    );
    assert_eq!(navigation.selected_workspace(scene), Some(&workspace));
    assert!(writer.call::<trust::Snapshot>(&()).await.decided);
    assert!(!writer.call::<trust::Snapshot>(&()).await.trusted);
    let view = session
        .with_control(&navigation, |core| {
            core.select_terminal(existing_terminal.clone()).unwrap()
        })
        .unwrap();

    session
        .with_control(&navigation, |core| core.decide_trust(true))
        .unwrap()
        .unwrap();
    drop(peer);
    assert_eq!(
        session.with_control(&navigation, |core| {
            core.connection_lost(initial);
            let result = core.take_trust_result().unwrap();
            assert!(result.requested);
            assert_eq!(
                result.result,
                Err(cate_client::TrustDecisionFailure::Disconnected)
            );
            assert!(!core.ready());
            assert!(core.terminal_snapshot(view).is_none());
            assert!(core.select_terminal(existing_terminal.clone()).is_none());
            core.document().state()
        }),
        Some(DocumentConnectionState::Disconnected)
    );
    assert_eq!(navigation.selected_workspace(scene), Some(&workspace));
    let panel = PanelId::new("mobile-reconnect-panel").unwrap();
    let change = DocumentMutation {
        epoch: expected.epoch.clone(),
        base_sequence: expected.sequence,
        key: OperationKey {
            client: ClientId::new("desktop-writer").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Terminal,
                    title: "Created while mobile was offline".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            }],
            discard: Default::default(),
        },
    };
    assert!(matches!(
        writer.call::<document::Apply>(&change).await,
        document::DocumentRpcResult::Value(_)
    ));
    assert!(matches!(
        writer.call::<document::Flush>(&()).await,
        document::DocumentRpcResult::Value(2)
    ));

    let mut resumed_peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let (attachment, requests) = session
        .with_control(&navigation, |core| {
            let attached = core.attach().unwrap();
            assert_ne!(attached, initial);
            let requests = core.take_requests().unwrap();
            core.receive(initial, reply).unwrap();
            assert!(core.take_bulk_fetch().is_none());
            assert!(!core.ready());
            assert!(
                core.document()
                    .projection()
                    .unwrap()
                    .confirmed()
                    .document
                    .panels
                    .contains_key(&existing_terminal)
            );
            assert!(core.select_terminal(existing_terminal.clone()).is_none());
            (attached, requests)
        })
        .unwrap();
    let [
        Message::Request { method, params, .. },
        Message::Request {
            method: trust_method,
            ..
        },
    ] = &requests[..]
    else {
        panic!("expected document resume and fresh trust snapshot");
    };
    assert_eq!(method, document::Resume::SPEC.name);
    assert_eq!(trust_method, trust::Snapshot::SPEC.name);
    let resume: cate_protocol::DocumentResumeRequest =
        serde_json::from_value(params.clone()).unwrap();
    assert_eq!(
        (resume.epoch, resume.after),
        (expected.epoch, expected.sequence)
    );

    let replies = exchange(&mut resumed_peer, requests).await;
    let fetch = session
        .with_control(&navigation, |core| {
            for reply in replies {
                core.receive(attachment, reply).unwrap();
            }
            assert_eq!(core.trust().state(), TrustState::Untrusted);
            assert!(core.select_terminal(existing_terminal.clone()).is_none());
            core.take_bulk_fetch().unwrap()
        })
        .unwrap();
    assert_eq!(fetch.kind, DocumentBulkKind::Resume);
    let bytes = resumed_peer
        .fetch(&fetch, Instant::now() + WAIT)
        .await
        .unwrap();
    let resumed: cate_protocol::DocumentResumed = serde_json::from_slice(&bytes).unwrap();
    let cate_protocol::DocumentResumeState::Changes(changes) = resumed.state else {
        panic!("the same runtime epoch must resume with retained changes");
    };
    assert_eq!(changes.changes.len(), 1);
    let authoritative = writer.snapshot().await;
    session
        .with_control(&navigation, |core| {
            core.complete_bulk_fetch(&fetch, &bytes).unwrap();
            assert_eq!(core.document().state(), DocumentConnectionState::Live);
            assert!(core.ready());
            assert!(core.terminal_snapshot(view).is_none());
            assert!(core.select_terminal(existing_terminal.clone()).is_some());
            assert_eq!(
                core.document().projection().unwrap().confirmed(),
                &authoritative
            );
            assert!(authoritative.document.panels.contains_key(&panel));
        })
        .unwrap();
    assert_eq!(
        navigation.history().recent(),
        std::slice::from_ref(&workspace)
    );
    assert!(navigation.close_scene(scene));
    assert!(navigation.open_scene(scene, Some(&workspace)));
    assert!(
        session
            .with_control(&navigation, MobileWorkspaceControl::attach)
            .is_none()
    );

    let mut upload_peer = connect_mobile(access.local_addr(), &host, &device)
        .await
        .unwrap();
    let title = "Uploaded from mobile";
    let bytes: Arc<[u8]> = serde_json::to_vec(&DocumentMutation {
        epoch: authoritative.epoch,
        base_sequence: authoritative.sequence,
        key: OperationKey {
            client: ClientId::new("mobile-upload").unwrap(),
            counter: 1,
        },
        batch: Batch {
            operations: vec![Operation::SetTitle {
                id: panel.clone(),
                title: title.into(),
            }],
            discard: Default::default(),
        },
    })
    .unwrap()
    .into();
    let prepare = document::DocumentUploadRequest {
        upload: 1,
        length: bytes.len() as u64,
        sha256: Sha256::digest(&bytes).into(),
    };
    let document::DocumentRpcResult::Value(handle) =
        mobile_rpc::<document::PrepareUpload>(&mut upload_peer, 1, &prepare).await
    else {
        panic!("expected a mobile upload grant");
    };
    let effect = cate_client::DocumentBulkUpload {
        connection: attachment,
        upload: 1,
        handle,
        bytes,
    };
    assert!(
        resumed_peer
            .upload(&effect, Instant::now() + WAIT)
            .await
            .is_err()
    );
    upload_peer
        .upload(&effect, Instant::now() + WAIT)
        .await
        .unwrap();
    assert!(matches!(
        mobile_rpc::<document::ApplyUpload>(&mut upload_peer, 2, &effect.handle).await,
        document::DocumentRpcResult::Value(ack) if ack.sequence == authoritative.sequence + 1
    ));
    assert_eq!(writer.snapshot().await.document.panels[&panel].title, title);

    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn mobile_direct_observes_desktop_and_mobile_browser_navigation_in_order() {
    use cate_model::{BROWSER_NEW_TAB_URL, BrowserPanelState, BrowserTabOperation};

    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("p");
        fs::create_dir(&project).unwrap();
        let config = EngineConfig::new(&project, &fixture.root().join("d")).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let device = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(device.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut desktop = local(&config, &host).await;
        set_swift_fixture_trust(&mut desktop, true).await;

        let panel = PanelId::new("mobile-browser").unwrap();
        let navigate = |expected_navigation, url: &str| Operation::EditBrowser {
            id: panel.clone(),
            operation: BrowserTabOperation::Navigate {
                tab: 1,
                expected_navigation,
                url: url.into(),
            },
        };
        let initial_url = "http://localhost:3000/";
        let remote_url = "http://localhost:3000/a";
        let mobile_url = "http://localhost:3000/b";
        mutate_swift_fixture_panels(
            &mut desktop,
            1,
            vec![
                Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Browser,
                        title: "Browser".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::window(WindowId::main()),
                },
                navigate(0, initial_url),
            ],
            None,
        )
        .await;
        let mut mobile = connect_mobile(access.local_addr(), &host, &device)
            .await
            .unwrap();
        let expect_navigation = |snapshot: &DocumentSnapshot, navigation, url| {
            let browser = BrowserPanelState::from_panel(&snapshot.document.panels[&panel]).unwrap();
            assert_eq!(browser.active_tab, 1);
            assert_eq!(browser.tabs.len(), 1);
            assert_eq!(browser.tabs[0].id, 1);
            assert_eq!(browser.tabs[0].navigation, navigation);
            assert_eq!(browser.tabs[0].url, url);
        };
        let document::DocumentRpcResult::Value(initial) =
            mobile_rpc::<document::Snapshot>(&mut mobile, 1, &()).await
        else {
            panic!("the mobile Browser snapshot must be available");
        };
        expect_navigation(&initial, 1, initial_url);
        mutate_swift_fixture_panel(&mut desktop, 2, navigate(1, remote_url), None).await;
        let document::DocumentRpcResult::Value(remote) =
            mobile_rpc::<document::Snapshot>(&mut mobile, 2, &()).await
        else {
            panic!("the mobile client must observe the remote navigation");
        };
        expect_navigation(&remote, 2, remote_url);
        assert_eq!(remote.sequence, initial.sequence + 1);

        let change = DocumentMutation {
            epoch: remote.epoch.clone(),
            base_sequence: remote.sequence,
            key: OperationKey {
                client: ClientId::new("mobile-browser-caller").unwrap(),
                counter: 1,
            },
            batch: Batch {
                operations: vec![navigate(2, mobile_url)],
                discard: Default::default(),
            },
        };
        assert!(matches!(
            mobile_rpc::<document::Apply>(&mut mobile, 3, &change).await,
            document::DocumentRpcResult::Value(ack) if ack.sequence == remote.sequence + 1
        ));
        let written_by_mobile = desktop.snapshot().await;
        expect_navigation(&written_by_mobile, 3, mobile_url);

        mutate_swift_fixture_panel(&mut desktop, 3, navigate(3, BROWSER_NEW_TAB_URL), None).await;
        let document::DocumentRpcResult::Value(new_tab) =
            mobile_rpc::<document::Snapshot>(&mut mobile, 4, &()).await
        else {
            panic!("the mobile client must observe the later native internal page");
        };
        expect_navigation(&new_tab, 4, BROWSER_NEW_TAB_URL);
        assert_eq!(new_tab.sequence, written_by_mobile.sequence + 1);
        assert_eq!(new_tab.epoch, initial.epoch);
        assert_eq!(new_tab.document, desktop.snapshot().await.document);
        drop((mobile, desktop));
        stop.send(()).unwrap();
        timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
    })
    .await
    .expect("native mobile Browser document did not converge");
}

#[tokio::test]
async fn mobile_direct_reveal_stays_out_of_the_vault_after_a_browser_tab_and_panel_retire() {
    use cate_engine::browser_passwords::{MemoryVault, PasswordVault};
    use cate_model::{BrowserPanelState, BrowserTabOperation};
    use cate_protocol::{RpcErrorCode, browser_password_rpc as passwords};

    struct ObservedVault {
        contents: MemoryVault,
        reads: Arc<AtomicUsize>,
    }

    impl PasswordVault for ObservedVault {
        fn accounts(&self) -> io::Result<Vec<String>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.contents.accounts()
        }

        fn load(&self, account: &str) -> io::Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.contents.load(account)
        }

        fn store(&self, account: &str, item: &[u8]) -> io::Result<()> {
            self.contents.store(account, item)
        }

        fn delete(&self, account: &str) -> io::Result<bool> {
            self.contents.delete(account)
        }
    }

    timeout(Duration::from_secs(12), async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root().join("p");
        fs::create_dir(&root).unwrap();
        let reads = Arc::new(AtomicUsize::new(0));
        let config = EngineConfig::new(&root, &fixture.root().join("d"))
            .unwrap()
            .with_browser_passwords(Box::new(ObservedVault {
                contents: MemoryVault::default(),
                reads: reads.clone(),
            })).unwrap();
        let mut runtime = config.start_local_terminals().await.unwrap();
        let host = identity();
        let phone = identity();
        let access = runtime.configure_direct(loopback(), &host).await.unwrap();
        access.approve(phone.public_key()).await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(runtime.serve(async { stopped.await.unwrap() }));
        let mut declaration = declare(&host);
        declaration.features.push("pageDriver".into());
        let connection = NegotiatedConnection::connect_client(
            connect_local(&config.runtime.socket()).await.unwrap(),
            VersionInfo::default(),
            declaration,
            Instant::now() + WAIT,
        ).await.unwrap();
        let mut owner = Peer::new(connection);
        let panel = PanelId::new("mobile-login-browser").unwrap();
        let url = "https://mobile.example.test/login";
        mutate_swift_fixture_panels(&mut owner, 1, vec![
            Operation::CreatePanel {
                id: panel.clone(),
                panel: Panel {
                    kind: PanelKind::Browser,
                    title: "Private Browser".into(),
                    canvas: None,
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::window(WindowId::main()),
            },
            Operation::EditBrowser {
                id: panel.clone(),
                operation: BrowserTabOperation::Open { opener: None, url: Some(url.into()) },
            },
        ], None).await;
        let value = "private-native-login-fixture";
        let saved = owner.call::<passwords::Save>(&passwords::LoginDraft {
            origin: url.into(),
            username: "fixture-user".into(),
            password: value.into(),
            username_element: String::new(),
            password_element: String::new(),
        }).await.login;
        let mut mobile = connect_mobile(access.local_addr(), &host, &phone).await.unwrap();
        assert_eq!(
            mobile_rpc::<passwords::Lookup>(&mut mobile, 1, &passwords::LoginPage { url: url.into() }).await,
            std::slice::from_ref(&saved)
        );
        let before = reads.load(Ordering::Relaxed);
        assert!(before > 0);

        for (request, change) in [
            (2, Operation::EditBrowser { id: panel.clone(), operation: BrowserTabOperation::Close { tab: 2 } }),
            (3, Operation::RemovePanel { id: panel.clone() }),
        ] {
            mutate_swift_fixture_panel(&mut owner, request, change, None).await;
            let snapshot = owner.snapshot().await;
            if request == 2 {
                let browser = BrowserPanelState::from_panel(&snapshot.document.panels[&panel]).unwrap();
                assert!(browser.tabs.iter().all(|tab| tab.id != 2));
            } else {
                assert!(!snapshot.document.panels.contains_key(&panel));
            }
            let replies = exchange(&mut mobile, vec![passwords::Reveal::request(request, &saved).unwrap()]).await;
            assert!(matches!(replies.as_slice(),
                [Message::Response { id, reply: Reply::Error(error) }]
                    if *id == request && matches!(error.code, RpcErrorCode::Unauthorized | RpcErrorCode::MethodNotFound)
                        && !error.message.contains(value)
            ));
            assert_eq!(reads.load(Ordering::Relaxed), before);
        }
        let control = owner.call::<passwords::Reveal>(&saved).await.unwrap();
        assert!(control.password == value);
        assert!(reads.load(Ordering::Relaxed) > before);
        drop((mobile, owner));
        stop.send(()).unwrap();
        timeout(WAIT, serving).await.unwrap().unwrap().unwrap();
    }).await.expect("private mobile password admission fixture timed out");
}
