use super::*;
use cate_desktop::CanvasViewport;
use cate_model::{
    Canvas, CanvasNode, Dock, Document, Point, Relation, RelationId, RelationKind, Side,
};

fn endpoint(x: f64) -> Rect {
    Rect {
        x,
        y: 40.0,
        width: 400.0,
        height: 300.0,
    }
}

#[test]
fn a_declared_connection_disappears_off_canvas_and_returns_with_the_drag_preview() {
    let source_node = NodeId::new("source-node").unwrap();
    let source = PanelId::new("terminal").unwrap();
    let target = PanelId::new("browser").unwrap();
    let node = |name, panel, rect| CanvasNode {
        creation: 0,
        rect,
        dock: Dock::Stack {
            id: DockId::new(name).unwrap(),
            panels: vec![panel],
        },
    };
    let original = endpoint(40.0);
    let canvas = Canvas {
        nodes: [
            (
                source_node.clone(),
                node("source-stack", source.clone(), original),
            ),
            (
                NodeId::new("target-node").unwrap(),
                node("target-stack", target.clone(), endpoint(700.0)),
            ),
        ]
        .into_iter()
        .collect(),
    };
    let link = RelationId::new("directed-preview").unwrap();
    let relation = Relation {
        from: source,
        to: target,
        kind: RelationKind::Use,
        label: Some("Investigates with".into()),
        from_side: Some(Side::Right),
        to_side: Some(Side::Left),
        waypoint: None,
    };
    let document = Document {
        relations: [(link.clone(), relation.clone())].into_iter().collect(),
        ..Document::default()
    };
    let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 2.0, 2400.0, 1000.0).unwrap();
    for (delta, expected_start) in [
        (Point { x: 0.0, y: 0.0 }, Some(Point { x: 904.0, y: 380.0 })),
        (
            Point { x: 80.0, y: 100.0 },
            Some(Point { x: 984.0, y: 480.0 }),
        ),
        (
            Point {
                x: -1000.0,
                y: 100.0,
            },
            None,
        ),
        (
            Point { x: 120.0, y: 70.0 },
            Some(Point {
                x: 1024.0,
                y: 450.0,
            }),
        ),
    ] {
        let preview = viewport.translate_node(original, delta).unwrap();
        let visible: Vec<_> = viewport
            .visible_relations_with_preview(&canvas, &document, Some((&source_node, preview)))
            .collect();
        let Some(expected_start) = expected_start else {
            assert!(visible.is_empty());
            continue;
        };
        let [shown] = visible.as_slice() else {
            panic!("one path for the visible endpoints");
        };
        assert_eq!(shown.id, &link);
        assert_eq!(shown.relation, &relation);
        assert_eq!(shown.curve.start, expected_start);
        assert_eq!(
            shown.curve.segments[1][2],
            Point {
                x: 1376.0,
                y: 380.0
            }
        );
    }
    assert_eq!(canvas.nodes[&source_node].rect, original);
    assert_eq!(document.relations[&link], relation);
}

async fn published_document(
    snapshots: &mut watch::Receiver<Snapshot>,
    stage: &str,
    ready: impl Fn(&Document) -> bool,
) -> Arc<Document> {
    let shown = wait_for_snapshot(snapshots, stage, |state| {
        matches!(&state.screen, Screen::Workspace { document: Some(document), .. }
            if document.layout.as_ref().is_some_and(|layout| !layout.settling)
                && ready(&document.document))
    })
    .await;
    let Screen::Workspace {
        document: Some(document),
        ..
    } = shown.screen
    else {
        unreachable!()
    };
    document.document.clone()
}

