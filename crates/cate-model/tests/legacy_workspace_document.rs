use cate_model::{
    Axis, Batch, CanvasId, CanvasItem, CanvasItemId, CanvasNote, DockId, Document, DocumentError,
    NodeId, NoteId, Operation, Panel, PanelId, PanelKind, Placement, PlacementTarget, Rect,
    Relation, RelationEnd, RelationId, WindowId, WindowPlace, Worktree, WorktreeId, WorktreeStatus,
};
use serde_json::json;

fn panel_id(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn dock_id(id: &str) -> DockId {
    DockId::new(id).unwrap()
}

fn panel(title: &str, kind: PanelKind) -> Panel {
    Panel {
        kind,
        title: title.into(),
        canvas: None,
        worktree: None,
        fields: Default::default(),
    }
}

fn batch(operations: Vec<Operation>) -> Batch {
    Batch {
        operations,
        discard: Default::default(),
    }
}

fn apply(document: &mut Document, operations: Vec<Operation>) {
    document
        .apply_batch(&batch(operations), |_| Ok(()))
        .unwrap();
}

fn main_window() -> PlacementTarget {
    PlacementTarget::window(WindowId::main())
}

fn after(panel: &str) -> PlacementTarget {
    PlacementTarget::after(WindowId::main(), panel_id(panel))
}

fn first(window: &str) -> PlacementTarget {
    PlacementTarget::Window {
        window: WindowId::new(window).unwrap(),
        place: WindowPlace::First,
    }
}

/// A tab of the dock in a canvas node.
fn tab(stack: &str, index: usize) -> PlacementTarget {
    PlacementTarget::Tab {
        stack: dock_id(stack),
        index,
    }
}

/// A second node of the canvas in `window_and_canvas`, its dock being `stack`.
fn anchor_node(stack: &str) -> PlacementTarget {
    PlacementTarget::CanvasNode {
        canvas: CanvasId::new("canvas").unwrap(),
        node: NodeId::new("anchor-node").unwrap(),
        stack: dock_id(stack),
        rect: rect(),
    }
}

fn split(anchor: &str, stack: &str, split: &str, axis: Axis, before: bool) -> PlacementTarget {
    PlacementTarget::Split {
        stack: dock_id(anchor),
        new_stack: dock_id(stack),
        split: dock_id(split),
        axis,
        ratio: 0.5,
        before,
    }
}

fn create(id: &str, target: PlacementTarget) -> Operation {
    Operation::CreatePanel {
        id: panel_id(id),
        panel: panel(id, PanelKind::Surface),
        target,
    }
}

fn remove(id: &str) -> Operation {
    Operation::RemovePanel { id: panel_id(id) }
}

fn assert_rejected(document: &Document, changes: Vec<Operation>) {
    let mut candidate = document.clone();
    assert!(
        candidate
            .apply_batch(&batch(changes), |_| panic!(
                "invalid batch reached the guard"
            ))
            .is_err()
    );
    assert_eq!(&candidate, document);
}

fn rect() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width: 400.0,
        height: 300.0,
    }
}

#[test]
fn inserting_tabs_preserves_explicit_first_middle_and_end_positions() {
    let mut document = Document::default();
    apply(
        &mut document,
        vec![
            create("a", main_window()),
            create("c", main_window()),
            create("b", after("a")),
            create(
                "first",
                PlacementTarget::Window {
                    window: WindowId::main(),
                    place: WindowPlace::First,
                },
            ),
            create("last", after("c")),
        ],
    );
    assert_eq!(
        document.window_panels(&WindowId::main()),
        ["first", "a", "b", "c", "last"].map(panel_id)
    );
}

