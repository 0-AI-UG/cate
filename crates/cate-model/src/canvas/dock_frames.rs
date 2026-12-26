use crate::{Axis, Dock, DockId, Panel, PanelId, Rect, panels::layout_minimum};
use std::collections::BTreeMap;

/// Thickness of the line between split children.
pub const SPLIT_DIVIDER: f64 = 1.0;

/// A stack and the rectangle it occupies, tab bar included.
#[derive(Debug, Clone, PartialEq)]
pub struct StackFrame<'a> {
    pub stack: &'a DockId,
    pub panels: &'a [PanelId],
    pub rect: Rect,
}

/// The divider between `children[index]` and `children[index + 1]` of a split.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitHandle<'a> {
    pub split: &'a DockId,
    pub axis: Axis,
    pub index: usize,
    /// The divider line.
    pub rect: Rect,
    /// Extent of the split along its axis, dividers excluded.
    pub available: f64,
    pub ratios: &'a [f64],
    pub children: &'a [Dock],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DockFrames<'a> {
    /// Stacks in depth-first order.
    pub stacks: Vec<StackFrame<'a>>,
    pub handles: Vec<SplitHandle<'a>>,
}

/// Lays out a dock tree inside `rect`. Split children share the space left
/// after the dividers in proportion to their ratios.
pub fn dock_frames(dock: &Dock, rect: Rect) -> DockFrames<'_> {
    let mut frames = DockFrames::default();
    collect(dock, rect, None, &mut frames);
    frames
}

/// Same as [`dock_frames`], with split ratios replaced while a divider drags.
pub fn dock_frames_with<'a>(
    dock: &'a Dock,
    rect: Rect,
    preview: Option<(&DockId, &'a [f64])>,
) -> DockFrames<'a> {
    let mut frames = DockFrames::default();
    collect(dock, rect, preview, &mut frames);
    frames
}

fn collect<'a>(
    dock: &'a Dock,
    rect: Rect,
    preview: Option<(&DockId, &'a [f64])>,
    frames: &mut DockFrames<'a>,
) {
    match dock {
        Dock::Stack { id, panels } => frames.stacks.push(StackFrame {
            stack: id,
            panels,
            rect,
        }),
        Dock::Split {
            id,
            axis,
            ratios,
            children,
        } => {
            let live = preview
                .filter(|(split, live)| *split == id && live.len() == children.len())
                .map_or(ratios.as_slice(), |(_, live)| live);
            let horizontal = *axis == Axis::Horizontal;
            let extent = if horizontal { rect.width } else { rect.height };
            let dividers = SPLIT_DIVIDER * children.len().saturating_sub(1) as f64;
            let available = (extent - dividers).max(0.0);
            let total: f64 = live.iter().sum();
            let mut offset = if horizontal { rect.x } else { rect.y };
            for (index, child) in children.iter().enumerate() {
                let share = live.get(index).copied().unwrap_or(0.0);
                let size = if total > 0.0 {
                    available * share / total
                } else {
                    0.0
                };
                let child_rect = if horizontal {
                    Rect {
                        x: offset,
                        width: size,
                        ..rect
                    }
                } else {
                    Rect {
                        y: offset,
                        height: size,
                        ..rect
                    }
                };
                collect(child, child_rect, preview, frames);
                offset += size;
                if index + 1 < children.len() {
                    frames.handles.push(SplitHandle {
                        split: id,
                        axis: *axis,
                        index,
                        rect: if horizontal {
                            Rect {
                                x: offset,
                                width: SPLIT_DIVIDER,
                                ..rect
                            }
                        } else {
                            Rect {
                                y: offset,
                                height: SPLIT_DIVIDER,
                                ..rect
                            }
                        },
                        available,
                        ratios: live_ratios(ratios, live),
                        children,
                    });
                    offset += SPLIT_DIVIDER;
                }
            }
        }
    }
}