#[tokio::test]
async fn a_relation_waypoint_edit_is_undoable_without_losing_its_label_or_direction() {
    let scenario = async {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let project = fixture.root().join("work");
        fs::create_dir(&project).unwrap();
        let project = project.canonicalize().unwrap();
        let data = fixture.root().join("d");
        let paths = WorkspacePaths::new(&project, &DataPaths::new(&data).unwrap()).unwrap();
        let mut device = fixture_device(fixture.root(), data).await;
        let (requests, incoming) = mpsc::channel(8);
        let (_canvas, demanded_canvas) = watch::channel(CanvasDemand::default());
        let (_presence, presence_input) = watch::channel(None);
        let (_drafts, drafts) = watch::channel(None);
        let (updates, mut snapshots) = watch::channel(Snapshot::starting());
        let (shutdown, closing) = watch::channel(false);
        let mut owner = Owner {
            incoming,
            demanded_canvas,
            presence_input,
            drafts,
            editor_generation: 0,
            ssh_launcher: fixture.root().join("unused-ssh"),
            ssh_helper: std::env::current_exe().unwrap(),
            ssh_prompt_root: fixture.root().to_owned(),
            ssh_scope: None,
            ssh_releases: None,
            exports: None,
            updates,
            closing,
            quit_blockers: Default::default(),
        };
        let actions = tokio::spawn(async move {
            let folder = DesktopWorkspace::Local(project.clone());
            requests.send(Request::Open(project)).await.unwrap();
            let trust = wait_for_snapshot(&mut snapshots, "trust prompt", |state| {
                matches!(state.screen, Screen::Trust { .. })
            })
            .await;
            let Screen::Trust { request, .. } = trust.screen else {
                unreachable!()
            };
            requests
                .send(Request::AnswerTrust {
                    request,
                    trusted: true,
                })
                .await
                .unwrap();
            let shown = wait_for_snapshot(&mut snapshots, "editable workspace", |state| {
                matches!(&state.screen,
                    Screen::Workspace { document: Some(document), .. } if document.layout.is_some()
                )
            })
            .await;
            let Screen::Workspace {
                document: Some(document),
                ..
            } = shown.screen
            else {
                unreachable!()
            };
            let epoch = document.layout.as_ref().unwrap().epoch.clone();
            let canvas = CanvasId::new("connection-canvas").unwrap();
            seed_canvas(&paths, epoch.clone(), canvas.clone()).await;
            published_document(&mut snapshots, "Canvas", |document| {
                document.canvases.contains_key(&canvas)
            })
            .await;
            let source = PanelId::new("terminal-source").unwrap();
            let target = PanelId::new("browser-target").unwrap();
            for (id, kind, x) in [
                (&source, PanelKind::Terminal, 40.0),
                (&target, PanelKind::Browser, 700.0),
            ] {
                requests
                    .send(Request::DockLayout {
                        folder: folder.clone(),
                        epoch: epoch.clone(),
                        operation: Box::new(Operation::CreatePanel {
                            id: id.clone(),
                            panel: Panel {
                                kind,
                                title: id.as_str().into(),
                                canvas: None,
                                worktree: None,
                                fields: Default::default(),
                            },
                            target: PlacementTarget::CanvasNode {
                                canvas: canvas.clone(),
                                node: NodeId::new(format!("{}-node", id.as_str())).unwrap(),
                                stack: DockId::new(format!("{}-stack", id.as_str())).unwrap(),
                                rect: endpoint(x),
                            },
                        }),
                    })
                    .await
                    .unwrap();
            }
            published_document(&mut snapshots, "Canvas endpoints", |document| {
                document.panels.contains_key(&source) && document.panels.contains_key(&target)
            })
            .await;
            let id = RelationId::new("terminal-browser").unwrap();
            let relation = Relation {
                from: source,
                to: target,
                kind: RelationKind::Use,
                label: Some("Reports to".into()),
                from_side: Some(Side::Right),
                to_side: Some(Side::Left),
                waypoint: None,
            };
            let submit = |expected: Option<Relation>, replacement: Option<Relation>| {
                let (reply, result) = tokio::sync::oneshot::channel();
                let request = Request::Relation {
                    folder: folder.clone(),
                    change: Box::new(RelationChange {
                        epoch: epoch.clone(),
                        canvas: canvas.clone(),
                        id: id.clone(),
                        expected,
                        replacement,
                    }),
                    reply,
                };
                (request, result)
            };
            let (request, result) = submit(None, Some(relation.clone()));
            requests.send(request).await.unwrap();
            result.await.unwrap().unwrap();
            let confirmed = published_document(&mut snapshots, "custom relation", |document| {
                document.relations.get(&id) == Some(&relation)
            })
            .await;
            let viewport =
                CanvasViewport::new(Point { x: -10.0, y: -15.0 }, 2.0, 2400.0, 1000.0).unwrap();
            let curve = viewport
                .visible_relations(&confirmed.canvases[&canvas], &confirmed)
                .next()
                .unwrap()
                .curve;
            let mut preview = (*confirmed).clone();
            for cursor in [
                Point {
                    x: 1100.0,
                    y: 430.0,
                },
                Point {
                    x: 1140.0,
                    y: 450.0,
                },
            ] {
                let waypoint = viewport.screen_to_canvas(cursor).unwrap();
                preview.relations.get_mut(&id).unwrap().waypoint = Some(waypoint);
                let projected = viewport
                    .visible_relations(&preview.canvases[&canvas], &preview)
                    .next()
                    .unwrap();
                assert_eq!(projected.curve.midpoint, cursor);
                assert_eq!(projected.curve.start, curve.start);
                assert_eq!(projected.curve.segments[1][2], curve.segments[1][2]);
                assert_eq!(confirmed.relations[&id], relation);
            }
            let committed = preview.relations[&id].clone();
            assert_eq!(committed.waypoint, Some(Point { x: 560.0, y: 210.0 }));
            let (request, result) = submit(Some(relation.clone()), Some(committed.clone()));
            requests.send(request).await.unwrap();
            result.await.unwrap().unwrap();
            published_document(&mut snapshots, "waypoint change", |document| {
                document.relations.get(&id) == Some(&committed)
            })
            .await;
            requests
                .send(Request::LayoutHistory {
                    folder: folder.clone(),
                    epoch: epoch.clone(),
                    direction: LayoutHistoryDirection::Undo,
                })
                .await
                .unwrap();
            published_document(
                &mut snapshots,
                "one Undo restores the original labelled direction",
                |document| document.relations.get(&id) == Some(&relation),
            )
            .await;

            let (request, result) = submit(Some(committed), None);
            requests.send(request).await.unwrap();
            assert_eq!(
                result.await.unwrap(),
                Err("The relation changed. Reopen it before editing.")
            );
            let (request, result) = submit(Some(relation), None);
            requests.send(request).await.unwrap();
            result.await.unwrap().unwrap();
            let removed = published_document(&mut snapshots, "confirmed removal", |document| {
                !document.relations.contains_key(&id)
            })
            .await;
            assert!(
                viewport
                    .visible_relations(&removed.canvases[&canvas], &removed)
                    .next()
                    .is_none()
            );
            shutdown.send_replace(true);
        });
        Box::pin(owner.drive(device.workspaces())).await.unwrap();
        let outcome = actions.await;
        for mut child in device.finish_exit().await.unwrap() {
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
            }
            child.wait().unwrap();
        }
        outcome.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(30), Box::pin(scenario))
        .await
        .expect("native Canvas relation worker did not settle");
}