#[test]
fn missing_placement_and_record_targets_leave_no_partial_change() {
    let mut document = Document::default();
    apply(&mut document, vec![create("a", main_window())]);
    for change in [
        create(
            "extra",
            PlacementTarget::Tab {
                stack: dock_id("missing-stack"),
                index: 0,
            },
        ),
        create(
            "extra",
            split("missing-split", "other", "split", Axis::Vertical, false),
        ),
        create(
            "extra",
            PlacementTarget::CanvasNode {
                canvas: CanvasId::new("missing-canvas").unwrap(),
                node: NodeId::new("new-node").unwrap(),
                stack: dock_id("new-stack"),
                rect: rect(),
            },
        ),
        Operation::MovePanel {
            id: panel_id("missing"),
            target: main_window(),
        },
        Operation::ReplacePanel {
            id: panel_id("missing"),
            panel: panel("new", PanelKind::Surface),
        },
        Operation::SetTitle {
            id: panel_id("missing"),
            title: "missing".into(),
        },
    ] {
        assert_rejected(&document, vec![change]);
    }
    assert_rejected(&document, vec![remove("a"), remove("missing")]);
    assert_rejected(&document, vec![]);
}

#[test]
fn vanished_document_targets_have_a_distinct_disposition_from_invalid_edits() {
    use cate_model::{Relation, RelationId};
    let mut document = window_and_canvas();
    apply(
        &mut document,
        vec![
            create(
                "right",
                split(
                    "node-stack",
                    "right-stack",
                    "node-split",
                    Axis::Horizontal,
                    false,
                ),
            ),
            Operation::AddRelation {
                id: RelationId::new("link").unwrap(),
                relation: Relation {
                    from: panel_id("main").into(),
                    to: panel_id("right").into(),
                    from_side: None,
                    to_side: None,
                    waypoint: None,
                },
            },
        ],
    );

    let failure = |operations| {
        let mut candidate = document.clone();
        let error = candidate
            .apply_batch(&batch(operations), |_| {
                panic!("invalid batch reached the guard")
            })
            .unwrap_err();
        assert_eq!(candidate, document);
        error
    };
    let missing_canvas = PlacementTarget::CanvasNode {
        canvas: CanvasId::new("missing").unwrap(),
        node: NodeId::new("new-node").unwrap(),
        stack: dock_id("new-stack"),
        rect: rect(),
    };
    let nested_canvas = PlacementTarget::CanvasNode {
        canvas: CanvasId::new("canvas").unwrap(),
        node: NodeId::new("new-node").unwrap(),
        stack: dock_id("new-stack"),
        rect: rect(),
    };
    let pairs = [
        (
            "insert into missing stack",
            vec![create("new", tab("missing", 0))],
            vec![create("main", main_window())],
        ),
        (
            "insert into missing canvas",
            vec![create("new", missing_canvas)],
            vec![create("main", main_window())],
        ),
        (
            "move absent panel",
            vec![Operation::MovePanel {
                id: panel_id("missing"),
                target: main_window(),
            }],
            vec![Operation::MovePanel {
                id: panel_id("canvas-panel"),
                target: nested_canvas,
            }],
        ),
        (
            "replace missing panel",
            vec![Operation::ReplacePanel {
                id: panel_id("missing"),
                panel: panel("new", PanelKind::Surface),
            }],
            vec![Operation::ReplacePanel {
                id: panel_id("canvas-panel"),
                panel: panel("new", PanelKind::Surface),
            }],
        ),
        (
            "retitle missing panel",
            vec![Operation::SetTitle {
                id: panel_id("missing"),
                title: "title".into(),
            }],
            vec![Operation::SetTitle {
                id: panel_id("main"),
                title: "x".repeat(8192),
            }],
        ),
        (
            "remove one missing panel from a batch",
            vec![remove("main"), remove("missing")],
            vec![],
        ),
        (
            "resize missing split",
            vec![Operation::SetSplitRatios {
                split: dock_id("missing"),
                ratios: vec![1.0, 1.0],
            }],
            vec![Operation::SetSplitRatios {
                split: dock_id("node-split"),
                ratios: vec![1.0, -1.0],
            }],
        ),
        (
            "remove missing relation",
            vec![Operation::RemoveRelation {
                id: RelationId::new("missing").unwrap(),
            }],
            vec![Operation::AddRelation {
                id: RelationId::new("duplicate").unwrap(),
                relation: document.relations[&RelationId::new("link").unwrap()].clone(),
            }],
        ),
    ];
    let mut indistinguishable = Vec::new();
    for (name, missing, invalid) in pairs {
        let missing = failure(missing);
        let invalid = failure(invalid);
        if std::mem::discriminant(&missing) == std::mem::discriminant(&invalid) {
            indistinguishable.push((name, missing, invalid));
        }
    }
    assert!(
        indistinguishable.is_empty(),
        "a vanished target should report Gone independently of an invalid edit: {indistinguishable:?}"
    );
}