/// Whether a dock laid out in `width` x `height` still fits every panel's
/// minimum after `stack` gains an equal empty pane along `axis`, as legacy
/// `canSplitLayout` decides whether Split Right is offered.
pub fn can_split_stack(
    panels: &BTreeMap<PanelId, Panel>,
    dock: &Dock,
    stack: &DockId,
    axis: Axis,
    width: f64,
    height: f64,
) -> bool {
    fn insert(dock: &Dock, stack: &DockId, axis: Axis, found: &mut bool) -> Dock {
        match dock {
            Dock::Stack { id, .. } if id == stack => {
                *found = true;
                Dock::Split {
                    id: id.clone(),
                    axis,
                    ratios: vec![0.5, 0.5],
                    children: vec![
                        dock.clone(),
                        Dock::Stack {
                            id: id.clone(),
                            panels: Vec::new(),
                        },
                    ],
                }
            }
            Dock::Stack { .. } => dock.clone(),
            Dock::Split {
                id,
                axis: own,
                ratios,
                children,
            } => Dock::Split {
                id: id.clone(),
                axis: *own,
                ratios: ratios.clone(),
                children: children
                    .iter()
                    .map(|child| insert(child, stack, axis, found))
                    .collect(),
            },
        }
    }
    let mut found = false;
    let prospective = insert(dock, stack, axis, &mut found);
    let minimum = layout_minimum(panels, &prospective);
    found && width >= minimum.width && height >= minimum.height
}

fn live_ratios<'a>(stored: &'a [f64], live: &'a [f64]) -> &'a [f64] {
    if live.len() == stored.len() {
        live
    } else {
        stored
    }
}

