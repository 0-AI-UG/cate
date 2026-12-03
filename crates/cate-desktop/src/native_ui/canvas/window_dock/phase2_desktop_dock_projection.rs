use super::{
    CanvasViewport, Dock, DockId, NodeId, PanelId, Rect, node_scene_rect, window_stack_frames,
};
use cate_model::{Axis, Point, canvas::dock_frames};

fn split_dock() -> Dock {
    Dock::Split {
        id: DockId::new("split").unwrap(),
        axis: Axis::Horizontal,
        ratios: vec![0.5, 0.5],
        children: vec![
            Dock::Stack {
                id: DockId::new("left").unwrap(),
                panels: vec![PanelId::new("terminal-a").unwrap()],
            },
            Dock::Stack {
                id: DockId::new("right").unwrap(),
                panels: vec![PanelId::new("terminal-b").unwrap()],
            },
        ],
    }
}

#[test]
fn maximizing_a_split_canvas_node_keeps_both_leaves_and_restores_its_original_frame() {
    let active = NodeId::new("active").unwrap();
    let other = NodeId::new("other").unwrap();
    let panel_a = PanelId::new("terminal-a").unwrap();
    let panel_b = PanelId::new("terminal-b").unwrap();
    let dock = split_dock();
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

#[test]
fn main_dock_maximize_and_restore_only_change_the_requesting_clients_frames() {
    let dock = split_dock();
    let original = dock.clone();
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        width: 1040.0,
        height: 700.0,
    };
    let left = DockId::new("left").unwrap();
    let split = window_stack_frames(&dock, bounds, None, None);
    assert_eq!(split.stacks.len(), 2);
    assert_eq!(split.handles.len(), 1);

    let maximized = window_stack_frames(&dock, bounds, None, Some(&left));
    assert_eq!(maximized.stacks.len(), 1);
    assert_eq!(maximized.stacks[0].stack, &left);
    assert_eq!(maximized.stacks[0].rect, bounds);
    assert!(maximized.handles.is_empty());
    assert_eq!(dock, original);

    let other_client = window_stack_frames(&dock, bounds, None, None);
    let restored = window_stack_frames(&dock, bounds, None, None);
    assert_eq!(other_client.stacks, split.stacks);
    assert_eq!(restored.stacks, split.stacks);
    assert_eq!(restored.handles, split.handles);
}