#[test]
fn panel_field_edits_keep_other_properties_and_allow_an_explicit_unset() {
    let mut document = window_and_canvas();
    let target = panel_id("main");
    let checkout = WorktreeId::new("checkout").unwrap();
    apply(
        &mut document,
        vec![
            Operation::SetWorktree {
                id: checkout.clone(),
                worktree: Worktree {
                    path: "/workspace/checkout".into(),
                    color: "blue".into(),
                    label: None,
                    pr_number: None,
                    status: WorktreeStatus::Ready,
                },
            },
            Operation::SetTitle {
                id: target.clone(),
                title: "Typed title".into(),
            },
            Operation::SetPanelWorktree {
                id: target.clone(),
                worktree: Some(checkout.clone()),
            },
        ],
    );
    let initial = document.panels[&target].clone();
    assert_eq!(initial.title, "Typed title");
    assert_eq!(initial.worktree, Some(checkout));
    let with_fields = Panel {
        fields: [("p".into(), json!(1)), ("q".into(), json!("x"))].into(),
        ..initial.clone()
    };
    document
        .apply_batch(
            &batch(vec![Operation::ComparePanelRecord {
                id: target.clone(),
                expected: Box::new(initial),
                replacement: Box::new(with_fields.clone()),
            }]),
            |_| Ok(()),
        )
        .expect("the panel record should accept the legacy JSON extension fields");

    apply(
        &mut document,
        vec![Operation::SetPanelWorktree {
            id: target.clone(),
            worktree: None,
        }],
    );
    let current = document.panels[&target].clone();
    assert_eq!(current.fields, with_fields.fields);
    let expected_fields =
        std::collections::BTreeMap::from([("q".into(), json!("x")), ("r".into(), json!([1]))]);
    let edited = Panel {
        fields: expected_fields.clone(),
        ..current.clone()
    };
    apply(
        &mut document,
        vec![Operation::ComparePanelRecord {
            id: target.clone(),
            expected: Box::new(current),
            replacement: Box::new(edited),
        }],
    );
    assert_eq!(document.panels[&target].title, "Typed title");
    assert_eq!(document.panels[&target].worktree, None);
    assert_eq!(document.panels[&target].fields, expected_fields);
}

#[test]
fn transverse_split_nests_with_the_requested_leading_or_trailing_order() {
    for before in [true, false] {
        let mut document = window_and_canvas();
        apply(
            &mut document,
            vec![
                create(
                    "b",
                    split(
                        "node-stack",
                        "stack-b",
                        "horizontal",
                        Axis::Horizontal,
                        false,
                    ),
                ),
                create(
                    "c",
                    split("stack-b", "stack-c", "vertical", Axis::Vertical, before),
                ),
            ],
        );
        let outer = document.split_layout(&dock_id("horizontal")).unwrap();
        assert_eq!(outer.children, [dock_id("node-stack"), dock_id("vertical")]);
        assert_eq!(outer.axis, Axis::Horizontal);
        let inner = document.split_layout(&dock_id("vertical")).unwrap();
        let expected = if before {
            ["stack-c", "stack-b"]
        } else {
            ["stack-b", "stack-c"]
        };
        assert_eq!(inner.children, expected.map(dock_id));
        assert_eq!(inner.axis, Axis::Vertical);
        assert_eq!(inner.ratios, [0.5, 0.5]);
    }
}

