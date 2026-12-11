use cate_client::{TerminalInputEvent, TerminalKey, TerminalKeyEvent, TerminalKeyPhase};
use cate_mobile::{MobileNavigation, MobileTerminalState, MobileWorkspace, MobileWorkspaceControl};
use cate_model::{
    Batch, ClientId, DockId, Document, EpochId, Operation, Panel, PanelId, PanelKind,
    PlacementTarget, WindowId,
};
use cate_protocol::{
    BulkDescriptor, BulkHandle, BulkTicket, DocumentRpcResult, DocumentSnapshot,
    DocumentSubscribed, Message, RpcMethod, document_rpc as document, screen_rpc as screen,
    terminal_rpc as terminal,
    terminal_screen::{Caret, Cell, Cursor, Frame, Metadata, Packet, Shape, Size},
    trust_rpc as trust,
};
use sha2::{Digest, Sha256};
use std::num::NonZeroU64;

#[path = "phase2_mobile_view/grid.rs"]
mod grid;
#[path = "phase2_mobile_view/handoff.rs"]
mod handoff;
#[path = "phase2_mobile_view/links.rs"]
mod links;

fn request<M: RpcMethod>(requests: &[Message]) -> (u64, M::Params) {
    requests
        .iter()
        .find_map(|message| match message {
            Message::Request { id, method, params } if method == M::SPEC.name => {
                Some((*id, M::decode_params(params.clone()).unwrap()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected {}", M::SPEC.name))
}

fn reply<M: RpcMethod>(control: &mut MobileWorkspaceControl, id: u64, output: &M::Output) {
    control
        .receive(
            control.attachment().unwrap(),
            Message::Response {
                id,
                reply: M::reply(output).unwrap(),
            },
        )
        .unwrap();
}

fn synchronize(control: &mut MobileWorkspaceControl, epoch: &EpochId, panel: &PanelId) {
    let requests = control.take_requests().unwrap();
    let (subscription, params) = request::<document::Subscribe>(&requests);
    let (trust_id, _) = request::<trust::Snapshot>(&requests);
    let mut document = Document::default();
    document
        .apply_batch(
            &Batch {
                operations: vec![Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        kind: PanelKind::Terminal,
                        title: "Terminal".into(),
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::Window {
                        window: WindowId::main(),
                        stack: DockId::new("root").unwrap(),
                    },
                }],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    reply::<document::Subscribe>(
        control,
        subscription,
        &DocumentRpcResult::Value(DocumentSubscribed {
            subscription: params.subscription,
            snapshot: DocumentSnapshot {
                epoch: epoch.clone(),
                sequence: 0,
                durable_through: 0,
                document,
                client_counters: Default::default(),
                retired_counters: 0,
                editor_reveals: Default::default(),
                warnings: Vec::new(),
                persistence_problem: None,
            },
        }),
    );
    reply::<trust::Snapshot>(
        control,
        trust_id,
        &trust::TrustSnapshot {
            cursor: trust::TrustCursor {
                epoch: epoch.clone(),
                revision: 1,
            },
            trusted: true,
            decided: true,
            health: trust::TrustHealth::Ready,
        },
    );
    assert!(control.ready());
}

fn publish(
    control: &mut MobileWorkspaceControl,
    request: (u64, screen::ScreenNext),
    epoch: &EpochId,
    revision: u64,
    visible: &str,
) -> Frame {
    let frame = terminal_frame(
        Cursor {
            epoch: epoch.clone(),
            terminal: request.1.terminal,
            revision,
            viewport: 0,
        },
        Size {
            rows: 1,
            cols: 1,
            pixel_width: 0,
            pixel_height: 0,
        },
        visible,
    );
    publish_frame(control, request, &frame, None);
    frame
}

fn terminal_frame(cursor: Cursor, size: Size, visible: &str) -> Frame {
    let mut cells = vec![Cell::default(); size.cells().unwrap()];
    cells[0].text = visible.into();
    Frame {
        cursor,
        size,
        metadata: Metadata {
            caret: Caret {
                row: 0,
                col: 0,
                shape: Shape::Block,
                blinking: false,
            },
            modes: 0,
            palette: vec![[0; 3]; 269],
            links: Vec::new(),
            title: String::new(),
            history_lines: 0,
            scrolled_lines: 0,
            selection_generation: 0,
            blocked: false,
            clipboard_requests_denied: 0,
        },
        cells,
    }
}

fn publish_frame(
    control: &mut MobileWorkspaceControl,
    request: (u64, screen::ScreenNext),
    frame: &Frame,
    exit: Option<screen::ScreenExit>,
) {
    let bytes = offer_frame(control, request, frame, exit);
    let fetch = control.take_terminal_bulk_fetch().unwrap();
    control.complete_terminal_bulk_fetch(&fetch, Some(bytes));
}

fn offer_frame(
    control: &mut MobileWorkspaceControl,
    (id, next): (u64, screen::ScreenNext),
    frame: &Frame,
    exit: Option<screen::ScreenExit>,
) -> Vec<u8> {
    let bytes = Packet::Snapshot(frame.snapshot()).encode_binary().unwrap();
    reply::<screen::Next>(
        control,
        id,
        &screen::ScreenReply::Update {
            view: next.view,
            cursor: frame.cursor.clone(),
            frame: BulkHandle {
                ticket: BulkTicket::from_bytes([1; 16]),
                descriptor: BulkDescriptor {
                    id: frame.cursor.revision,
                    length: bytes.len() as u64,
                    sha256: Sha256::digest(&bytes).into(),
                },
            },
            exit,
        },
    );
    bytes
}

#[test]
fn one_mobile_terminal_view_tracks_two_frames_and_refuses_input_after_close() {
    let scene = NonZeroU64::new(1).unwrap();
    let epoch = EpochId::new("mobile-view").unwrap();
    let panel = PanelId::new("panel").unwrap();
    let workspace = MobileWorkspace::remote(scene, "/fixture/mobile-view".into()).unwrap();
    let mut navigation = MobileNavigation::default();
    assert!(navigation.open_scene(scene, None));
    let mut sync = navigation
        .begin_workspace_open(scene, workspace)
        .unwrap()
        .synchronize(ClientId::new("mobile-view").unwrap())
        .unwrap();
    sync.with_control(|control| synchronize(control, &epoch, &panel))
        .unwrap();
    let (mut owner, _) = sync.finish(&mut navigation).unwrap().unwrap();

    owner
        .with_control(&navigation, |control| {
            let view = control.select_terminal(panel.clone()).unwrap();
            assert!(matches!(
                control.terminal_snapshot(view),
                Some((MobileTerminalState::Loading, None))
            ));
            let requests = control.take_requests().unwrap();
            let (catalog, _) = request::<terminal::Sessions>(&requests);
            let session_id = terminal::SessionId {
                epoch: epoch.clone(),
                panel: panel.clone(),
                generation: 1,
            };
            reply::<terminal::Sessions>(
                control,
                catalog,
                &terminal::SessionCatalog {
                    epoch: epoch.clone(),
                    sessions: vec![terminal::SessionInfo {
                        id: session_id,
                        state: terminal::SessionState::Running,
                        terminal: Some(19),
                        launch_operation: 1,
                        stop_operation: 0,
                        continue_operation: 0,
                        can_continue: false,
                        can_resume_agent: false,
                    }],
                },
            );

            let requests = control.take_requests().unwrap();
            let first = request::<screen::Next>(&requests);
            assert_eq!(first.1.terminal, 19);
            assert_eq!(first.1.after, None);
            let screen_view = first.1.view;
            let initial = publish(control, first, &epoch, 1, "A");
            assert!(matches!(
                control.terminal_snapshot(view),
                Some((MobileTerminalState::Live, Some(frame))) if frame == &initial
            ));
            let requests = control.take_requests().unwrap();
            let next = request::<screen::Next>(&requests);
            assert_eq!(next.1.after, Some(initial.cursor.clone()));
            let (input_list, _) = request::<terminal::List>(&requests);
            let changed = publish(control, next, &epoch, 2, "B");
            assert!(matches!(
                control.terminal_snapshot(view),
                Some((MobileTerminalState::Live, Some(frame))) if frame == &changed
            ));
            reply::<terminal::List>(
                control,
                input_list,
                &terminal::TerminalCatalog {
                    epoch,
                    terminals: vec![terminal::TerminalInfo {
                        cursor: changed.cursor.clone(),
                        size: changed.size,
                        blocked: false,
                        exit: None,
                        foreground: None,
                        clipboard: None,
                        ports: Vec::new(),
                    }],
                },
            );

            assert!(!control.submit_terminal_input(
                view,
                &initial.cursor,
                TerminalInputEvent::Text("x")
            ));
            let complete_input = |control: &mut MobileWorkspaceControl,
                                  event: TerminalInputEvent<'_>,
                                  expected: &[u8],
                                  outcome| {
                assert!(control.submit_terminal_input(view, &changed.cursor, event));
                let requests = control.take_requests().unwrap();
                let (receipt, sent) = request::<terminal::Control>(&requests);
                assert_eq!(sent.terminal, 19);
                assert_eq!(
                    sent.action,
                    terminal::TerminalAction::Input {
                        bytes: expected.to_vec()
                    }
                );
                reply::<terminal::Control>(
                    control,
                    receipt,
                    &terminal::TerminalAck {
                        epoch: sent.epoch,
                        sequence: sent.sequence,
                        terminal: sent.terminal,
                        outcome,
                    },
                );
            };
            complete_input(
                control,
                TerminalInputEvent::Text("pwd"),
                b"pwd",
                terminal::TerminalOutcome::Input { accepted: 3 },
            );
            complete_input(
                control,
                TerminalInputEvent::Key(TerminalKeyEvent {
                    key: TerminalKey::Enter,
                    modifiers: 0,
                    phase: TerminalKeyPhase::Press,
                    text: None,
                    shifted: None,
                    base_layout: None,
                }),
                b"\r",
                terminal::TerminalOutcome::Input { accepted: 1 },
            );
            assert_eq!(control.terminal_input_error(view), None);
            complete_input(
                control,
                TerminalInputEvent::Text("w"),
                b"w",
                terminal::TerminalOutcome::Rejected {
                    reason: terminal::TerminalRejection::Untrusted,
                },
            );
            assert_eq!(
                control.terminal_input_error(view),
                Some("The terminal didn’t receive the input.")
            );

            assert!(control.close_terminal(view));
            assert!(control.terminal_snapshot(view).is_none());
            assert!(!control.submit_terminal_input(
                view,
                &changed.cursor,
                TerminalInputEvent::Text("z")
            ));
            let requests = control.take_requests().unwrap();
            let (close, closing) = request::<screen::Close>(&requests);
            assert_eq!(closing.view, screen_view);
            reply::<screen::Close>(control, close, &true);
            assert!(!control.retains_terminal(&panel, view));
            assert!(!control.close_terminal(view));
            let requests = control.take_requests().unwrap();
            assert!(requests.iter().all(|message| !matches!(
                message,
                Message::Request { method, .. }
                    if method == screen::NEXT || method == screen::CLOSE
            )));
            assert!(
                control
                    .document()
                    .projection()
                    .unwrap()
                    .confirmed()
                    .document
                    .panels
                    .contains_key(&panel)
            );
        })
        .unwrap();
}
