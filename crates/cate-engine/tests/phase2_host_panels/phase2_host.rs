use super::*;
use cate_model::{
    CanvasId, NodeId, Placement, Rect, TERMINAL_DEFINITION,
    canvas::{PlacementContext, PlacementPlan, plan_placement},
};

fn panel(name: &str) -> PanelId {
    PanelId::new(name).unwrap()
}

fn create(
    id: PanelId,
    kind: PanelKind,
    own_canvas: Option<CanvasId>,
    target: PlacementTarget,
) -> Operation {
    Operation::CreatePanel {
        panel: Panel {
            kind,
            title: id.as_str().into(),
            canvas: own_canvas,
            worktree: None,
            fields: Default::default(),
        },
        id,
        target,
    }
}

async fn apply(document: &cate_engine::DocumentHandle, counter: u64, operations: Vec<Operation>) {
    let before = document.snapshot().await.unwrap();
    document
        .apply(DocumentMutation {
            epoch: before.epoch.clone(),
            base_sequence: before.sequence,
            key: OperationKey {
                client: ClientId::new("host-placement-fixture").unwrap(),
                counter,
            },
            batch: Batch {
                operations,
                discard: Default::default(),
            },
        })
        .await
        .unwrap();
    assert_eq!(document.flush().await.unwrap(), before.sequence + 1);
}

#[tokio::test]
async fn the_canvas_owner_and_its_child_can_each_anchor_a_distinct_terminal_node() {
    let (_fixture, _, runtime) = workspace_runtime().await;
    let document = runtime.document_handle();
    let owner = panel("canvas-owner");
    let other = panel("other-canvas");
    let existing = panel("existing-child");
    let canvas = CanvasId::new("primary-canvas").unwrap();
    let other_canvas = CanvasId::new("unrelated-canvas").unwrap();
    let root_stack = DockId::new("fixture-tabs").unwrap();
    let original_node = NodeId::new("original-node").unwrap();
    let original = Rect {
        x: 100.0,
        y: 120.0,
        width: 400.0,
        height: 300.0,
    };
    apply(
        document,
        1,
        vec![
            create(
                owner.clone(),
                PanelKind::Canvas,
                Some(canvas.clone()),
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: root_stack.clone(),
                },
            ),
            create(
                other.clone(),
                PanelKind::Canvas,
                Some(other_canvas.clone()),
                PlacementTarget::Tab {
                    stack: root_stack,
                    index: 1,
                },
            ),
            create(
                existing.clone(),
                PanelKind::Terminal,
                None,
                PlacementTarget::CanvasNode {
                    canvas: canvas.clone(),
                    node: original_node.clone(),
                    stack: DockId::new("existing-tabs").unwrap(),
                    rect: original,
                },
            ),
        ],
    )
    .await;
    let launched = [
        (
            owner,
            panel("near-owner"),
            NodeId::new("owner-node").unwrap(),
        ),
        (
            existing.clone(),
            panel("near-child"),
            NodeId::new("child-node").unwrap(),
        ),
    ];
    for (index, (near, id, node)) in launched.iter().enumerate() {
        let before = document.snapshot().await.unwrap();
        let placements = before.document.placements().unwrap();
        let (target_canvas, anchor) = match &placements[near] {
            Placement::Window { .. } => {
                (before.document.panels[near].canvas.clone().unwrap(), None)
            }
            Placement::Canvas { canvas, node, .. } => (
                canvas.clone(),
                Some(before.document.canvases[canvas].nodes[node].rect),
            ),
        };
        let occupied = before.document.canvases[&target_canvas]
            .nodes
            .values()
            .map(|node| node.rect)
            .collect::<Vec<_>>();
        let PlacementPlan::Place(rect) = plan_placement(
            &occupied,
            TERMINAL_DEFINITION.default_size,
            PlacementContext {
                focused: anchor,
                ..Default::default()
            },
            false,
        ) else {
            panic!("direct placement should choose an available rectangle")
        };
        assert!(!occupied.contains(&rect));
        apply(
            document,
            index as u64 + 2,
            vec![create(
                id.clone(),
                PanelKind::Terminal,
                None,
                PlacementTarget::CanvasNode {
                    canvas: target_canvas,
                    node: node.clone(),
                    stack: DockId::new(format!("{}-tabs", node.as_str())).unwrap(),
                    rect,
                },
            )],
        )
        .await;
    }
    let final_document = &document.snapshot().await.unwrap().document;
    let placed = final_document.placements().unwrap();
    for (_, id, node) in launched {
        assert!(
            matches!(&placed[&id], Placement::Canvas { canvas: target, node: actual, .. }
            if target == &canvas && actual == &node)
        );
    }
    assert_eq!(final_document.canvases[&canvas].nodes.len(), 3);
    assert_eq!(
        final_document.canvases[&canvas].nodes[&original_node].rect,
        original
    );
    assert!(final_document.canvases[&other_canvas].nodes.is_empty());
    runtime.serve(async {}).await.unwrap();
}

#[tokio::test]
async fn renaming_one_docked_panel_changes_only_its_title_and_preserves_tab_positions() {
    let (_fixture, _, runtime) = workspace_runtime().await;
    let document = runtime.document_handle();
    let stack = DockId::new("rename-dock").unwrap();
    let exact = panel("rename-terminal");
    let neighbor = panel("other-terminal");
    apply(
        document,
        1,
        vec![
            create(
                exact.clone(),
                PanelKind::Terminal,
                None,
                PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: stack.clone(),
                },
            ),
            create(
                neighbor.clone(),
                PanelKind::Terminal,
                None,
                PlacementTarget::Tab { stack, index: 1 },
            ),
        ],
    )
    .await;
    let original = &document.snapshot().await.unwrap().document;
    apply(
        document,
        2,
        vec![Operation::SetTitle {
            id: exact.clone(),
            title: "Dock title".into(),
        }],
    )
    .await;
    let changed = &document.snapshot().await.unwrap().document;
    assert_eq!(changed.panels[&exact].title, "Dock title");
    assert_eq!(changed.panels[&neighbor], original.panels[&neighbor]);
    assert_eq!(changed.windows, original.windows);
    assert_eq!(
        changed.placements().unwrap(),
        original.placements().unwrap()
    );
    runtime.serve(async {}).await.unwrap();
}