fn window_and_canvas() -> Document {
    let mut document = Document::default();
    let canvas = CanvasId::new("canvas").unwrap();
    let mut canvas_panel = panel("Canvas", PanelKind::Canvas);
    canvas_panel.canvas = Some(canvas.clone());
    apply(
        &mut document,
        vec![
            create("main", main_window()),
            create(
                "detached",
                PlacementTarget::window(WindowId::new("detached").unwrap()),
            ),
            Operation::CreatePanel {
                id: panel_id("canvas-panel"),
                panel: canvas_panel,
                target: PlacementTarget::window(WindowId::new("detached").unwrap()),
            },
            create(
                "node-panel",
                PlacementTarget::CanvasNode {
                    canvas,
                    node: NodeId::new("node").unwrap(),
                    stack: dock_id("node-stack"),
                    rect: rect(),
                },
            ),
        ],
    );
    document
}

#[test]
fn placements_locate_canvas_children_and_detached_tabs_after_a_round_trip() {
    let document = window_and_canvas();
    let bytes = serde_json::to_vec(&document).unwrap();
    let reopened: Document = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reopened, document);
    let locations = reopened.placements().unwrap();
    assert_eq!(locations.len(), 4);
    assert_eq!(
        locations[&panel_id("main")],
        Placement::Window {
            window: WindowId::main(),
            index: 0,
        }
    );
    let detached = WindowId::new("detached").unwrap();
    for (index, id) in ["detached", "canvas-panel"].into_iter().enumerate() {
        assert_eq!(
            locations[&panel_id(id)],
            Placement::Window {
                window: detached.clone(),
                index,
            }
        );
    }
    let canvas = CanvasId::new("canvas").unwrap();
    let node = NodeId::new("node").unwrap();
    assert_eq!(
        locations[&panel_id("node-panel")],
        Placement::Canvas {
            canvas: canvas.clone(),
            node: node.clone(),
            stack: dock_id("node-stack"),
            index: 0,
        }
    );
    assert_eq!(
        reopened.panels[&panel_id("canvas-panel")].canvas,
        Some(canvas.clone())
    );
    assert_eq!(reopened.canvases[&canvas].nodes[&node].rect, rect());
    assert!(!locations.contains_key(&panel_id("missing")));
    assert_eq!(
        serde_json::to_value(&reopened.windows[&detached]).unwrap(),
        json!({"panels":["detached","canvas-panel"]})
    );
}

#[test]
fn a_canvas_child_moves_beside_its_detached_owner_and_round_trips_in_tab_order() {
    let mut document = window_and_canvas();
    let detached = WindowId::new("detached").unwrap();
    let canvas = CanvasId::new("canvas").unwrap();
    let owner = panel_id("canvas-panel");
    let child = panel_id("node-panel");
    let main_window = document.windows[&WindowId::main()].clone();
    apply(
        &mut document,
        vec![create(
            "trailing",
            PlacementTarget::window(detached.clone()),
        )],
    );
    let before = document.placements().unwrap();
    assert!(matches!(&before[&owner], Placement::Window { window, .. } if window == &detached));
    assert_eq!(document.panels[&owner].canvas, Some(canvas.clone()));
    assert!(
        matches!(before[&child], Placement::Canvas { canvas: ref placed, .. } if placed == &canvas)
    );
    let target = PlacementTarget::after(detached.clone(), owner);
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: child.clone(),
            target,
        }],
    );

    let reopened: Document =
        serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(reopened, document);
    assert_eq!(reopened.windows[&WindowId::main()], main_window);
    assert!(reopened.canvases[&canvas].nodes.is_empty());
    let order = ["detached", "canvas-panel", "node-panel", "trailing"];
    let locations = reopened.placements().unwrap();
    for (index, id) in order.into_iter().enumerate() {
        assert_eq!(
            locations[&panel_id(id)],
            Placement::Window {
                window: detached.clone(),
                index,
            }
        );
    }
}

