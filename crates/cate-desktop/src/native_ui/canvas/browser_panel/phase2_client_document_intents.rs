use super::{apply_browser_open_focus, reconcile_selection};
use crate::native_ui::canvas::node_dock::{NodeEmphasis, active_panels};
use cate_desktop::CanvasViewport;
use cate_model::{
    Batch, BrowserTabOperation, CanvasId, DockId, Document, EpochId, NodeId, Operation, Panel,
    PanelId, PanelKind, PlacementTarget, Point, Rect, WindowId,
};
use std::collections::BTreeMap;

#[test]
fn a_panels_open_intent_is_consumed_once_without_changing_the_other_panel_or_camera() {
    let mut document = Document::default();
    let canvas = CanvasId::new("personal-canvas").unwrap();
    let node = NodeId::new("selected-node").unwrap();
    let stack = DockId::new("client-tabs").unwrap();
    let first = PanelId::new("first-browser").unwrap();
    let second = PanelId::new("second-browser").unwrap();
    let rect = Rect {
        x: 120.0,
        y: 180.0,
        width: 400.0,
        height: 300.0,
    };
    let create = |id: &PanelId, kind, canvas, target| Operation::CreatePanel {
        id: id.clone(),
        panel: Panel {
            kind,
            title: id.as_str().into(),
            canvas,
            worktree: None,
            fields: Default::default(),
        },
        target,
    };
    let open = |id: &PanelId| Operation::EditBrowser {
        id: id.clone(),
        operation: BrowserTabOperation::Open { url: None },
    };
    document
        .apply_batch(
            &Batch {
                operations: vec![
                    create(
                        &PanelId::new("owner").unwrap(),
                        PanelKind::Canvas,
                        Some(canvas.clone()),
                        PlacementTarget::Window {
                            window: WindowId::main(),
                            stack: DockId::new("main").unwrap(),
                        },
                    ),
                    create(
                        &first,
                        PanelKind::Browser,
                        None,
                        PlacementTarget::CanvasNode {
                            canvas: canvas.clone(),
                            node: node.clone(),
                            stack: stack.clone(),
                            rect,
                        },
                    ),
                    create(
                        &second,
                        PanelKind::Browser,
                        None,
                        PlacementTarget::Tab {
                            stack: stack.clone(),
                            index: 1,
                        },
                    ),
                ],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    let mut selection = BTreeMap::new();
    reconcile_selection(&document, &mut selection);
    assert_eq!(
        selection,
        BTreeMap::from([(first.clone(), 1), (second.clone(), 1)])
    );
    let active_tabs = BTreeMap::from([(stack, second.clone())]);
    let viewport = CanvasViewport::new(Point { x: 1.0, y: 2.0 }, 1.5, 800.0, 600.0).unwrap();
    let projected = |document: &Document| {
        viewport
            .projected_node_rects(&document.canvases[&canvas], |_| None)
            .map(|(id, _, rect)| (id.clone(), rect))
            .collect::<Vec<_>>()
    };
    let initial_frames = projected(&document);
    assert_eq!(initial_frames, [(node.clone(), rect)]);
    document
        .apply_batch(
            &Batch {
                operations: vec![open(&first), open(&second)],
                discard: Default::default(),
            },
            |_| Ok(()),
        )
        .unwrap();
    reconcile_selection(&document, &mut selection);

    let epoch = EpochId::new("view-epoch").unwrap();
    let mut pending = BTreeMap::from([
        (first.clone(), (epoch.clone(), 41)),
        (second.clone(), (epoch.clone(), 42)),
    ]);
    let first_receipt = BTreeMap::from([(first.clone(), (41, 2))]);
    assert!(apply_browser_open_focus(
        &document,
        Some(&epoch),
        &first_receipt,
        &mut pending,
        &mut selection
    ));
    assert_eq!(
        selection,
        BTreeMap::from([(first.clone(), 2), (second.clone(), 1)])
    );
    assert_eq!(
        pending,
        BTreeMap::from([(second.clone(), (epoch.clone(), 42))])
    );
    assert!(!apply_browser_open_focus(
        &document,
        Some(&epoch),
        &first_receipt,
        &mut pending,
        &mut selection
    ));

    let record = &document.canvases[&canvas].nodes[&node];
    let mut defaults = vec![];
    active_panels(&BTreeMap::new(), &record.dock, &mut defaults);
    assert_eq!(defaults, [&first]);
    let mut shown = vec![];
    active_panels(&active_tabs, &record.dock, &mut shown);
    assert_eq!(shown, [&second]);
    assert_eq!(NodeEmphasis::of(true, 1), NodeEmphasis::Active);
    assert_eq!(projected(&document), initial_frames);
    assert_eq!(
        viewport.canvas_to_screen(Point {
            x: rect.x,
            y: rect.y
        }),
        Some(Point { x: 178.5, y: 267.0 })
    );

    let second_receipt = BTreeMap::from([(second.clone(), (42, 2))]);
    assert!(apply_browser_open_focus(
        &document,
        Some(&epoch),
        &second_receipt,
        &mut pending,
        &mut selection
    ));
    assert!(pending.is_empty());
    assert_eq!(selection, BTreeMap::from([(first, 2), (second, 2)]));
}
