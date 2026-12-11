use super::NodeOrder;
use cate_client::{DocumentProjection, LayoutHistoryDirection};
use cate_model::{
    Batch, CanvasId, ClientId, DockId, Document, EpochId, NodeId, Operation, Panel, PanelId,
    PanelKind, PlacementTarget, Rect, WindowId,
};
use cate_protocol::{DocumentEvent, DocumentSnapshot};

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn confirm_next_edit(client: &mut DocumentProjection) {
    let request = client.next_request().unwrap().unwrap();
    let sequence = request.base_sequence + 1;
    client
        .apply_event(DocumentEvent::Applied {
            epoch: request.epoch.clone(),
            sequence,
            key: request.key,
            batch: request.batch,
        })
        .unwrap();
    client
        .apply_event(DocumentEvent::Durable {
            epoch: request.epoch,
            through: sequence,
        })
        .unwrap();
}

#[test]
#[ignore = "gap: native-client-prunes-recently-closed-canvas-view-state-before-undo"]
fn bounded_local_node_state_keeps_live_and_recent_undo_records() {
    let canvas = CanvasId::new("client-canvas").unwrap();
    let mut document = Document::default();
    document
        .apply_batch(
            &batch(vec![Operation::CreatePanel {
                id: PanelId::new("canvas-owner").unwrap(),
                panel: Panel {
                    title: "Canvas fixture".into(),
                    kind: PanelKind::Canvas,
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("main").unwrap(),
                },
            }]),
            |_| Ok(()),
        )
        .unwrap();
    let entries: Vec<_> = (0..=1000)
        .map(|index| {
            (
                PanelId::new(format!("surface-{index}")).unwrap(),
                NodeId::new(format!("node-{index}")).unwrap(),
            )
        })
        .collect();
    let mut order = NodeOrder::default();
    for chunk in entries.chunks(200) {
        let operations = chunk
            .iter()
            .map(|(panel, node)| {
                order.toggle_lock(node);
                order.raise(node);
                Operation::CreatePanel {
                    id: panel.clone(),
                    panel: Panel {
                        title: panel.as_str().into(),
                        kind: PanelKind::Surface,
                        canvas: None,
                        worktree: None,
                        fields: Default::default(),
                    },
                    target: PlacementTarget::CanvasNode {
                        canvas: canvas.clone(),
                        node: node.clone(),
                        stack: DockId::new(format!("stack-{}", node.as_str())).unwrap(),
                        rect: Rect {
                            x: 0.0,
                            y: 0.0,
                            width: 400.0,
                            height: 300.0,
                        },
                    },
                }
            })
            .collect();
        document
            .apply_batch(&batch(operations), |_| Ok(()))
            .unwrap();
    }
    assert_eq!(order.locked.len(), 1001);
    let (live_panel, live) = &entries[0];
    let (recent_panel, recent) = entries.last().unwrap();
    let old = &entries[1].1;
    let recent_z = order.z(recent);
    let live_z = order.z(live);
    for chunk in entries[1..1000].chunks(200) {
        document
            .apply_batch(
                &batch(
                    chunk
                        .iter()
                        .map(|(id, _)| Operation::RemovePanel { id: id.clone() })
                        .collect(),
                ),
                |_| Ok(()),
            )
            .unwrap();
    }
    let mut client = DocumentProjection::new(
        ClientId::new("personal-state").unwrap(),
        DocumentSnapshot {
            epoch: EpochId::new("canvas-epoch").unwrap(),
            sequence: 0,
            durable_through: 0,
            document,
            client_counters: Default::default(),
            retired_counters: 0,
            editor_reveals: Default::default(),
            warnings: vec![],
            persistence_problem: None,
        },
    )
    .unwrap();
    client
        .submit(batch(vec![Operation::RemovePanel {
            id: recent_panel.clone(),
        }]))
        .unwrap();
    confirm_next_edit(&mut client);
    assert!(client.layout_history().can_undo);
    order.retain(|node| client.visible().canvases[&canvas].nodes.contains_key(node));
    assert!(order.locked.len() <= 201);
    assert!(!order.is_locked(old));
    assert!(order.is_locked(live));
    assert_eq!(order.z(live), live_z);

    client
        .submit_layout_history(LayoutHistoryDirection::Undo)
        .unwrap();
    confirm_next_edit(&mut client);
    assert!(
        client
            .confirmed()
            .document
            .panels
            .contains_key(recent_panel)
    );
    assert!(client.confirmed().document.panels.contains_key(live_panel));
    assert!(
        client.confirmed().document.canvases[&canvas]
            .nodes
            .contains_key(recent)
    );
    order.retain(|node| client.visible().canvases[&canvas].nodes.contains_key(node));
    assert_eq!(
        (order.is_locked(recent), order.z(recent)),
        (true, recent_z),
        "undo restored the exact recent panel and node, so its client-local lock and order should survive"
    );
}
