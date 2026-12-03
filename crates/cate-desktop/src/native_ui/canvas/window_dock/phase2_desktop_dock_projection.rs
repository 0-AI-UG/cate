use super::{CanvasViewport, Dock, DockId, NodeId, PanelId, Rect, node_scene_rect};
use cate_model::{Axis, Point, canvas::dock_frames};

#[test]
fn maximizing_a_split_canvas_node_keeps_both_leaves_and_restores_its_original_frame() {
    let active = NodeId::new("active").unwrap();
    let other = NodeId::new("other").unwrap();
    let panel_a = PanelId::new("terminal-a").unwrap();
    let panel_b = PanelId::new("terminal-b").unwrap();
    let dock = Dock::Split {
        id: DockId::new("split").unwrap(),
        axis: Axis::Horizontal,
        ratios: vec![0.5, 0.5],
        children: vec![
            Dock::Stack {
                id: DockId::new("left").unwrap(),
                panels: vec![panel_a.clone()],
            },
            Dock::Stack {
                id: DockId::new("right").unwrap(),
                panels: vec![panel_b.clone()],
            },
        ],
    };
    let original = dock.clone();
    let width = 1400.0;
    let height = 850.0;
    let viewport = CanvasViewport::new(Point { x: 0.0, y: 0.0 }, 0.65, width, height).unwrap();
    let bounds = Rect {
        x: 1000.0,
        y: 100.0,
        width: 640.0,
        height: 400.0,
    };
    let other_bounds = Rect { x: 300.0, ..bounds };
    let initial = node_scene_rect(None, &active, viewport, bounds, width, height).unwrap();
    let other_initial =
        node_scene_rect(None, &other, viewport, other_bounds, width, height).unwrap();
    assert!(initial.width < width);

    let max = node_scene_rect(Some(&active), &active, viewport, bounds, width, height).unwrap();
    assert_eq!(
        max,
        Rect {
            x: 0.0,
            y: 0.0,
            width,
            height
        }
    );
    assert!(
        node_scene_rect(Some(&active), &other, viewport, other_bounds, width, height).is_none()
    );
    let maximized_leaves = dock_frames(&dock, max).stacks;
    assert_eq!(maximized_leaves.len(), 2);
    assert_eq!(maximized_leaves[0].panels, [panel_a]);
    assert_eq!(maximized_leaves[1].panels, [panel_b]);
    assert_eq!(dock, original);

    let restored = node_scene_rect(None, &active, viewport, bounds, width, height).unwrap();
    assert_eq!(restored, initial);
    assert_eq!(
        node_scene_rect(None, &other, viewport, other_bounds, width, height),
        Some(other_initial)
    );
    assert_eq!(dock_frames(&dock, restored).stacks.len(), 2);
}