#[test]
fn a_canvas_nodes_dock_preserves_native_depth_first_stack_and_tab_order() {
    use cate_model::canvas::dock_frames_with;

    let mut document = window_and_canvas();
    apply(
        &mut document,
        vec![
            create(
                "canvas-first-tab",
                PlacementTarget::Tab {
                    stack: dock_id("node-stack"),
                    index: 0,
                },
            ),
            create(
                "canvas-leading-panel",
                split(
                    "node-stack",
                    "node-leading",
                    "node-split",
                    Axis::Vertical,
                    true,
                ),
            ),
        ],
    );
    let canvas = CanvasId::new("canvas").unwrap();
    let node = &document.canvases[&canvas].nodes[&NodeId::new("node").unwrap()];
    let frames = dock_frames_with(&node.dock, node.rect, None);
    assert_eq!(
        frames
            .stacks
            .iter()
            .map(|frame| frame.stack.as_str())
            .collect::<Vec<_>>(),
        ["node-leading", "node-stack"]
    );
    assert_eq!(
        node.dock.panels().map(PanelId::as_str).collect::<Vec<_>>(),
        ["canvas-leading-panel", "canvas-first-tab", "node-panel"]
    );
}

#[test]
fn persisted_document_shape_and_placement_corruption_are_rejected() {
    let valid = serde_json::to_value(window_and_canvas()).unwrap();
    for (path, replacement) in [
        ("/panels/main/kind", json!("agent")),
        ("/panels/main/fields", json!(null)),
        (
            "/windows/detached",
            json!({"panels":["detached","canvas-panel"],"bounds":{"x":1,"y":1}}),
        ),
    ] {
        let mut broken = valid.clone();
        *broken.pointer_mut(path).unwrap() = replacement;
        assert!(
            serde_json::from_value::<Document>(broken).is_err(),
            "{path}"
        );
    }
    let mut extra_key = valid.clone();
    extra_key["activeCanvasId"] = json!("canvas");
    assert!(serde_json::from_value::<Document>(extra_key).is_err());
    for (path, replacement) in [
        ("/windows/main/panels", json!(["main", "main"])),
        ("/windows/main/panels", json!([])),
        (
            "/canvases/canvas/nodes/node/dock",
            json!({"kind":"split", "id":"one", "axis":"horizontal", "ratios":[1], "children":[{"kind":"stack","id":"node-stack","panels":["node-panel"]}]}),
        ),
        (
            "/canvases/canvas/nodes/node/dock/panels",
            json!(["node-panel", "canvas-panel"]),
        ),
    ] {
        let mut broken = valid.clone();
        *broken.pointer_mut(path).unwrap() = replacement;
        assert!(
            serde_json::from_value::<Document>(broken)
                .unwrap()
                .validate()
                .is_err(),
            "{path}"
        );
    }
    let mut missing_main = valid.clone();
    missing_main["windows"]
        .as_object_mut()
        .unwrap()
        .remove("main");
    assert!(
        serde_json::from_value::<Document>(missing_main)
            .unwrap()
            .validate()
            .is_err()
    );
    let mut ownerless_canvas = valid.clone();
    ownerless_canvas["canvases"]["ownerless"] = json!({"nodes":{}});
    assert!(
        serde_json::from_value::<Document>(ownerless_canvas)
            .unwrap()
            .validate()
            .is_err()
    );
    let mut broken = valid.clone();
    broken["relations"]["invalid"] = json!({
        "from": {"kind": "panel", "id": "main"}, "to": {"kind": "panel", "id": "missing"},
        "fromSide": null, "toSide": null, "waypoint": null
    });
    assert!(
        serde_json::from_value::<Document>(broken)
            .unwrap()
            .validate()
            .is_err()
    );
    let mut invalid_status = valid;
    invalid_status["worktrees"]["checkout"] = json!({
        "path": "/workspace/checkout", "color": "blue", "label": null,
        "prNumber": null, "status": "done"
    });
    assert!(serde_json::from_value::<Document>(invalid_status).is_err());
}

