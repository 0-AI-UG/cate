use super::*;
use crate::native_ui::canvas::scene_rect;
use cate_desktop::CanvasViewport;
use cate_model::{Point as CanvasPoint, Rect};
use gpui_kit::point;

#[test]
fn browser_geometry_follows_repeated_canvas_pan_and_zoom_with_a_fixed_guest_viewport() {
    let origin = CanvasPoint { x: 0.0, y: 0.0 };
    let camera = CanvasViewport::new(origin, 1.0, 200.0, 150.0).unwrap();
    let half = camera.zoom_at(origin, 0.5).unwrap();
    let panned = half.pan_by(CanvasPoint { x: -25.0, y: 5.0 }).unwrap();
    let zoomed = panned.zoom_at(origin, 2.0).unwrap();
    let node = Rect {
        x: 40.0,
        y: 30.0,
        width: 80.0,
        height: 40.0,
    };
    let target = BrowserTarget {
        attachment: 4,
        panel: PanelId::new("canvas-browser").unwrap(),
        tab: 1,
        navigation: 1,
        viewport: BrowserViewport::Custom {
            width: 800,
            height: 400,
        },
    };
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let demand = visual.measure(&target, Some((800, 400))).unwrap();
    for (camera, expected) in [
        (camera, (40.0, 30.0, 80.0, 40.0)),
        (half, (20.0, 15.0, 40.0, 20.0)),
        (panned, (-5.0, 20.0, 40.0, 20.0)),
        (zoomed, (-20.0, 80.0, 160.0, 80.0)),
    ] {
        let scene = scene_rect(camera, node, 200.0, 150.0).unwrap();
        assert_eq!((scene.x, scene.y, scene.width, scene.height), expected);
        let (x, y, width, height) = expected;
        let measured = physical_viewport(
            target.viewport,
            width as f32,
            height as f32,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!(visual.measure(&target, measured).as_ref(), Some(&demand));
        let page = PageGeometry::fitted(
            Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(width as f32), px(height as f32)),
            },
            size(demand.width, demand.height),
        );
        let middle = point(px((x + width / 2.0) as f32), px((y + height / 2.0) as f32));
        assert_eq!(page.position(middle), Some((400, 200)));
        assert_eq!(page.position(point(px((x + width) as f32), middle.y)), None);
        assert_eq!(page.position(point(middle.x, px((y - 1.0) as f32))), None);
    }
}

#[test]
fn hiding_a_focused_browser_retires_its_input_before_remounting_the_same_guest_size() {
    let target = BrowserTarget {
        attachment: 5,
        panel: PanelId::new("focused-browser").unwrap(),
        tab: 3,
        navigation: 7,
        viewport: BrowserViewport::Mobile,
    };
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let fixed = |width, height| physical_viewport(target.viewport, width, height, 1.0, (0.0, 0.0));
    let original = visual.measure(&target, fixed(120.0, 210.0)).unwrap();
    visual.focused_generation = Some(original.generation);
    visual.press(original.generation, PageMouseButton::Left);
    visual.keyboard_focus = Some(Arc::new(BrowserKeyboardFocus::new()));
    assert!(visual.measure(&target, fixed(0.0, 210.0)).is_none());
    assert!(visual.focused_generation.is_none());
    assert!(visual.keyboard_focus.is_none());
    assert!(!visual.release(original.generation, PageMouseButton::Left));
    let restored = visual.measure(&target, fixed(500.0, 600.0)).unwrap();
    assert_ne!(original.generation, restored.generation);
    assert_eq!(
        BrowserCanvasDemand {
            generation: restored.generation,
            ..original
        },
        restored
    );
    assert_eq!((restored.width, restored.height), (390, 844));
    assert!(visual.focused_generation.is_none());
}