/// Moves the divider after `children[index]` by `delta` along the split, so
/// both neighbours keep their minimum extents. Minimums and `delta` share the
/// unit of `available`. Returns the stored ratios when nothing can move.
pub fn resize_split(
    ratios: &[f64],
    index: usize,
    delta: f64,
    available: f64,
    minimum_before: f64,
    minimum_after: f64,
) -> Vec<f64> {
    let mut next = ratios.to_vec();
    let total: f64 = ratios.iter().sum();
    if index + 1 >= ratios.len()
        || !delta.is_finite()
        || available.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || total <= 0.0
        || !total.is_finite()
    {
        return next;
    }
    for ratio in &mut next {
        *ratio /= total;
    }
    let (a, b) = (next[index], next[index + 1]);
    let minimum_a = minimum_before.max(0.0) / available;
    let minimum_b = minimum_after.max(0.0) / available;
    if minimum_a + minimum_b > a + b {
        return ratios.to_vec();
    }
    let moved = (delta / available).clamp(minimum_a - a, b - minimum_b);
    next[index] = a + moved;
    next[index + 1] = b - moved;
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(id: &str, panels: &[&str]) -> Dock {
        Dock::Stack {
            id: DockId::new(id).unwrap(),
            panels: panels.iter().map(|p| PanelId::new(*p).unwrap()).collect(),
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn split_room_counts_every_minimum_after_the_new_pane() {
        use crate::{PanelKind, PanelSize, TERMINAL_DEFINITION};
        let terminal = |id: &str| {
            (
                PanelId::new(id).unwrap(),
                Panel {
                    kind: PanelKind::Terminal,
                    title: String::new(),
                    canvas: None,
                    worktree: None,
                    fields: BTreeMap::new(),
                },
            )
        };
        let panels: BTreeMap<_, _> = [terminal("a"), terminal("b")].into();
        let PanelSize { width, .. } = TERMINAL_DEFINITION.minimum_size;
        // Every pane keeps at least this height.
        let height = 220.0;
        let lone = stack("s", &["a"]);
        let id = DockId::new("s").unwrap();
        // A terminal and an empty pane, 320 wide each, and one divider.
        let room = width + 320.0 + SPLIT_DIVIDER;
        assert!(can_split_stack(
            &panels,
            &lone,
            &id,
            Axis::Horizontal,
            room,
            height
        ));
        assert!(!can_split_stack(
            &panels,
            &lone,
            &id,
            Axis::Horizontal,
            room - 1.0,
            height
        ));
        // Down stacks the heights instead.
        let tall = height + 220.0 + SPLIT_DIVIDER;
        assert!(can_split_stack(
            &panels,
            &lone,
            &id,
            Axis::Vertical,
            width,
            tall
        ));
        assert!(!can_split_stack(
            &panels,
            &lone,
            &id,
            Axis::Vertical,
            width,
            tall - 1.0
        ));
        // A sibling column already takes its share of the width.
        let pair = Dock::Split {
            id: DockId::new("root").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![stack("s", &["a"]), stack("t", &["b"])],
        };
        assert!(!can_split_stack(
            &panels,
            &pair,
            &id,
            Axis::Horizontal,
            room,
            height
        ));
        assert!(can_split_stack(
            &panels,
            &pair,
            &id,
            Axis::Horizontal,
            room + width + SPLIT_DIVIDER,
            height
        ));
        // An unknown stack never splits.
        let other = DockId::new("missing").unwrap();
        assert!(!can_split_stack(
            &panels,
            &lone,
            &other,
            Axis::Horizontal,
            1e6,
            1e6
        ));
    }

    #[test]
    fn single_stack_fills_the_rect() {
        let dock = stack("s", &["a", "b"]);
        let frames = dock_frames(&dock, rect(10.0, 20.0, 300.0, 200.0));
        assert_eq!(frames.stacks.len(), 1);
        assert_eq!(frames.stacks[0].rect, rect(10.0, 20.0, 300.0, 200.0));
        assert_eq!(frames.stacks[0].panels.len(), 2);
        assert!(frames.handles.is_empty());
    }

    #[test]
    fn nested_splits_share_space_after_dividers_by_ratio() {
        let dock = Dock::Split {
            id: DockId::new("root").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.25, 0.75],
            children: vec![
                stack("left", &["a"]),
                Dock::Split {
                    id: DockId::new("right").unwrap(),
                    axis: Axis::Vertical,
                    ratios: vec![0.5, 0.5],
                    children: vec![stack("top", &["b"]), stack("bottom", &["c"])],
                },
            ],
        };
        let frames = dock_frames(&dock, rect(0.0, 0.0, 401.0, 201.0));
        let ids: Vec<_> = frames.stacks.iter().map(|f| f.stack.as_str()).collect();
        assert_eq!(ids, ["left", "top", "bottom"]);
        assert_eq!(frames.stacks[0].rect, rect(0.0, 0.0, 100.0, 201.0));
        assert_eq!(frames.stacks[1].rect, rect(101.0, 0.0, 300.0, 100.0));
        assert_eq!(frames.stacks[2].rect, rect(101.0, 101.0, 300.0, 100.0));
        assert_eq!(frames.handles.len(), 2);
        assert_eq!(frames.handles[0].rect, rect(100.0, 0.0, 1.0, 201.0));
        assert_eq!(frames.handles[0].available, 400.0);
        assert_eq!(frames.handles[1].split.as_str(), "right");
        assert_eq!(frames.handles[1].rect, rect(101.0, 100.0, 300.0, 1.0));
    }

    #[test]
    fn preview_ratios_replace_the_dragged_split_only() {
        let dock = Dock::Split {
            id: DockId::new("root").unwrap(),
            axis: Axis::Horizontal,
            ratios: vec![0.5, 0.5],
            children: vec![stack("a", &["a"]), stack("b", &["b"])],
        };
        let root = DockId::new("root").unwrap();
        let live = [0.75, 0.25];
        let frames = dock_frames_with(&dock, rect(0.0, 0.0, 401.0, 10.0), Some((&root, &live)));
        assert_eq!(frames.stacks[0].rect.width, 300.0);
        assert_eq!(frames.handles[0].ratios, live);
    }

    #[test]
    fn divider_resize_respects_both_minimums() {
        let ratios = [0.5, 0.5];
        assert_eq!(
            resize_split(&ratios, 0, 100.0, 400.0, 50.0, 50.0),
            [0.75, 0.25]
        );
        assert_eq!(
            resize_split(&ratios, 0, 1000.0, 400.0, 50.0, 100.0),
            [0.75, 0.25]
        );
        assert_eq!(
            resize_split(&ratios, 0, -1000.0, 400.0, 80.0, 50.0),
            [0.2, 0.8]
        );
        // Minimums that cannot fit keep the stored ratios.
        assert_eq!(resize_split(&ratios, 0, 10.0, 400.0, 300.0, 300.0), ratios);
        assert_eq!(resize_split(&ratios, 1, 10.0, 400.0, 0.0, 0.0), ratios);
        assert_eq!(resize_split(&ratios, 0, f64::NAN, 400.0, 0.0, 0.0), ratios);
    }

    #[test]
    fn divider_resize_only_moves_its_neighbours() {
        let next = resize_split(&[1.0, 1.0, 2.0], 1, 40.0, 400.0, 0.0, 0.0);
        assert_eq!(next, [0.25, 0.35, 0.4]);
    }
}