#[test]
fn worktree_metadata_can_be_replaced_and_removed_atomically_with_its_binding() {
    let mut document = Document::default();
    let worktree = WorktreeId::new("checkout").unwrap();
    let panel = panel_id("a");
    apply(&mut document, vec![create("a", main_window())]);
    let unbound = document.clone();
    let creating = Worktree {
        path: "/workspace/checkout".into(),
        color: "blue".into(),
        label: None,
        pr_number: None,
        status: WorktreeStatus::Creating,
    };
    apply(
        &mut document,
        vec![
            Operation::SetWorktree {
                id: worktree.clone(),
                worktree: creating.clone(),
            },
            Operation::SetPanelWorktree {
                id: panel.clone(),
                worktree: Some(worktree.clone()),
            },
        ],
    );
    assert_eq!(document.worktrees[&worktree], creating);
    let ready = Worktree {
        label: Some("L".into()),
        status: WorktreeStatus::Ready,
        ..creating
    };
    apply(
        &mut document,
        vec![Operation::SetWorktree {
            id: worktree.clone(),
            worktree: ready.clone(),
        }],
    );
    assert_eq!(document.worktrees[&worktree], ready);
    assert_eq!(document.panels[&panel].worktree, Some(worktree.clone()));

    let bound = document.clone();
    let remove = Operation::RemoveWorktree { id: worktree };
    assert_eq!(
        document.apply_batch(&batch(vec![remove.clone()]), |_| Ok(())),
        Err(DocumentError::InvalidDocument(
            "panel references missing worktree"
        ))
    );
    assert_eq!(document, bound);

    apply(
        &mut document,
        vec![
            Operation::SetPanelWorktree {
                id: panel,
                worktree: None,
            },
            remove.clone(),
        ],
    );
    assert_eq!(document, unbound);
    assert!(matches!(
        document.apply_batch(&batch(vec![remove]), |_| Ok(())),
        Err(DocumentError::Gone(_))
    ));
    assert_eq!(document, unbound);

    let mut invalid = serde_json::to_value(ready).unwrap();
    invalid["status"] = json!("gone");
    assert!(serde_json::from_value::<Worktree>(invalid).is_err());
}

#[test]
fn closing_and_restoring_a_detached_canvas_recovers_child_geometry_and_records() {
    let before = window_and_canvas();
    let detached = WindowId::new("detached").unwrap();
    for (operation, panels_remaining) in [
        (remove("canvas-panel"), 2),
        (Operation::CloseWindow { window: detached }, 1),
    ] {
        let mut after = before.clone();
        apply(&mut after, vec![operation]);
        assert_eq!(after.panels.len(), panels_remaining);
        assert!(after.canvases.is_empty());
        let closure = before.stateless_closure(&after).unwrap();
        apply(
            &mut after,
            vec![Operation::CompareStatelessClosure {
                closure: Box::new(closure),
                reopen: true,
            }],
        );
        assert_eq!(after, before);
    }
}