#[test]
fn browser_hit_geometry_moves_when_dock_siblings_change_without_restarting_the_guest() {
    use cate_model::{Axis, Dock, DockId, canvas::dock_frames};

    let target = BrowserTarget {
        attachment: 6,
        panel: PanelId::new("dock-browser").unwrap(),
        tab: 1,
        navigation: 1,
        viewport: BrowserViewport::Custom {
            width: 600,
            height: 500,
        },
    };
    let stack = |name, panels| Dock::Stack {
        id: DockId::new(name).unwrap(),
        panels,
    };
    let browser = stack("browser", vec![target.panel.clone()]);
    let sidebar = stack("sidebar", Vec::new());
    let split = |name, axis, ratios, children| Dock::Split {
        id: DockId::new(name).unwrap(),
        axis,
        ratios,
        children,
    };
    let before = split(
        "outer",
        Axis::Horizontal,
        vec![1.0, 3.0],
        vec![sidebar.clone(), browser.clone()],
    );
    let widened = split(
        "outer",
        Axis::Horizontal,
        vec![2.0, 3.0],
        vec![sidebar.clone(), browser.clone()],
    );
    let inserted = split(
        "outer",
        Axis::Horizontal,
        vec![2.0, 3.0],
        vec![
            sidebar,
            split(
                "inner",
                Axis::Vertical,
                vec![1.0, 5.0],
                vec![stack("header", Vec::new()), browser],
            ),
        ],
    );
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let initial = visual.measure(&target, Some((600, 500))).unwrap();
    let mut demands = Vec::new();
    assert!(set_browser_demand(
        &mut demands,
        &target.panel,
        Some(&initial)
    ));
    for (dock, width, height, x, y) in [
        (&before, 401.0, 250.0, 101.0, 0.0),
        (&widened, 501.0, 250.0, 201.0, 0.0),
        (&inserted, 501.0, 301.0, 201.0, 51.0),
    ] {
        let frames = dock_frames(
            dock,
            Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
        );
        let frame = frames
            .stacks
            .iter()
            .find(|stack| stack.panels.contains(&target.panel))
            .unwrap();
        let rect = frame.rect;
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (x, y, 300.0, 250.0)
        );
        let dimensions = physical_viewport(
            target.viewport,
            rect.width as f32,
            rect.height as f32,
            1.0,
            (0.0, 0.0),
        );
        let demand = visual.measure(&target, dimensions).unwrap();
        assert_eq!(demand, initial);
        assert!(!set_browser_demand(
            &mut demands,
            &target.panel,
            Some(&demand)
        ));
        let page = PageGeometry::fitted(
            Bounds {
                origin: point(px(x as f32), px(y as f32)),
                size: size(px(rect.width as f32), px(rect.height as f32)),
            },
            size(demand.width, demand.height),
        );
        assert_eq!(
            page.position(point(px(x as f32 + 150.0), px(y as f32 + 125.0))),
            Some((300, 250))
        );
        assert_eq!(
            page.position(point(px(x as f32 - 1.0), px(y as f32 + 125.0))),
            None
        );
        assert_eq!(
            page.position(point(px(x as f32 + 150.0), px(y as f32 - 1.0))),
            None
        );
    }
}

#[test]
fn browser_demand_changes_only_for_new_backing_size_and_retires_on_cleanup() {
    let target = BrowserTarget {
        attachment: 7,
        panel: PanelId::new("dpi-browser").unwrap(),
        tab: 3,
        navigation: 7,
        viewport: BrowserViewport::Compact,
    };
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let (channel, mut published) = tokio::sync::watch::channel(Vec::new());
    let publish =
        |demand| channel.send_if_modified(|rows| set_browser_demand(rows, &target.panel, demand));
    let backing = |scale| physical_viewport(target.viewport, 320.0, 180.0, scale, (0.0, 0.0));
    let initial = visual.measure(&target, backing(1.0)).unwrap();
    assert!(publish(Some(&initial)));
    assert_eq!((initial.width, initial.height), (320, 180));
    assert_eq!(
        published.borrow_and_update().as_slice(),
        std::slice::from_ref(&initial)
    );

    visual.press(initial.generation, PageMouseButton::Left);
    let unchanged = visual.measure(&target, backing(1.0)).unwrap();
    assert_eq!(unchanged, initial);
    assert!(!publish(Some(&unchanged)));
    assert!(!published.has_changed().unwrap());

    let scaled = visual.measure(&target, backing(2.0)).unwrap();
    assert_eq!((scaled.width, scaled.height), (640, 360));
    assert_ne!(scaled.generation, initial.generation);
    assert!(!visual.release(initial.generation, PageMouseButton::Left));
    assert!(publish(Some(&scaled)));
    assert_eq!(
        published.borrow_and_update().as_slice(),
        std::slice::from_ref(&scaled)
    );

    visual.select(None);
    assert!(publish(None));
    assert!(published.borrow_and_update().is_empty());
    assert!(visual.measure(&target, backing(2.0)).is_none());
    assert!(!publish(None));
    assert!(!published.has_changed().unwrap());
}