#[test]
fn seeded_mixed_batches_preserve_invariants_and_roll_back_failures() {
    let mut accepted = 0;
    let mut rejected = 0;
    let checkout = WorktreeId::new("checkout").unwrap();
    let link = RelationId::new("link").unwrap();
    let scratch = WindowId::new("scratch").unwrap();
    let canvas = CanvasId::new("canvas").unwrap();
    let add_note = |name: &str, step: u32| Operation::AddItem {
        canvas: canvas.clone(),
        item: CanvasItem::Note {
            id: NoteId::new(name).unwrap(),
            note: CanvasNote {
                rect: Rect {
                    x: f64::from(step),
                    ..rect()
                },
                text: format!("note {step}"),
                color: None,
                author: None,
            },
        },
    };
    for seed in 1_u64..=40 {
        let mut random = seed;
        let mut document = window_and_canvas();
        apply(
            &mut document,
            vec![
                create("main-anchor", anchor_node("anchor-stack")),
                create(
                    "split-anchor",
                    split(
                        "anchor-stack",
                        "secondary",
                        "anchor-split",
                        Axis::Vertical,
                        false,
                    ),
                ),
            ],
        );
        for step in 0..150 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let name = format!("candidate-{step}");
            let document_before = document.clone();
            let id = panel_id("main");
            let mark = format!("mark-{}", step % 2);
            let change = match (random >> 32) % 26 {
                0 => vec![create(&name, tab("anchor-stack", 0))],
                1 => vec![Operation::SetTitle { id, title: name }],
                2 => vec![Operation::MovePanel {
                    id,
                    target: first("detached"),
                }],
                3 => vec![Operation::MovePanel {
                    id,
                    target: main_window(),
                }],
                4 => vec![create(&name, tab("anchor-stack", 0)), remove("missing")],
                5 => vec![remove("missing")],
                6 => vec![create(
                    &name,
                    split(
                        "anchor-stack",
                        &format!("stack-{step}"),
                        &format!("split-{step}"),
                        Axis::Horizontal,
                        false,
                    ),
                )],
                7 => vec![Operation::SetNodeRect {
                    canvas: CanvasId::new("canvas").unwrap(),
                    node: NodeId::new("node").unwrap(),
                    rect: Rect {
                        x: f64::from(step),
                        ..rect()
                    },
                }],
                8 => vec![Operation::ReplacePanel {
                    id,
                    panel: panel(&name, PanelKind::Review),
                }],
                9 => vec![Operation::SetSplitRatios {
                    split: dock_id("anchor-split"),
                    ratios: vec![f64::from(step + 1), 150.0],
                }],
                10 => vec![Operation::SetWorktree {
                    id: checkout.clone(),
                    worktree: Worktree {
                        path: "/workspace/checkout".into(),
                        color: "blue".into(),
                        label: Some(name),
                        pr_number: None,
                        status: WorktreeStatus::Ready,
                    },
                }],
                11 => vec![Operation::RemoveWorktree {
                    id: checkout.clone(),
                }],
                12 => vec![Operation::SetPanelWorktree {
                    id,
                    worktree: Some(checkout.clone()),
                }],
                13 => vec![Operation::SetPanelWorktree { id, worktree: None }],
                14 => vec![create(
                    "scratch-panel",
                    PlacementTarget::window(scratch.clone()),
                )],
                15 => vec![Operation::CloseWindow {
                    window: scratch.clone(),
                }],
                16 => vec![Operation::AddRelation {
                    id: link.clone(),
                    relation: Relation {
                        from: id.into(),
                        to: panel_id("node-panel").into(),
                        from_side: None,
                        to_side: None,
                        waypoint: None,
                    },
                }],
                17 => vec![Operation::RemoveRelation { id: link.clone() }],
                18 => {
                    let expected = document.panels[&id].clone();
                    let mut replacement = expected.clone();
                    replacement.fields.insert("n".into(), json!(step));
                    vec![Operation::ComparePanelRecord {
                        id,
                        expected: Box::new(expected),
                        replacement: Box::new(replacement),
                    }]
                }
                19 if document.relations.contains_key(&link) => {
                    let expected = document.relations[&link].clone();
                    vec![Operation::CompareRelation {
                        id: link.clone(),
                        replacement: Some(Box::new(Relation {
                            waypoint: Some(cate_model::Point {
                                x: f64::from(step),
                                y: 0.0,
                            }),
                            ..expected.clone()
                        })),
                        expected: Some(Box::new(expected)),
                    }]
                }
                20 => vec![add_note(&mark, step), add_note("other-mark", step)],
                21 => vec![Operation::UpdateItem {
                    canvas: canvas.clone(),
                    patch: cate_model::CanvasItemPatch::Note {
                        id: NoteId::new(&mark).unwrap(),
                        patch: cate_model::NotePatch {
                            text: Some(name),
                            ..Default::default()
                        },
                    },
                }],
                22 => vec![Operation::RemoveItem {
                    canvas: canvas.clone(),
                    item: CanvasItemId::Note {
                        id: NoteId::new(&mark).unwrap(),
                    },
                }],
                23 => vec![Operation::AddRelation {
                    id: RelationId::new(format!("line-{step}")).unwrap(),
                    relation: Relation {
                        from: RelationEnd::Note {
                            id: NoteId::new(&mark).unwrap(),
                        },
                        to: id.into(),
                        from_side: None,
                        to_side: None,
                        waypoint: None,
                    },
                }],
                24 => match document.canvases[&canvas].items().next() {
                    Some(item) => vec![Operation::CompareItem {
                        canvas: canvas.clone(),
                        expected: Some(Box::new(item)),
                        replacement: None,
                        relations: Default::default(),
                    }],
                    None => vec![add_note(&mark, step)],
                },
                _ => vec![remove("scratch-panel")],
            };
            let request = batch(change);
            match document.apply_batch(&request, |change| {
                assert_eq!(change.before, &document_before, "seed {seed}, step {step}");
                change.after.validate()
            }) {
                Ok(_) => {
                    accepted += 1;
                    document
                        .validate()
                        .unwrap_or_else(|error| panic!("seed {seed}, step {step}: {error}"));
                }
                Err(
                    DocumentError::InvalidOperation(_)
                    | DocumentError::InvalidDocument(_)
                    | DocumentError::Gone(_),
                ) => {
                    rejected += 1;
                    assert_eq!(
                        document, document_before,
                        "seed {seed}, step {step}, {request:?}"
                    );
                }
                Err(error) => panic!("seed {seed}, step {step}: {error}"),
            }
        }
    }
    assert!(accepted > 2000, "{accepted} accepted changes");
    assert!(rejected > 200, "{rejected} rejected changes");
}