#[test]
fn inertial_canvas_pan_updates_browser_hits_through_the_last_frame() {
    use crate::native_ui::canvas::camera::{Camera, PanSamples};
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let mut samples = PanSamples::default();
    for (x, ms) in [(0.0, 0), (12.0, 16), (24.0, 32)] {
        samples.record(CanvasPoint { x, y: 0.0 }, start + Duration::from_millis(ms));
    }
    let release = start + Duration::from_millis(32);
    let mut motion = samples.release(release).unwrap();
    let mut camera = Camera {
        origin: CanvasPoint { x: 0.0, y: 0.0 },
        zoom: 1.0,
    };
    let node = Rect {
        x: 40.0,
        y: 20.0,
        width: 120.0,
        height: 80.0,
    };
    let target = BrowserTarget {
        attachment: 8,
        panel: PanelId::new("animated-browser").unwrap(),
        tab: 1,
        navigation: 1,
        viewport: BrowserViewport::Custom {
            width: 240,
            height: 160,
        },
    };
    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let initial = visual.measure(&target, Some((240, 160))).unwrap();
    let mut prior_x = node.x;
    for frame in 1..=34 {
        let running;
        (camera, running) = motion.step(
            camera,
            (400.0, 250.0),
            release + Duration::from_millis(frame * 16),
        );
        let viewport = CanvasViewport::new(camera.origin, camera.zoom, 400.0, 250.0).unwrap();
        let rect = scene_rect(viewport, node, 400.0, 250.0).unwrap();
        assert_eq!(
            (rect.y, rect.width as f32, rect.height),
            (20.0, 120.0, 80.0)
        );
        assert_eq!(running, frame <= 31);
        if running {
            assert!(rect.x > prior_x);
        } else {
            assert_eq!(rect.x, prior_x);
        }
        prior_x = rect.x;
        let dimensions = physical_viewport(
            target.viewport,
            rect.width as f32,
            rect.height as f32,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!(visual.measure(&target, dimensions), Some(initial.clone()));
        let origin = point(px(rect.x as f32), px(rect.y as f32));
        let page = PageGeometry::fitted(
            Bounds {
                origin,
                size: size(px(rect.width as f32), px(rect.height as f32)),
            },
            size(initial.width, initial.height),
        );
        assert_eq!(page.position(origin), Some((0, 0)));
        assert_eq!(page.position(point(origin.x - px(1.0), origin.y)), None);
    }
}

#[test]
fn ten_and_twenty_five_overlapping_browser_cards_keep_independent_zoom_geometry() {
    let origin = CanvasPoint { x: 0.0, y: 0.0 };
    let canvas = CanvasViewport::new(origin, 0.4, 1200.0, 800.0).unwrap();
    let preferred = cate_model::BROWSER_DEFINITION.default_size;

    for total in [10, 25] {
        let mut cards: Vec<_> = (0..total)
            .map(|index| {
                let target = BrowserTarget {
                    attachment: 4,
                    panel: PanelId::new(format!("overlap-browser-{index}")).unwrap(),
                    tab: 1,
                    navigation: 1,
                    viewport: BrowserViewport::Compact,
                };
                let node = Rect {
                    x: f64::from(20 + (index % 5) * 60),
                    y: f64::from(20 + (index / 5) * 50),
                    width: preferred.width,
                    height: preferred.height,
                };
                let mut visual = BrowserVisual::default();
                visual.select(Some(target.clone()));
                let demand = visual
                    .measure(
                        &target,
                        Some(PageSize {
                            width: preferred.width as u16,
                            height: preferred.height as u16,
                            scale: 750,
                        }),
                    )
                    .unwrap();
                (target, node, visual, demand)
            })
            .collect();

        for frame in 0..90 {
            let zoom = 0.4 + 0.05 * (f64::from(frame) / 12.0).sin();
            let viewport = canvas.zoom_at(origin, zoom).unwrap();
            let mut visible = 0;
            for (target, node, visual, demand) in &mut cards {
                let scene =
                    scene_rect(viewport, *node, 1200.0, 800.0).expect("visible Browser card");
                let dimensions = physical_viewport(
                    target.viewport,
                    scene.width as f32,
                    scene.height as f32,
                    1.0,
                    (node.width - scene.width, node.height - scene.height),
                );
                assert_eq!(visual.measure(target, dimensions).as_ref(), Some(&*demand));
                let page = PageGeometry::fitted(
                    Bounds {
                        origin: point(px(scene.x as f32), px(scene.y as f32)),
                        size: size(px(scene.width as f32), px(scene.height as f32)),
                    },
                    size(demand.width, demand.height),
                );
                let center = point(
                    px((scene.x + scene.width / 2.0) as f32),
                    px((scene.y + scene.height / 2.0) as f32),
                );
                let (x, y) = page.position(center).unwrap();
                assert!(x.abs_diff(demand.width / 2) <= 1);
                assert!(y.abs_diff(demand.height / 2) <= 1);
                visible += 1;
            }
            assert_eq!(visible, total);
        }
    }
}

#[test]
fn browser_geometry_updates_for_a_dock_layout_change_and_reparent_without_a_new_guest() {
    use cate_model::{
        Axis, Batch, CanvasId, DockId, Document, NodeId, Operation, Panel, PanelKind,
        PlacementTarget, WindowId, canvas::dock_frames,
    };

    let canvas = CanvasId::new("surface-registry").unwrap();
    let first = NodeId::new("first").unwrap();
    let second = NodeId::new("second").unwrap();
    let first_stack = DockId::new("first-stack").unwrap();
    let second_stack = DockId::new("second-stack").unwrap();
    let split = DockId::new("first-split").unwrap();
    let target = BrowserTarget {
        attachment: 4,
        panel: PanelId::new("moving-browser").unwrap(),
        tab: 1,
        navigation: 1,
        viewport: BrowserViewport::Custom {
            width: 300,
            height: 200,
        },
    };
    let panel = |name: &str, kind, placement| Operation::CreatePanel {
        id: PanelId::new(name).unwrap(),
        panel: Panel {
            kind,
            title: name.into(),
            canvas: None,
            worktree: None,
            fields: Default::default(),
        },
        target: placement,
    };
    let node = |node, stack, x, y| PlacementTarget::CanvasNode {
        canvas: canvas.clone(),
        node,
        stack,
        rect: Rect {
            x,
            y,
            width: 601.0,
            height: 400.0,
        },
    };
    let apply = |document: &mut Document, operations| {
        document
            .apply_batch(
                &Batch {
                    operations,
                    discard: Default::default(),
                },
                |_| Ok(()),
            )
            .unwrap();
    };
    let mut document = Document::default();
    apply(
        &mut document,
        vec![
            Operation::CreatePanel {
                id: PanelId::new("canvas-owner").unwrap(),
                panel: Panel {
                    kind: PanelKind::Canvas,
                    title: "Surface Registry".into(),
                    canvas: Some(canvas.clone()),
                    worktree: None,
                    fields: Default::default(),
                },
                target: PlacementTarget::Window {
                    window: WindowId::main(),
                    stack: DockId::new("window-dock").unwrap(),
                },
            },
            panel(
                "first-panel",
                PanelKind::Surface,
                node(first.clone(), first_stack.clone(), 20.0, 40.0),
            ),
            panel(
                "second-panel",
                PanelKind::Surface,
                node(second.clone(), second_stack.clone(), 670.0, 80.0),
            ),
            panel(
                target.panel.as_str(),
                PanelKind::Browser,
                PlacementTarget::Split {
                    stack: first_stack,
                    new_stack: DockId::new("browser-stack").unwrap(),
                    split: split.clone(),
                    axis: Axis::Horizontal,
                    ratio: 0.5,
                    before: false,
                },
            ),
        ],
    );

    let mut visual = BrowserVisual::default();
    visual.select(Some(target.clone()));
    let initial_demand = visual.measure(&target, Some((300, 200))).unwrap();
    let (channel, mut published) = tokio::sync::watch::channel(vec![initial_demand.clone()]);
    let viewport = CanvasViewport::new(CanvasPoint { x: 0.0, y: 0.0 }, 1.0, 1300.0, 600.0).unwrap();
    let project = |document: &Document| {
        let (id, rect) = viewport
            .projected_node_rects(&document.canvases[&canvas], |_| None)
            .find_map(|(id, node, rect)| {
                let rect = scene_rect(viewport, rect, 1300.0, 600.0).unwrap();
                dock_frames(&node.dock, rect)
                    .stacks
                    .into_iter()
                    .find(|stack| stack.panels.contains(&target.panel))
                    .map(|stack| (id.clone(), stack.rect))
            })
            .unwrap();
        (id, rect)
    };
    let mut place =
        |rect: Rect| {
            let dimensions = physical_viewport(
                target.viewport,
                rect.width as f32,
                rect.height as f32,
                1.0,
                (0.0, 0.0),
            );
            let demand = visual.measure(&target, dimensions).unwrap();
            assert_eq!(demand, initial_demand);
            assert!(!channel.send_if_modified(|rows| {
                set_browser_demand(rows, &target.panel, Some(&demand))
            }));
            assert!(!published.has_changed().unwrap());
            published.borrow_and_update();
            let geometry = PageGeometry::fitted(
                Bounds {
                    origin: point(px(rect.x as f32), px(rect.y as f32)),
                    size: size(px(rect.width as f32), px(rect.height as f32)),
                },
                size(demand.width, demand.height),
            );
            let center = point(
                px((rect.x + rect.width / 2.0) as f32),
                px((rect.y + rect.height / 2.0) as f32),
            );
            assert_eq!(geometry.position(center), Some((150, 100)));
            geometry
        };

    let (node, initial) = project(&document);
    assert_eq!(node, first);
    assert_eq!((initial.x, initial.y), (321.0, 40.0));
    let old_center = point(px((initial.x + initial.width / 2.0) as f32), px(240.0));
    assert_eq!(place(initial).position(old_center), Some((150, 100)));

    // Reapplying the same split yields the same geometry and sends no demand.
    apply(
        &mut document,
        vec![Operation::SetSplitRatios {
            split: split.clone(),
            ratios: vec![0.5, 0.5],
        }],
    );
    let (_, unchanged) = project(&document);
    assert_eq!(unchanged, initial);
    place(unchanged);

    apply(
        &mut document,
        vec![Operation::SetSplitRatios {
            split,
            ratios: vec![0.8, 0.2],
        }],
    );
    let (node, resized) = project(&document);
    assert_eq!(node, first);
    assert_eq!((resized.x, resized.y), (501.0, 40.0));
    assert_eq!(place(resized).position(old_center), None);

    let snapshot = document.panels[&target.panel].clone();
    apply(
        &mut document,
        vec![Operation::MovePanel {
            id: target.panel.clone(),
            target: PlacementTarget::Tab {
                stack: second_stack,
                index: 1,
            },
        }],
    );
    assert_eq!(document.panels[&target.panel], snapshot);
    let (node, reparented) = project(&document);
    assert_eq!(node, second);
    assert_eq!((reparented.x, reparented.y), (670.0, 80.0));
    assert_eq!(place(reparented).position(old_center), None);
}

#[test]
fn repeated_pan_and_unchanged_resize_publish_no_updates_for_eight_browser_surfaces() {
    let origin = CanvasPoint { x: 0.0, y: 0.0 };
    let viewport = CanvasViewport::new(origin, 1.0, 1100.0, 780.0).unwrap();
    let panned = viewport.pan_by(CanvasPoint { x: 24.0, y: 36.0 }).unwrap();
    let mut browsers = (0..8)
        .map(|index| {
            let target = BrowserTarget {
                attachment: 4,
                panel: PanelId::new(format!("surface-{index}")).unwrap(),
                tab: 1,
                navigation: 1,
                viewport: BrowserViewport::Compact,
            };
            let mut visual = BrowserVisual::default();
            visual.select(Some(target.clone()));
            let rect = Rect {
                x: 120.0 + f64::from(index % 4) * 210.0,
                y: 150.0 + f64::from(index / 4) * 240.0,
                width: 180.0,
                height: 120.0,
            };
            (target, visual, rect)
        })
        .collect::<Vec<_>>();
    let (channel, mut published) = tokio::sync::watch::channel(Vec::new());
    let mut project = |camera, scale| {
        let mut writes = 0;
        for (target, visual, rect) in &mut browsers {
            let projected = scene_rect(camera, *rect, 1100.0, 780.0).unwrap();
            let dimensions = physical_viewport(
                target.viewport,
                projected.width as f32,
                projected.height as f32,
                scale,
                (0.0, 0.0),
            );
            let demand = visual.measure(target, dimensions).unwrap();
            writes +=
                usize::from(channel.send_if_modified(|rows| {
                    set_browser_demand(rows, &target.panel, Some(&demand))
                }));
        }
        writes
    };

    assert_eq!(project(viewport, 1.0), 8);
    let original = published.borrow_and_update().clone();
    assert_eq!(original.len(), 8);
    for camera in [viewport, panned, panned, viewport] {
        assert_eq!(project(camera, 1.0), 0);
        assert!(!published.has_changed().unwrap());
    }
    assert_eq!(*published.borrow(), original);

    assert_eq!(project(viewport, 2.0), 8);
    let scaled = published.borrow_and_update().clone();
    for (before, after) in original.iter().zip(&scaled) {
        assert_eq!(before.panel, after.panel);
        assert_eq!((after.width, after.height), (360, 240));
        assert_ne!(before.generation, after.generation);
    }
    assert_eq!(project(viewport, 2.0), 0);
    assert!(!published.has_changed().unwrap());
}