#[test]
fn seeded_panel_move_inverses_restore_stack_split_canvas_and_window_placements() {
    let mut restored_moves = 0;
    for seed in 100_u64..=140 {
        let mut random = seed;
        let mut document = window_and_canvas();
        apply(
            &mut document,
            vec![
                create("main-anchor", anchor_node("anchor-stack")),
                create(
                    "split-anchor",
                    split(
                        "anchor-stack",
                        "secondary",
                        "horizontal",
                        Axis::Horizontal,
                        false,
                    ),
                ),
            ],
        );
        for step in 0..120 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let id = panel_id(if step % 2 == 0 { "main" } else { "node-panel" });
            let before = document.clone();
            let target = match (random >> 32) % 7 {
                6 => PlacementTarget::after(
                    WindowId::new("detached").unwrap(),
                    panel_id("canvas-panel"),
                ),
                0 => tab("anchor-stack", 0),
                1 => tab("secondary", 0),
                2 => first("detached"),
                3 => PlacementTarget::CanvasNode {
                    canvas: CanvasId::new("canvas").unwrap(),
                    node: NodeId::new(format!("move-node-{step}")).unwrap(),
                    stack: DockId::new(format!("move-stack-{step}")).unwrap(),
                    rect: Rect {
                        x: f64::from(step),
                        ..rect()
                    },
                },
                4 => PlacementTarget::window(WindowId::new(format!("move-window-{step}")).unwrap()),
                _ => split(
                    "secondary",
                    &format!("inner-stack-{step}"),
                    &format!("inner-split-{step}"),
                    Axis::Vertical,
                    true,
                ),
            };
            let request = batch(vec![Operation::MovePanel {
                id: id.clone(),
                target,
            }]);
            document
                .apply_batch(&request, |_| Ok(()))
                .unwrap_or_else(|error| panic!("seed {seed}, step {step}, {request:?}: {error}"));
            if document == before {
                continue;
            }
            let inverse = document
                .panel_placement_inverse(&before, &id)
                .unwrap_or_else(|| panic!("no inverse for seed {seed}, step {step}, {request:?}"));
            let mut reversed = document.clone();
            reversed
                .apply_batch(&batch(vec![inverse]), |_| Ok(()))
                .unwrap();
            assert_eq!(reversed, before, "seed {seed}, step {step}, {request:?}");
            restored_moves += 1;
        }
    }
    assert!(restored_moves > 2000, "{restored_moves} restored moves");
}
